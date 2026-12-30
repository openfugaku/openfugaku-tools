//! Start the stock X-Pro2 5.11 firmware from its SD boot v1 card and reach REC.
//!
//! The card is the one `fujimod-sd-card sd-boot-v1-startup xpro2-511` builds:
//! the DDR header `ffsys.bin`, the resident RAM image `ffboot.bin` and the
//! update. As in the X-T20 2.11 card start, the boot ROM does not run: the
//! start places `ffboot.bin` at the recipe's load address and resets every core
//! at its entry, where the ROM's card load hands over. The NOR holds the
//! installed firmware. The card's loader then takes the preloaded sections and
//! starts the stock application.
//!
//! No camera settings are installed, so the stock first start asks for the
//! language and then the cleared date; DISP/BACK ("later") skips both. The
//! stock catalog start without settings reaches the same REC state after the
//! same two presses, system mode 6 included, so this test does not check the
//! system mode.
//!
//! Set `FUJIMOD_FIRMWARE_LIBRARY` to a firmware library holding X-Pro2 5.11.
//! Without it the test returns without opening a camera.
use crate::support;

use fujimod_catalog::rec_readiness::StateWord;
use fujimod_emulator_boot as boot;
use fujimod_recovery::Recipe;
use sha2::{Digest, Sha256};
use std::time::Duration;

const FIRMWARE: &str = "xpro2-511";
/// Guest time of the run: the card's first frame is drawn at about 2.2 s and
/// REC is reached a few seconds after the second press.
const RUN: Duration = Duration::from_secs(20);
/// DISP/BACK presses: the language page, then the cleared date.
const PRESSES: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(9)];
const HOLD: Duration = Duration::from_millis(300);

fn read(board: &boot::application::Board, word: &StateWord) -> u32 {
    let boot::application::Board::Shared(session) = board;
    let mut bytes = [0; 4];
    session
        .board
        .inspect_physical(word.address, &mut bytes[..usize::from(word.bytes)])
        .expect("REC state word");
    u32::from_le_bytes(bytes)
}

#[test]
fn the_sd_boot_v1_card_starts_the_stock_firmware_to_rec() {
    let Some(library) = support::library_for(FIRMWARE) else {
        eprintln!("skipped: firmware library has no {FIRMWARE} update");
        return;
    };
    let update = library
        .files(FIRMWARE, false)
        .expect("library files")
        .update
        .bytes()
        .to_vec();
    let recipe = Recipe::bundled(FIRMWARE)
        .expect("recovery recipes")
        .expect("X-Pro2 5.11 SD card recipe");
    let packaging = recipe.packaging.clone().expect("XPP packaging");
    let card = recipe
        .build_startup(&update)
        .expect("build the SD boot v1 card");
    let names: Vec<&str> = card.iter().map(|file| file.name.as_str()).collect();
    assert_eq!(
        names,
        [
            packaging.header_filename.as_str(),
            packaging.image_filename.as_str(),
            recipe.update_filename.as_str()
        ]
    );

    let resolved = fujimod_emulator_camera::plan(
        &library,
        &fujimod_emulator_camera::Request::new(
            "xpro2",
            fujimod_emulator_camera::FirmwareChoice::Named(FIRMWARE.into()),
        ),
    )
    .expect("plan the X-Pro2")
    .resolved;
    let startup = resolved
        .reference
        .application_startup
        .clone()
        .expect("X-Pro2 application startup record");
    let readiness = resolved
        .reference
        .rec_readiness
        .clone()
        .expect("X-Pro2 REC readiness record");

    // The plan: the card files, the installed NOR, and every core at the
    // card image's entry in SVC mode with interrupts masked, as at reset.
    let directory =
        std::env::temp_dir().join(format!("fujimod-xpro2-sd-boot-v1-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let mut card_files = serde_json::Map::new();
    let mut image = None;
    for file in &card {
        let path = directory.join(&file.name);
        std::fs::write(&path, &file.bytes).unwrap();
        card_files.insert(file.name.clone(), path.display().to_string().into());
        if file.name == packaging.image_filename {
            image = Some(serde_json::json!({
                "address": packaging.load_address,
                "file": path,
                "sha256": format!("{:x}", Sha256::digest(&file.bytes)),
            }));
        }
    }
    let flash = startup.flash.as_ref().expect("installed NOR contents");
    let start = usize::try_from(flash.dat_offset).unwrap();
    let nor: Vec<u8> = update[start..start + usize::try_from(flash.size).unwrap()]
        .iter()
        .map(|byte| !byte)
        .collect();
    assert_eq!(format!("{:x}", Sha256::digest(&nor)), flash.sha256);
    std::fs::write(directory.join("nor.bin"), nor).unwrap();
    let assets: serde_json::Map<_, _> = startup
        .assets
        .iter()
        .map(|name| {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../configurations/emulator/assets")
                .join(format!("{name}.bin"));
            (name.clone(), path.display().to_string().into())
        })
        .collect();
    let core = serde_json::json!([["Pc", packaging.entry], ["Pstate", 0x1d3]]);
    let plan = serde_json::json!({
        "configuration_id": resolved.configuration.id,
        "flash": "nor.bin",
        "images": [image.expect("the card's RAM image")],
        "card_files": card_files,
        "board": {
            "kind": "xpp",
            "registers": vec![core; usize::try_from(startup.cores).unwrap()],
            "assets": assets,
        },
    });
    let plan_path = directory.join("plan.json");
    std::fs::write(&plan_path, serde_json::to_vec(&plan).unwrap()).unwrap();

    let mut started = boot::application::open(
        &resolved,
        boot::application::Startup {
            update: boot::FirmwareFile::Bytes(update),
            plan: Some(plan_path),
            ..Default::default()
        },
    )
    .expect("open the card start");
    let disp_back =
        boot::application::KeyWire::resolve(&resolved.reference, "DISP_B").expect("DISP/BACK");
    let mut edges: Vec<(Duration, bool)> = PRESSES
        .iter()
        .flat_map(|at| [(*at, true), (*at + HOLD, false)])
        .collect();
    edges.reverse();
    // The displays publish frames only for a host that asks.
    let boot::application::Board::Shared(session) = &started.board;
    session.board.capture_every_scanout();
    let (_, begin) = started.progress();
    let report = started
        .run_with(None, Some(RUN), |camera| {
            let (_, now) = camera.progress();
            let at = |delay| begin + boot::host::duration_ticks(delay, camera.ticks_per_second);
            while let Some(&(delay, pressed)) = edges.last() {
                if at(delay) > now {
                    return Ok(Some(at(delay)));
                }
                camera
                    .board
                    .key_input_installed(&disp_back, pressed, None)?;
                edges.pop();
            }
            Ok(None)
        })
        .expect("run the card start");
    std::fs::remove_dir_all(&directory).ok();
    assert!(edges.is_empty(), "every DISP/BACK edge was applied");

    let first_frame = &report["run_report"]["first_frame"];
    assert!(
        first_frame.is_object(),
        "the card start drew no frame: {report}"
    );
    let board = &started.board;
    assert_eq!(read(board, &readiness.ui_mode), readiness.rec_ui_mode);
    assert_eq!(read(board, &readiness.pending_mode), 0);
    assert_eq!(read(board, &readiness.menu_active), 0);
    let boot::application::Board::Shared(session) = board;
    for check in &readiness.identity_checks {
        let mut bytes = vec![0; usize::try_from(check.size).unwrap()];
        session
            .board
            .inspect_physical(check.address, &mut bytes)
            .unwrap();
        assert_eq!(
            format!("{:x}", Sha256::digest(&bytes)),
            check.sha256,
            "stock code at {:#x}",
            check.address
        );
    }
    let frames = session.board.display_frames();
    assert!(
        frames.iter().any(|frame| {
            let (pixels, _) = frame.rgba.as_chunks::<4>();
            pixels.iter().any(|pixel| Some(pixel) != pixels.first())
        }),
        "the card start shows a drawn frame"
    );
}
