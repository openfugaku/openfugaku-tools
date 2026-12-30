//! X-Pro2 5.11 power-off: the sensor cleaning unit's interrupt, not the
//! firmware's own timeout, lets the camera release its supply.
//!
//! Without the interrupt the firmware ends the cleaning from a 20 s timer, in
//! the same step as the interrupt would. Reaching that step therefore proves
//! nothing about the cleaning unit; the test checks which of the two led there.
//!
//! Set `FUJIMOD_FIRMWARE_LIBRARY` to a library holding the X-Pro2 5.11 update.
//! Without it the test returns without opening a camera. Build with
//! `--release`: the run emulates about 20 guest seconds.
use crate::support::{library_for, state};
use fujimod_emulator_camera::{ExecutionPolicy, FirmwareChoice, Request, input::Input, open};

const FIRMWARE: &str = "xpro2-511";

/// Imaging control +0x3c4, whose bit 0 starts a cleaning.
const CLEANING_RUN: u64 = 0xfff3_93c4;
/// Power control +0x04, whose bit 0 holds the supply.
const POWER_HOLD: u64 = 0xfff1_0004;

/// The firmware's handler of the cleaning interrupt.
const INTERRUPT_HANDLER: u64 = 0x16b_4df4;
/// The callback of the 20 s timer the firmware starts with the cleaning.
const TIMEOUT_CALLBACK: u64 = 0x16b_4dd8;
/// The step that ends the cleaning, whichever of the two came first.
const COMPLETION: u64 = 0x16b_4d2c;

#[test]
fn the_cleaning_interrupt_ends_the_power_off_before_the_timeout() {
    let Some(library) = library_for(FIRMWARE) else {
        eprintln!("skipped: firmware library has no {FIRMWARE} update");
        return;
    };
    let request = Request {
        policy: ExecutionPolicy::Interactive,
        settings: [("language", "en"), ("setup", "done")]
            .map(|(name, value)| (name.into(), value.into()))
            .into(),
        ..Request::new("xpro2", FirmwareChoice::Named(FIRMWARE.into()))
    };
    let mut opened =
        open(&library, &state(), request).unwrap_or_else(|error| panic!("open: {error}"));
    let camera = &mut opened.camera;
    let (quantum, second) = (camera.quantum, camera.ticks_per_second);
    let session = &mut camera.session;
    let cleaning_ticks = session.definition["devices"]["nodes"]
        .as_array()
        .and_then(|nodes| nodes.iter().find(|node| node["name"] == "imaging"))
        .and_then(|node| node["model"]["cleaning"]["ticks"].as_u64())
        .expect("the X-Pro2 declares a sensor cleaning unit");

    // To the shooting screen, then a second of idle REC.
    while session
        .board
        .run_report()
        .unwrap()
        .shooting_screen
        .is_none()
    {
        let now = session.board.now();
        assert!(now < 30 * second, "no shooting screen by tick {now}");
        session
            .run_window(u64::MAX, quantum, None, Some(now + second / 4))
            .unwrap();
    }
    let idle = session.board.now() + second;
    session
        .run_window(u64::MAX, quantum, None, Some(idle))
        .unwrap();
    opened.release_holds().unwrap();

    let session = &mut opened.camera.session;
    session
        .board
        .watch_pcs(&[COMPLETION, TIMEOUT_CALLBACK, INTERRUPT_HANDLER])
        .unwrap();
    session
        .board
        .transaction_watch_begin(
            vec![
                (CLEANING_RUN, CLEANING_RUN + 4),
                (POWER_HOLD, POWER_HOLD + 4),
            ],
            64,
        )
        .unwrap();
    let off = session.board.now();
    Input::new(session, &opened.resolved, quantum, second)
        .position("power_switch", "OFF")
        .unwrap();
    // Past the 20 s timeout, so a camera that needs it is reported as such.
    while !session.powered_off() && session.board.now() < off + 25 * second {
        let now = session.board.now();
        session
            .run_window(u64::MAX, quantum, None, Some(now + second / 4))
            .unwrap();
    }

    let watched = session.board.transaction_watch_end().unwrap();
    assert_eq!(watched.omitted, 0);
    let written = |address: u64, bit: u64| {
        let ticks: Vec<u64> = watched
            .transactions
            .iter()
            .filter(|t| t.operation == "write" && t.address == address && t.value & 1 == bit)
            .map(|t| t.tick)
            .collect();
        assert_eq!(ticks.len(), 1, "writes of {bit} to {address:#x}: {ticks:?}");
        ticks[0]
    };
    let entries = session.board.pc_entries();
    let entered = |pc: u64| {
        entries
            .iter()
            .filter(|entry| entry["pc"] == pc)
            .filter_map(|entry| entry["tick"].as_u64())
            .min()
    };
    assert_eq!(entered(TIMEOUT_CALLBACK), None, "the timeout ran");
    let started = written(CLEANING_RUN, 1);
    let released = written(POWER_HOLD, 0);
    let interrupt = entered(INTERRUPT_HANDLER);
    let completed = entered(COMPLETION);
    eprintln!(
        "ticks after OFF: start {}, interrupt {:?}, completion {:?}, supply released {}",
        started - off,
        interrupt.map(|tick| tick - off),
        completed.map(|tick| tick - off),
        released - off
    );
    let interrupt = interrupt.expect("no cleaning interrupt");
    let completed = completed.expect("the cleaning did not end");
    assert!(
        interrupt >= started + cleaning_ticks,
        "interrupt at {interrupt}, {cleaning_ticks} ticks of cleaning from {started}"
    );
    assert!(completed > interrupt, "{completed} <= {interrupt}");
    assert!(released > completed, "{released} <= {completed}");
}
