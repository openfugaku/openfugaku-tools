//! Imaging frame timing admission only; no guest instructions execute.
use crate::support;
use serde_json::{Value, json};
fn input() -> Value {
    json!({"ram_size":65536,"cores":1,"discovery":false,"cbar":0x20000000u32})
}
fn imaging() -> Value {
    json!([
        [
            0xfff6c000u64,
            0xfff69000u64,
            [300, 301],
            [302, 303],
            [304, 305],
            null
        ],
        [1_000_000, 500_000, 20_000, 100],
        [[0x51, 8], [0, 1]],
        null
    ])
}
fn timing(clock_hz: u64) -> Value {
    json!({"readout": 0, "shutter_register": 0x18, "clock_hz": clock_hz,
        "ticks_per_second": 54_000_000})
}
#[test]
fn frame_timing_needs_the_imaging_wiring_and_a_clock() {
    let mut board = input();
    board["imaging_frame_timing"] = timing(72_000_000);
    let error = support::open(serde_json::from_value(board.clone()).unwrap())
        .err()
        .unwrap();
    assert!(error.contains("requires the imaging wiring"), "{error}");
    board["imaging"] = imaging();
    assert!(support::open(serde_json::from_value(board.clone()).unwrap()).is_ok());
    board["imaging_frame_timing"] = timing(0);
    let error = support::open(serde_json::from_value(board.clone()).unwrap())
        .err()
        .unwrap();
    assert!(error.contains("needs a sensor clock"), "{error}");
    board["imaging_frame_timing"]["extra"] = json!(1);
    assert!(serde_json::from_value::<fujimod_emulator_xp4_board::Definition>(board).is_err());
}
/// The display whose frames start the sensor's must be a declared LCDC: with any other address the
/// sensor would run free without a word.
#[test]
fn a_display_sync_names_a_declared_lcdc() {
    const LCDC: u64 = 0xfffa_9000;
    let mut board = input();
    board["imaging"] = imaging();
    board["imaging_frame_timing"] = timing(72_000_000);
    board["imaging_frame_timing"]["display_sync"] =
        json!({"lines": 65500, "display": LCDC, "frame_ticks": 900_900});
    let open = |board: &Value| support::open(serde_json::from_value(board.clone()).unwrap());
    let error = open(&board).err().unwrap();
    assert!(error.contains("no declared LCDC"), "{error}");
    board["lcdc"] = json!([[LCDC, 2, 117, 118, "abgr8888-straight", null, null]]);
    assert!(open(&board).is_ok());
    board["imaging_frame_timing"]["display_sync"]["display"] = json!(LCDC + 0x1000);
    let error = open(&board).err().unwrap();
    assert!(error.contains("0xfffaa000"), "{error}");
}
