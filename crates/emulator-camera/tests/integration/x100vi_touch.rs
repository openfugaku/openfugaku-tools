//! Boot the X100VI 1.31 from its catalog record and tap its touch panel.
//!
//! Set `FUJIMOD_FIRMWARE_LIBRARY` to a firmware library. Without it, or
//! without this firmware in it, the test returns without opening a camera.
use fujimod_catalog_configuration::RunEngine;
use fujimod_emulator_camera::{
    BootCache, Cards, ExecutionPolicy, FirmwareChoice, Library, Request, Start, open,
};
use fujimod_emulator_session::Session;

const FIRMWARE: &str = "x100vi-131";

#[test]
fn stock_reads_both_reports_of_a_tap() {
    let library = Library::from_env().unwrap_or_else(|error| panic!("firmware library: {error}"));
    if !library.firmwares().iter().any(|item| item.id == FIRMWARE) {
        eprintln!("skipped: set FUJIMOD_FIRMWARE_LIBRARY to a firmware library");
        return;
    }
    let request = Request {
        start: Start::Rom,
        run_to_rec: false,
        cards: Cards::default(),
        policy: ExecutionPolicy::Interactive,
        cache: BootCache::Bypass,
        // The catalog's default engine is macOS-only.
        engine: Some(RunEngine::Unicorn),
        ..Request::new("x100vi", FirmwareChoice::Named(FIRMWARE.into()))
    };
    let mut opened = open(&library, &super::support::state(), request)
        .unwrap_or_else(|error| panic!("open: {error}"));
    let quantum = opened.camera.quantum;
    let second = opened.camera.ticks_per_second;
    let session = opened.session_mut();
    let run = |session: &mut Session, ticks: u64| {
        let until = session.board.now() + ticks;
        session.board.run_until(until, quantum).expect("run");
    };
    let panel = |session: &Session| {
        let controllers = session.board.device_states("i2c-controller").unwrap();
        let mut panels = controllers
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|controller| controller["bus"]["targets"].as_array().unwrap())
            .filter(|target| target["taken"].is_object());
        let panel = panels.next().expect("the body's touch panel").clone();
        assert!(panels.next().is_none());
        panel
    };
    // Stock has started its touch driver once it reads the counter that shows the part is alive.
    for _ in 0..16 {
        if panel(session)["alive"] != 0 {
            break;
        }
        run(session, second / 2);
    }
    let before = panel(session);
    assert_ne!(before["alive"], 0, "stock's touch driver runs: {before}");
    assert!(before["ready_at"].is_null(), "no report before a touch");

    let (node, script) = session.touch_input("touchscreen", "tap", 450, 300).unwrap();
    session.touch(&node, &script).unwrap();
    // The part moves to the other record as a read of one begins, and back to the first with
    // each status read, so its contact count and record index show every read stock makes.
    let mut reads = vec![(0, 0)];
    for _ in 0..4_000 {
        run(session, second / 20_000);
        let now = panel(session);
        let read = (
            now["taken"]["down"].as_u64().unwrap(),
            now["record"].as_u64().unwrap(),
        );
        if reads.last() != Some(&read) {
            reads.push(read);
        }
    }
    assert_eq!(
        reads,
        [(0, 0), (1, 0), (1, 1), (1, 0), (0, 0), (0, 1), (0, 0)],
        "for the touch-down, then the lift: the status and both records"
    );
    let after = panel(session);
    assert_eq!(after["inputs"], serde_json::json!([]));
    assert!(after["ready"].is_null(), "no report left: {after}");
    assert_eq!(after["asserted"], false);
    // The last report it took is the lift, where the contact was.
    let [xl, xh] = 450u16.to_le_bytes();
    let [yl, yh] = 300u16.to_le_bytes();
    assert_eq!(
        after["taken"],
        serde_json::json!({
            "down": 0,
            "records": [[1, xl, xh, yl, yh, 0, 0], [0, 0, 0, 0, 0, 0, 0]],
        })
    );
}
