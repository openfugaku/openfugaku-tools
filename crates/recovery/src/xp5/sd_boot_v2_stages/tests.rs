use super::*;
use crate::xp4::crc32;

/// A made-up body: the X-S20's setup facts under its own id and setup CRC-32.
fn body(id: &str, setup_crc32: u32) -> (Setup, FirmwareSdBootV2) {
    let recipe = crate::Recipe::bundled("xs20-330").unwrap().unwrap();
    let mut facts = crate::sd_boot_v2_facts("xs20-330").unwrap();
    facts.firmware_id = id.into();
    facts.setup.crc32 = setup_crc32;
    (recipe.xp5.unwrap(), facts)
}

const BINDING: usize = 0x40;
const BOARD: usize = BINDING + BINDING_BYTES;
const SETUPS: usize = BOARD + 16;
const STAGE1_BYTES: usize = SETUPS + SETUP_ROWS * SETUP_ROW_BYTES;
const BODIES: usize = 0x40;
const STAGE2_BYTES: usize = BODIES + BODY_ROWS * BINDING_BYTES;

/// Made-up stages: only their templates and the stage 2 header are real.
fn stage1_image() -> Vec<u8> {
    let mut image = vec![0; STAGE1_BYTES];
    image[..BINDING].fill(0x11);
    image[BINDING] = 1;
    image
}
fn stage2_image() -> Vec<u8> {
    let mut image = vec![0; STAGE2_BYTES];
    image[..8].copy_from_slice(STAGE2_MAGIC);
    let address = STAGE2_MEMORY.address as u32;
    let fields = [
        STAGE2_VERSION,
        0,
        STAGE2_BYTES as u32,
        STAGE2_BYTES as u32 + 0x100,
        address,
        address + STAGE2_HEADER_BYTES,
    ];
    for (n, value) in fields.into_iter().enumerate() {
        put(&mut image, 8 + 4 * n, value).unwrap();
    }
    image
}
fn layout(image: &[u8], symbols: serde_json::Value) -> String {
    serde_json::json!({
        "schema": 1,
        "image_bytes": image.len(),
        "image_sha256": fujimod_firmware::sha256(image),
        "symbols": symbols,
    })
    .to_string()
}
fn stage1_layout(image: &[u8]) -> String {
    layout(
        image,
        serde_json::json!({"sdb2_entry": 0, "sdb2_binding": BINDING, "setup_sd_board": BOARD,
                           "stage1_setups": SETUPS}),
    )
}
fn stage2_layout(image: &[u8]) -> String {
    layout(image, serde_json::json!({"fm_xp5_bodies": BODIES}))
}

fn build_images(
    first: &[u8],
    second: &[u8],
    bodies: &[(Setup, FirmwareSdBootV2)],
) -> Result<Vec<File>> {
    let bodies: Vec<_> = bodies.iter().map(|(setup, facts)| (setup, facts)).collect();
    build(
        &Asset {
            image: first,
            layout: &stage1_layout(first),
        },
        &Asset {
            image: second,
            layout: &stage2_layout(second),
        },
        &bodies,
    )
}
fn refusal(first: &[u8], second: &[u8]) -> String {
    build_images(first, second, &[body("cam-100", 1)])
        .unwrap_err()
        .to_string()
}
fn body_refusal(bodies: &[(Setup, FirmwareSdBootV2)]) -> String {
    build_images(&stage1_image(), &stage2_image(), bodies)
        .unwrap_err()
        .to_string()
}

fn long(bytes: &[u8], at: usize, n: usize) -> u64 {
    u64::from_le_bytes(bytes[at + 8 * n..][..8].try_into().unwrap())
}

#[test]
fn both_stages_hold_every_body_in_order() {
    let mut bodies = [body("cam-100", 0x1111), body("cam-200", 0x2222)];
    bodies[1].0.card_loader = CardLoader::Xe5;
    bodies[1].0.stock_selector = None;
    bodies[1].1.header.crc32 = 0x3333;
    let files = build_images(&stage1_image(), &stage2_image(), &bodies).unwrap();
    let names: Vec<_> = files.iter().map(|file| file.name.as_str()).collect();
    assert_eq!(names, ["marble_init.bin", "FM_XP5.BIN"]);

    let marble = &files[0].bytes;
    let start = STAGE1_START as usize;
    assert_eq!(
        word(marble, 0).unwrap(),
        0x1400_0000 | (STAGE1_START as u32 / 4)
    );
    assert!(marble[4..start].iter().all(|byte| *byte == 0));
    let program = &marble[start..];
    assert_eq!(program.len(), STAGE1_BYTES);
    assert_eq!(program[..BINDING], [0x11; BINDING]);
    let (setup, facts) = &bodies[0];
    // The processor's facts: the flash controller, where the setup is copied and its limit.
    assert_eq!(long(program, BINDING, 1), setup.flash.controller);
    assert_eq!(long(program, BINDING, 30), setup.base);
    assert_eq!(long(program, BINDING, 33), setup.base + STAGE1_START);
    // No body's: header and setup CRC-32, the calls, and the reset stage to the staging buffer.
    for n in [28, 31, 32].into_iter().chain(34..52) {
        assert_eq!(long(program, BINDING, n), 0, "binding word {n}");
    }
    assert_eq!(program[BINDING + 54 * 8..][..4], *b"xp5\0");
    assert_eq!(long(program, BOARD, 0), setup.board.host);
    let row = |n: usize| -> Vec<u32> {
        (0..8)
            .map(|k| word(program, SETUPS + n * SETUP_ROW_BYTES + 4 * k).unwrap())
            .collect()
    };
    let call = &facts.initializer_call;
    let shared = [
        facts.setup.size as u32,
        call.address as u32,
        call.word,
        setup.delay.address as u32,
    ];
    assert_eq!(row(0), [&[0x1111][..], &shared, &[4, 0, 0]].concat());
    assert_eq!(row(1), [&[0x2222][..], &shared, &[1, 1, 0]].concat());
    assert_eq!(row(2), [0; 8]);

    let stage2 = &files[1].bytes;
    assert_eq!(stage2.len(), STAGE2_BYTES);
    let mut unsealed = stage2.clone();
    unsealed[STAGE2_CRC32..STAGE2_CRC32 + 4].fill(0);
    assert_eq!(word(stage2, STAGE2_CRC32).unwrap(), crc32(&unsealed));
    for (n, (_, facts)) in bodies.iter().enumerate() {
        let at = BODIES + n * BINDING_BYTES;
        assert_eq!(long(stage2, at, 0), 1);
        assert_eq!(long(stage2, at, 28), u64::from(facts.header.crc32));
        assert_eq!(long(stage2, at, 32), u64::from(facts.setup.crc32));
        assert_eq!(long(stage2, at, 48), facts.resident_region.address);
        assert_eq!(long(stage2, at, 50), facts.staging().address);
        let id = facts.firmware_id.as_bytes();
        assert_eq!(stage2[at + 54 * 8..][..id.len()], *id);
    }
    assert!(
        stage2[BODIES + 2 * BINDING_BYTES..]
            .iter()
            .all(|byte| *byte == 0)
    );
}

#[test]
fn a_damaged_stage_is_refused() {
    let (first, second) = (stage1_image(), stage2_image());
    let (first_layout, second_layout) = (stage1_layout(&first), stage2_layout(&second));
    let (setup, facts) = body("cam-100", 1);
    let differs = |first: &[u8], second: &[u8]| {
        let error = build(
            &Asset {
                image: first,
                layout: &first_layout,
            },
            &Asset {
                image: second,
                layout: &second_layout,
            },
            &[(&setup, &facts)],
        )
        .unwrap_err()
        .to_string();
        assert_eq!(error, "An XP5 SD boot v2 stage differs from its layout");
    };
    let mut flipped = first.clone();
    flipped[8] ^= 1;
    differs(&flipped, &second);
    differs(&first[..first.len() - 4], &second);
    let mut flipped = second.clone();
    flipped[STAGE2_BYTES - 1] ^= 1;
    differs(&first, &flipped);
}

#[test]
fn a_stage_that_does_not_fit_is_refused() {
    let mut large = stage1_image();
    large.resize((WORKSPACE - STAGE1_START) as usize, 0);
    build_images(&large, &stage2_image(), &[body("cam-100", 1)]).unwrap();
    large.extend([0; 4]);
    assert_eq!(
        refusal(&large, &stage2_image()),
        "XP5 SD boot v2 stage 1 exceeds its SRAM window"
    );
    let mut large = stage2_image();
    put(&mut large, 20, STAGE2_MEMORY.size as u32 + 4).unwrap();
    assert_eq!(
        refusal(&stage1_image(), &large),
        "XP5 SD boot v2 stage 2 exceeds its DRAM"
    );
}

#[test]
fn a_stage_whose_header_or_template_changed_is_refused() {
    // The magic, version, CRC-32, size, load address and entry.
    for at in [0, 8, 12, 16, 24, 28] {
        let mut second = stage2_image();
        second[at] ^= 2;
        assert_eq!(
            refusal(&stage1_image(), &second),
            "The XP5 SD boot v2 stage 2 header differs"
        );
    }
    let mut second = stage2_image();
    second[BODIES + 5] = 1;
    assert_eq!(
        refusal(&stage1_image(), &second),
        "An XP5 SD boot v2 stage table differs"
    );
    for (at, message) in [
        (BINDING, "XP5 SD boot v2 binding template changed"),
        (BOARD, "XP5 board template changed"),
        (SETUPS, "An XP5 SD boot v2 stage table differs"),
    ] {
        let mut first = stage1_image();
        first[at] = 7;
        assert_eq!(refusal(&first, &stage2_image()), message);
    }
}

#[test]
fn a_body_the_stages_cannot_start_is_refused() {
    let refused = |change: fn(&mut Setup, &mut FirmwareSdBootV2), message: &str| {
        let (mut setup, mut facts) = body("cam-100", 1);
        change(&mut setup, &mut facts);
        let error = body_refusal(&[(setup, facts)]);
        assert!(error.contains(message), "{error}");
    };
    refused(
        |setup, _| setup.card_loader = CardLoader::Xm5,
        "cam-100: no XP5 SD boot v2 stage is built",
    );
    refused(
        |setup, _| setup.stock_selector = None,
        "cannot run this body's SD board operations",
    );
    refused(
        |setup, _| setup.host_prelude = setup.board.operations[..1].to_vec(),
        "cannot run this body's SD board operations",
    );
    refused(
        |setup, _| setup.stack = setup.base + STAGE1_START,
        "the stock setup reaches into SD boot v2 stage 1",
    );
    refused(
        |_, facts| facts.resident_region.address = STAGE2_MEMORY.address,
        "stage 2 overlaps memory this firmware uses",
    );
    refused(
        |setup, _| {
            let stock = setup.stock_selector.as_mut().unwrap();
            stock.transfer_clock_divider = Some(3);
        },
        "Invalid XP5 transfer clock divider",
    );
    refused(
        |_, facts| facts.initializer_call.word ^= 1,
        "The SD boot v2 facts differ from the XP5 setup facts",
    );
    refused(
        |setup, _| {
            setup.flash.pins.pop();
        },
        "Invalid XP5 flash/lamp binding",
    );
}

#[test]
fn bodies_that_cannot_share_the_stages_are_refused() {
    assert_eq!(
        body_refusal(&[]),
        "The SD boot v2 stages take 1 to 16 bodies"
    );
    let many: Vec<_> = (0..17)
        .map(|n| body(&format!("cam-{n}"), 100 + n))
        .collect();
    build_images(&stage1_image(), &stage2_image(), &many[..16]).unwrap();
    assert_eq!(
        body_refusal(&many),
        "The SD boot v2 stages take 1 to 16 bodies"
    );
    assert_eq!(
        body_refusal(&[body("cam-100", 1), body("cam-200", 1)]),
        "cam-100 and cam-200 have the same stock setup"
    );
    let mut other = body("cam-200", 2);
    other.0.lamp.pin ^= 1;
    assert_eq!(
        body_refusal(&[body("cam-100", 1), other]),
        "The bodies differ in a fact SD boot v2 stage 1 holds once"
    );
}
