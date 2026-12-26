//! Run the installed X100V 3.01 firmware from its application start.
//!
//! Set `FUJIMOD_FIRMWARE_LIBRARY` to a firmware library. Without it,
//! the tests return without opening a camera.
use crate::support::{library_for, state};
use fujimod_emulator_camera::{
    ExecutionPolicy, FirmwareChoice, Opened, Request,
    input::{Button, Input},
    open,
};

const FIRMWARE: &str = "x100v-301";
/// The firmware's ADC samples, one word per channel.
const SAMPLES: u64 = 0x0157_9320;
const SWITCH: &str = "power_switch";
/// An instruction allowance no run here reaches; the guest clock ends each one.
const INSTRUCTIONS: u64 = 20_000_000_000;

fn camera(settings: &[(&str, &str)]) -> Option<Opened> {
    let Some(library) = library_for(FIRMWARE) else {
        eprintln!("skipped: firmware library has no {FIRMWARE} update");
        return None;
    };
    let request = Request {
        policy: ExecutionPolicy::Interactive,
        settings: settings
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect(),
        ..Request::new("x100v", FirmwareChoice::Named(FIRMWARE.into()))
    };
    Some(open(&library, &state(), request).unwrap_or_else(|error| panic!("{FIRMWARE}: {error}")))
}

/// Run `milliseconds` of guest time, stopping early once the supply is off.
fn run(opened: &mut Opened, milliseconds: u64) {
    let (quantum, rate) = (opened.camera.quantum, opened.camera.ticks_per_second);
    let session = opened.session_mut();
    let end = session.board.now() + milliseconds * rate / 1000;
    while session.board.now() < end && !session.powered_off() {
        // A short window lets the contact driver apply a due input.
        let until = end.min(session.board.now() + rate / 20);
        session
            .run_window(INSTRUCTIONS, quantum, None, Some(until))
            .unwrap_or_else(|error| panic!("{FIRMWARE}: {error}"));
    }
}

fn at_shooting_screen(opened: &Opened) -> bool {
    let report = opened.session().board.run_report().unwrap();
    report.shooting_screen.is_some()
}

/// Connect the panel, whose ADC bands come from the configuration the firmware has loaded.
fn connect_panel(opened: &mut Opened) {
    let camera = &mut opened.camera;
    fujimod_emulator_controls::connect(
        &mut camera.session,
        &opened.resolved.reference,
        camera.ticks_per_second,
    )
    .expect("control panel");
}

fn input(opened: &mut Opened) -> Input<'_> {
    let camera = &mut opened.camera;
    Input::new(
        &mut camera.session,
        &opened.resolved,
        camera.quantum,
        camera.ticks_per_second,
    )
}

fn switch(opened: &mut Opened, position: &str) {
    input(opened)
        .position(SWITCH, position)
        .unwrap_or_else(|error| panic!("{SWITCH} {position}: {error}"));
}

/// The sixteen-byte profile header in the loader handoff the kernel reads.
fn handoff_header(opened: &Opened) -> [u8; 16] {
    let startup = opened.resolved.reference.application_startup.as_ref();
    let address = startup.unwrap().loader_handoff.address + 0x148;
    let mut header = [0; 16];
    let board = &opened.session().board;
    board.read_physical(address, &mut header).unwrap();
    header
}

/// The erase unit the firmware's NOR driver chose from the flash controller.
fn erase_unit(opened: &Opened) -> u32 {
    let mut word = [0; 4];
    let board = &opened.session().board;
    board.read_physical(0x0157_5b9c, &mut word).unwrap();
    u32::from_le_bytes(word)
}

/// The generated profile skips first-start setup, and what the firmware saves
/// when it is switched off brings it back to the shooting screen: the header
/// words its power controller retains reach the loader handoff again, not the
/// ones the camera was opened with.
#[test]
fn setup_done_reaches_the_shooting_screen_and_survives_a_power_cycle() {
    let Some(mut opened) = camera(&[("setup", "done"), ("language", "en")]) else {
        return;
    };
    let generated = handoff_header(&opened);
    run(&mut opened, 4_000);
    assert!(
        at_shooting_screen(&opened),
        "no shooting screen after setup"
    );
    assert_eq!(erase_unit(&opened), 0x10000, "a real X100V's erase unit");
    connect_panel(&mut opened);
    switch(&mut opened, "OFF");
    run(&mut opened, 4_000);
    assert!(opened.session().powered_off(), "the supply hold stayed on");
    switch(&mut opened, "ON");
    let header = handoff_header(&opened);
    // The firmware records its session in the header before it releases the supply.
    assert_ne!(
        header, generated,
        "the restart kept the opened camera's header"
    );
    assert_eq!(header[14], 0xaa, "{header:02x?}");
    assert_eq!(
        header.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)),
        0
    );
    assert!(
        !at_shooting_screen(&opened),
        "the cold start kept a milestone"
    );
    run(&mut opened, 4_000);
    assert!(
        at_shooting_screen(&opened),
        "no shooting screen after OFF/ON"
    );
    assert_eq!(erase_unit(&opened), 0x10000, "erase unit after OFF/ON");
}

/// A camera without a saved profile stops at first-start setup, which the
/// located REC state must not mistake for the shooting screen.
#[test]
fn a_camera_without_settings_stops_at_first_start_setup() {
    let Some(mut opened) = camera(&[]) else {
        return;
    };
    run(&mut opened, 4_000);
    assert!(!at_shooting_screen(&opened));
}

/// The focus lever's directions share ADC channel 2 with its four diagonals, which the panel
/// does not offer: the firmware must read the pressed key alone, and none once it is released.
#[test]
fn the_focus_lever_never_reads_as_a_diagonal() {
    let Some(mut opened) = camera(&[("setup", "done"), ("language", "en")]) else {
        return;
    };
    run(&mut opened, 4_000);
    connect_panel(&mut opened);
    // Channel 2 of the firmware's sample array, and the scanner's bands in its loaded
    // configuration: rows 5 to 12 are down, left, right and up, each before a diagonal's.
    let word = |opened: &Opened, address: u64| {
        let mut word = [0; 2];
        let board = &opened.session().board;
        board.read_physical(address, &mut word).unwrap();
        u16::from_le_bytes(word)
    };
    let configuration = {
        let mut pointer = [0; 4];
        let board = &opened.session().board;
        board.read_physical(0x0159_edb4, &mut pointer).unwrap();
        u64::from(u32::from_le_bytes(pointer))
    };
    let rows = |opened: &Opened| -> Vec<u32> {
        let sample = word(opened, SAMPLES + 2 * 2);
        (0..8u32)
            .filter(|row| {
                let at = configuration + 14355 + 4 * u64::from(*row);
                (word(opened, at + 2)..=word(opened, at)).contains(&sample)
            })
            .map(|row| row + 5)
            .collect()
    };
    assert!(rows(&opened).is_empty(), "at rest");
    for (id, row) in [
        ("focus_stick.down", Some(5)),
        ("focus_stick.left", Some(6)),
        ("focus_stick.right", Some(8)),
        ("focus_stick.up", Some(10)),
        ("focus_stick.press", None),
    ] {
        input(&mut opened).button(id, Button::Hold(None)).unwrap();
        run(&mut opened, 100);
        assert_eq!(rows(&opened), Vec::from_iter(row), "{id} held");
        input(&mut opened).button(id, Button::Release).unwrap();
        run(&mut opened, 100);
        assert!(rows(&opened).is_empty(), "{id} released");
    }
}
