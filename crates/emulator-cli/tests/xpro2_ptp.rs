//! X-Pro2 5.11 over its emulated USB port, against what a real X-Pro2 on
//! 5.11 answered over WebUSB on 2026-12-20 and 2026-12-21
//! (research/xpro2/usb-service-entry.md, "On a real X-Pro2" and "Other PTP
//! features on a real X-Pro2").
//!
//! Set `FUJIMOD_FIRMWARE_LIBRARY` to a firmware library holding the X-Pro2
//! 5.11 update. Without it each test returns without starting the emulator.
//! Each test boots the camera, selects a PC connection mode through the
//! menus where needed, plugs the cable and reads the `FUJIMOD ptp` lines the
//! run prints. Each run emulates 15 to 45 guest seconds; build with
//! `--release` (and `--no-default-features` without Boost headers), or the
//! unoptimized emulator takes hours.
use std::process::Command;

const FIRMWARE: &str = "xpro2-511";

fn installed() -> bool {
    let library = fujimod_emulator_camera::Library::from_env()
        .unwrap_or_else(|error| panic!("firmware library: {error}"));
    let found = library
        .firmwares()
        .iter()
        .any(|installed| installed.id == FIRMWARE);
    if !found {
        eprintln!("skipped: set FUJIMOD_FIRMWARE_LIBRARY to a library with {FIRMWARE}");
    }
    found
}

fn press(at_ms: u64, control: &str) -> serde_json::Value {
    serde_json::json!({"at_ms": at_ms, "press": {"control": control}})
}

/// From REC to the PC CONNECTION MODE options (SET UP > CONNECTION SETTING),
/// then `down` presses to the wanted mode, OK, and a half press back to REC.
/// The menus take about a second per press.
fn pc_connection_mode(down: usize) -> (Vec<serde_json::Value>, u64) {
    let mut presses = vec![("EXE_M", 1000), ("LEFT", 1000)];
    presses.extend([("DOWN", 1000); 5]);
    presses.push(("RIGHT", 1000));
    presses.extend([("DOWN", 1000); 6]);
    presses.push(("RIGHT", 1000));
    presses.extend([("DOWN", 1000); 4]);
    presses.push(("RIGHT", 1300));
    presses.extend(std::iter::repeat_n(("DOWN", 1000), down));
    presses.extend([("", 1000), ("EXE_M", 1500), ("S1", 1000)]);
    let mut at = 13_000;
    let mut actions = Vec::new();
    for (control, gap) in presses {
        if !control.is_empty() {
            actions.push(press(at, control));
        }
        at += gap;
    }
    (actions, at)
}

/// The `FUJIMOD usb` and `FUJIMOD ptp` lines of one run: the cable at `at`,
/// then the enumeration and the given PTP actions 2.5 s later.
fn run(
    camera: serde_json::Value,
    mut actions: Vec<serde_json::Value>,
    at: u64,
    ptp: &[&str],
) -> String {
    let enumerate = at + 2500;
    actions.push(serde_json::json!({"at_ms": at, "usb": {"connected": true}}));
    actions.push(serde_json::json!({"at_ms": enumerate, "usb_enumerate": {}}));
    for action in ptp {
        actions.push(serde_json::json!({"at_ms": enumerate, *action: {}}));
    }
    let seconds = enumerate / 1000 + 2;
    let output = Command::new(env!("CARGO_BIN_EXE_fujimod-emulator"))
        .args(["boot", "--seconds", &seconds.to_string(), "--camera"])
        .arg(camera.to_string())
        .arg("--actions")
        .arg(serde_json::Value::Array(actions).to_string())
        .output()
        .expect("run fujimod-emulator");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let lines = stderr
        .lines()
        .filter(|line| line.starts_with("FUJIMOD usb") || line.starts_with("FUJIMOD ptp"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        output.status.success(),
        "fujimod-emulator failed: {}\n{lines}",
        stderr.lines().last().unwrap_or_default()
    );
    lines
}

/// A card with one four-byte JPEG (SOI, EOI) in `DCIM/100_FUJI`, so that the
/// firmware lists the card's folders.
fn camera() -> serde_json::Value {
    serde_json::json!({
        "body": "xpro2",
        "firmware": "5.11",
        "settings": {"language": "en", "setup": "done"},
        "sd_card": {"files": {"DCIM/100_FUJI/DSCF0001.JPG": {"bytes": "/9j/2Q=="}}}
    })
}

fn has(lines: &str, expected: &str) {
    assert!(
        lines.lines().any(|line| line.contains(expected)),
        "no line with {expected:?} in:\n{lines}"
    );
}

/// USB CARD READER, the default mode. The camera refused the USB mode
/// property and listed one folder per card slot at the root, then `DCIM`.
#[test]
fn the_card_reader_lists_a_folder_per_slot_then_dcim() {
    if !installed() {
        return;
    }
    let lines = run(camera(), Vec::new(), 5000, &["ptp_checks"]);
    has(&lines, "ptp check usb mode: 0x200a");
    has(&lines, "card 0x10000001 /: SLOT 1/");
    has(&lines, "card 0x10000001 /SLOT 1/: DCIM/");
    has(&lines, "card 0x10000001 /SLOT 1/DCIM/: 100_FUJI/");
}

/// USB TETHER SHOOTING FIXED with the focus selector on M, as the camera's
/// tether shots ran: 38 controls described and 31 writable, a JPEG frame
/// with association type 7, the 5-byte focus area descriptor, battery and
/// histogram values refused, and InitiateCapture refused with 0x2002 after
/// the half press and the unlocks during live view.
#[test]
fn tether_shooting_answers_as_the_camera() {
    if !installed() {
        return;
    }
    let (mut actions, at) = pc_connection_mode(2);
    actions.push(press(at, "MF_AF_M"));
    let lines = run(camera(), actions, at + 700, &["ptp_tether", "ptp_checks"]);
    has(&lines, "ptp tether: 38 controls described, 31 writable");
    has(
        &lines,
        "ptp tether: saved frame \"DSCF0001.jpg\" format 0x3801 association 7",
    );
    has(&lines, "ptp check usb mode: Tether");
    has(&lines, "ptp check d395 descriptor: 95d301ffff");
    has(&lines, "ptp check 5001 value: 0x200a");
    has(&lines, "ptp check d22f value: 0x200a");
    has(&lines, "ptp check live view start: ok");
    has(&lines, "ptp check live view gesture 0x0200: capture 0x2002");
    has(&lines, "ptp check live view gesture 0x0004: capture 0x2002");
    has(&lines, "ptp check live view gesture 0x0001: capture 0x2002");
}

/// USB TETHER SHOOTING FIXED in AF-S on the flat stand-in picture, like the
/// camera on a blank wall: the half press reports AF status 3, the focus
/// position reads 0, and InitiateOpenCapture answers busy (0x2019) for a
/// while before it is accepted.
#[test]
fn a_failed_focus_leaves_the_camera_busy() {
    if !installed() {
        return;
    }
    let (actions, at) = pc_connection_mode(2);
    let lines = run(camera(), actions, at, &["ptp_checks"]);
    has(&lines, "ptp check focus mode: 0x8001");
    has(&lines, "ptp check focus position: 0");
    has(
        &lines,
        "ptp check autofocus: Err(Protocol(\"focus failed\"))",
    );
    let busy = lines
        .lines()
        .find_map(|line| line.split("ptp check live view start: ok after ").nth(1))
        .and_then(|rest| rest.split(' ').next())
        .and_then(|count| count.parse::<u32>().ok())
        .unwrap_or_else(|| panic!("no live view start in:\n{lines}"));
    assert!(busy > 0, "InitiateOpenCapture was not busy:\n{lines}");
}

/// USB RAW CONV./BACKUP RESTORE: `backup::download` returns object 0, a
/// 5,628-byte X-Pro2 settings file, as on the camera.
#[test]
fn raw_conversion_mode_downloads_the_settings_backup() {
    if !installed() {
        return;
    }
    let (actions, at) = pc_connection_mode(3);
    let lines = run(camera(), actions, at, &["ptp_checks"]);
    has(&lines, "ptp check usb mode: RawConversion");
    has(
        &lines,
        "ptp check backup: object 0, 5628 bytes, model \"X-Pro2\"",
    );
}
