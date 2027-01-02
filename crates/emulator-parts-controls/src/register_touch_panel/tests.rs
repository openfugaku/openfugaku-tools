use super::*;
use fujimod_emulator_devices::test_host::recording::RecordingHost;

const LINE: u32 = 102;
const EMPTY: [u8; 7] = [0; 7];

fn panel() -> RegisterTouchPanel {
    RegisterTouchPanel::new(Options {
        interrupt: LINE,
        width: 900,
        height: 600,
    })
    .unwrap()
}
fn input(tick: u64, contact: usize, phase: Phase, x: u16, y: u16) -> ContactInput {
    ContactInput {
        tick,
        contact,
        phase,
        x,
        y,
    }
}
fn update(panel: &mut RegisterTouchPanel, host: &mut RecordingHost, now: u64) {
    host.now = now;
    panel.update(&mut Cx::new(host, 0, 0, 0), false);
}
fn command(panel: &mut RegisterTouchPanel, bytes: &[u8]) -> Result<(), String> {
    panel.start(false);
    panel.select(bytes[0]);
    let result = bytes[1..].iter().try_for_each(|byte| panel.write(0, *byte));
    panel.stop();
    result
}
/// Name a command, then read its answer in a transaction of its own.
fn read(panel: &mut RegisterTouchPanel, name: u8, bytes: usize) -> Vec<u8> {
    command(panel, &[name]).unwrap();
    panel.start(true);
    let answer = (0..bytes).map(|_| panel.read(0).unwrap()).collect();
    panel.stop();
    answer
}
/// The status and both records, as a host reads them after an interrupt.
fn report(panel: &mut RegisterTouchPanel, host: &mut RecordingHost) -> (Vec<u8>, [Vec<u8>; 2]) {
    let status = read(panel, STATUS, 2);
    let records = [(); 2].map(|()| read(panel, CONTACT, RECORD_BYTES));
    let now = host.now;
    update(panel, host, now);
    (status, records)
}
fn record(flags: u8, x: u16, y: u16) -> Vec<u8> {
    let ([xl, xh], [yl, yh]) = (x.to_le_bytes(), y.to_le_bytes());
    vec![flags, xl, xh, yl, yh, 0, 0]
}

#[test]
fn a_tap_is_a_report_with_the_contact_and_one_without_with_an_interrupt_each() {
    let mut host = RecordingHost::default();
    let mut panel = panel();
    assert_eq!(panel.next_deadline(0), None);
    let tap = [
        input(5_000, 0, Phase::Down, 700, 300),
        input(5_000 + SCAN_NS, 0, Phase::Up, 700, 300),
    ];
    panel.touch(1_000, &tap).unwrap();
    assert_eq!(panel.next_deadline(1_000), Some(5_000));
    update(&mut panel, &mut host, 4_999);
    assert!(host.irqs.is_empty());
    update(&mut panel, &mut host, 5_000);
    assert_eq!(host.irqs, [(LINE, true)]);
    assert_eq!(panel.next_deadline(5_000), None, "waits for the reader");

    // The reader takes longer than the tap lasts and still sees both edges.
    host.now = 5_000 + 3 * SCAN_NS;
    let (status, records) = report(&mut panel, &mut host);
    assert_eq!(status, [1, 0]);
    assert_eq!(records, [record(0x81, 700, 300), EMPTY.to_vec()]);
    assert_eq!(
        host.irqs,
        [(LINE, true), (LINE, false), (LINE, true)],
        "the line falls before the report of the lift raises it"
    );
    let (status, records) = report(&mut panel, &mut host);
    assert_eq!(status, [0, 0]);
    assert_eq!(records, [record(0x01, 700, 300), EMPTY.to_vec()]);
    assert_eq!(host.irqs.len(), 4);
    assert_eq!(panel.next_deadline(host.now), None);
}

#[test]
fn a_contact_left_alone_is_the_first_record_and_moves_coalesce() {
    let mut host = RecordingHost::default();
    let mut panel = panel();
    let script = [
        input(0, 0, Phase::Down, 0, 0),
        input(0, 1, Phase::Down, 899, 599),
        input(1, 1, Phase::Move, 800, 500),
        input(2, 1, Phase::Move, 700, 400),
        input(SCAN_NS + 1, 0, Phase::Up, 0, 0),
        input(2 * SCAN_NS + 1, 1, Phase::Up, 700, 400),
    ];
    panel.touch(0, &script).unwrap();
    update(&mut panel, &mut host, 0);
    let (status, records) = report(&mut panel, &mut host);
    assert_eq!(status, [2, 0]);
    assert_eq!(records, [record(0x81, 0, 0), record(0x82, 899, 599)]);
    update(&mut panel, &mut host, 2);
    assert_eq!(panel.next_deadline(2), Some(SCAN_NS));
    update(&mut panel, &mut host, SCAN_NS);
    let (_, records) = report(&mut panel, &mut host);
    assert_eq!(records[1], record(0x82, 700, 400));
    update(&mut panel, &mut host, 2 * SCAN_NS);
    let (status, records) = report(&mut panel, &mut host);
    assert_eq!(status, [1, 0]);
    assert_eq!(records, [record(0x82, 700, 400), EMPTY.to_vec()]);
    update(&mut panel, &mut host, 3 * SCAN_NS);
    let (status, records) = report(&mut panel, &mut host);
    assert_eq!(status, [0, 0]);
    assert_eq!(records, [EMPTY.to_vec(), record(0x02, 700, 400)]);
}

#[test]
fn a_report_that_becomes_ready_does_not_change_the_records_being_read() {
    let mut host = RecordingHost::default();
    let mut panel = panel();
    let script = [
        input(0, 0, Phase::Down, 10, 20),
        input(1, 0, Phase::Move, 30, 40),
    ];
    panel.touch(0, &script).unwrap();
    update(&mut panel, &mut host, 0);
    assert_eq!(read(&mut panel, STATUS, 2), [1, 0]);
    update(&mut panel, &mut host, SCAN_NS);
    assert_eq!(read(&mut panel, CONTACT, 7), record(0x81, 10, 20));
    assert_eq!(read(&mut panel, STATUS, 2), [1, 0]);
    assert_eq!(read(&mut panel, CONTACT, 7), record(0x81, 30, 40));
}

#[test]
fn off_stops_reports_and_a_held_contact_is_reported_after_on() {
    let mut host = RecordingHost::default();
    let mut panel = panel();
    panel.touch(0, &[input(0, 0, Phase::Down, 10, 20)]).unwrap();
    update(&mut panel, &mut host, 0);
    command(&mut panel, &[0x01, 0]).unwrap();
    command(&mut panel, &[0x02, 0]).unwrap();
    update(&mut panel, &mut host, 1);
    assert_eq!(host.irqs, [(LINE, true), (LINE, false)]);
    update(&mut panel, &mut host, 2 * SCAN_NS);
    command(&mut panel, &[0x02, 1]).unwrap();
    update(&mut panel, &mut host, 2 * SCAN_NS);
    assert_eq!(host.irqs.len(), 2, "both commands turn it on");
    command(&mut panel, &[0x01, 1]).unwrap();
    update(&mut panel, &mut host, 2 * SCAN_NS);
    assert_eq!(host.irqs.len(), 3);
    assert_eq!(report(&mut panel, &mut host).1[0], record(0x81, 10, 20));
}

#[test]
fn off_forgets_the_report_taken_last() {
    let mut host = RecordingHost::default();
    let mut panel = panel();
    let hold = [
        input(0, 0, Phase::Down, 10, 20),
        input(2, 0, Phase::Up, 10, 20),
    ];
    panel.touch(0, &hold).unwrap();
    update(&mut panel, &mut host, 0);
    assert_eq!(read(&mut panel, STATUS, 2), [1, 0]);
    assert_eq!(read(&mut panel, CONTACT, 7), record(0x81, 10, 20));
    command(&mut panel, &[0x01, 0]).unwrap();
    update(&mut panel, &mut host, 2);
    command(&mut panel, &[0x01, 1]).unwrap();
    update(&mut panel, &mut host, 2 * SCAN_NS);
    assert_eq!(host.irqs, [(LINE, true), (LINE, false)]);
    let (status, records) = report(&mut panel, &mut host);
    assert_eq!(status, [0, 0]);
    assert_eq!(records, [EMPTY.to_vec(), EMPTY.to_vec()]);
}

#[test]
fn configuration_is_accepted_the_counter_advances_and_the_rest_refuses() {
    let mut host = RecordingHost::default();
    let mut panel = panel();
    for name in [0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x0a] {
        command(&mut panel, &[name, 1]).unwrap();
    }
    command(&mut panel, &[&[0x30][..], &[0; 30]].concat()).unwrap();
    command(&mut panel, &[0xf4, 0x2c, 0x01]).unwrap();
    command(&mut panel, &[0xf5, 0xf4, 0x01]).unwrap();
    command(&mut panel, &[0xf6, 0x12]).unwrap();
    let first = read(&mut panel, ALIVE, 1);
    assert_ne!(read(&mut panel, ALIVE, 1), first);
    assert!(panel.refusal.is_none());

    for refused in [&[0x01, 2][..], &[0xf6, 0x20], &[0x03, 1, 1], &[0x10, 0]] {
        assert!(command(&mut panel, refused).is_err(), "{refused:02x?}");
        assert!(panel.refusal.is_none());
    }
    // An unknown command and missing data have no error path on the bus; the
    // next update refuses them.
    for refused in [&[0x20][..], &[0xf4, 0x2c]] {
        let _ = command(&mut panel, refused);
        assert_eq!(panel.next_deadline(7), Some(7));
        let mut cx = Cx::new(&mut host, 0, 0, 0);
        panel.update(&mut cx, false);
        assert!(cx.refusal().is_some(), "{refused:02x?}");
    }
    command(&mut panel, &[ALIVE]).unwrap();
    panel.start(true);
    panel.read(0).unwrap();
    assert!(panel.read(0).is_err(), "past the answer");
    panel.stop();
    assert!(panel.read(0).is_err());
    assert!(panel.write(0, 0).is_err());

    for script in [
        &[input(10, 2, Phase::Down, 0, 0)][..],
        &[input(10, 0, Phase::Down, 900, 0)],
        &[input(10, 0, Phase::Down, 0, 600)],
        &[input(10, 0, Phase::Up, 0, 0)],
    ] {
        assert!(panel.admit_touch(0, script).is_err());
    }
}

#[test]
fn a_checkpoint_restores_the_report_being_read_and_the_queued_script() {
    let mut host = RecordingHost::default();
    let mut panel = panel();
    let script = [
        input(0, 0, Phase::Down, 1, 2),
        input(0, 1, Phase::Down, 3, 4),
        input(SCAN_NS, 0, Phase::Up, 1, 2),
    ];
    panel.touch(0, &script).unwrap();
    update(&mut panel, &mut host, 0);
    read(&mut panel, STATUS, 2);
    read(&mut panel, CONTACT, 7);
    let saved = panel.checkpoint().unwrap();
    let mut restored = self::panel();
    restored.restore_checkpoint(&saved).unwrap();
    for (path, value) in [
        ("/inputs/0/x", serde_json::json!(900)),
        ("/planned/0", serde_json::json!(true)),
        ("/record", serde_json::json!(2)),
        ("/command", serde_json::json!(0x20)),
        ("/options/interrupt", serde_json::json!(103)),
    ] {
        let mut damaged = panel.save();
        *damaged.pointer_mut(path).unwrap() = value;
        assert!(self::panel().restore(&damaged).is_err(), "{path}");
    }
    for panel in [&mut panel, &mut restored] {
        assert_eq!(read(panel, CONTACT, 7), record(0x82, 3, 4));
        update(panel, &mut host, SCAN_NS);
        assert_eq!(report(panel, &mut host).0, [1, 0]);
    }
    assert_eq!(panel, restored);
}

#[test]
fn two_taps_due_at_once_are_four_reports() {
    let mut host = RecordingHost::default();
    let mut panel = panel();
    let phases = [Phase::Down, Phase::Up, Phase::Down, Phase::Up];
    let taps: Vec<_> = (0..)
        .zip(phases)
        .map(|(tick, phase)| input(tick, 0, phase, 10, 20))
        .collect();
    panel.touch(0, &taps).unwrap();
    for (n, down) in (0..).zip([1, 0, 1, 0]) {
        update(&mut panel, &mut host, 5 + n * SCAN_NS);
        assert_eq!(report(&mut panel, &mut host).0, [down, 0], "report {n}");
    }
    assert_eq!(host.irqs.len(), 8);
    assert_eq!(panel.next_deadline(host.now), None);
}

#[test]
fn a_status_read_without_a_new_report_repeats_the_last() {
    let mut host = RecordingHost::default();
    let mut panel = panel();
    panel.touch(0, &[input(0, 0, Phase::Down, 10, 20)]).unwrap();
    update(&mut panel, &mut host, 0);
    assert_eq!(report(&mut panel, &mut host), report(&mut panel, &mut host));
    panel.start(false);
    panel.stop();
    panel.start(true);
    assert!(
        panel.read(0).is_err(),
        "a write without a command names none"
    );
}

#[test]
fn either_command_alone_keeps_the_panel_off_and_inputs_still_fall_due() {
    let mut host = RecordingHost::default();
    let mut panel = panel();
    command(&mut panel, &[0x01, 0]).unwrap();
    command(&mut panel, &[0x02, 0]).unwrap();
    panel.touch(0, &[input(7, 0, Phase::Down, 10, 20)]).unwrap();
    assert_eq!(panel.next_deadline(0), Some(7));
    command(&mut panel, &[0x01, 1]).unwrap();
    update(&mut panel, &mut host, 7);
    assert!(host.irqs.is_empty());
    command(&mut panel, &[0x02, 1]).unwrap();
    update(&mut panel, &mut host, 7);
    assert_eq!(host.irqs, [(LINE, true)]);
}

#[test]
fn a_full_queue_an_early_script_and_an_empty_panel_refuse() {
    let mut panel = panel();
    let hold = |tick| {
        [
            input(tick, 0, Phase::Down, 0, 0),
            input(tick, 0, Phase::Up, 0, 0),
        ]
    };
    panel.touch(0, &hold(10)).unwrap();
    assert!(
        panel.admit_touch(0, &hold(9)).is_err(),
        "starts before the queued script ends"
    );
    let long: Vec<_> = (0..QUEUE_LIMIT as u64 / 2)
        .flat_map(|n| hold(10 + n))
        .collect();
    assert!(panel.admit_touch(0, &long).is_err(), "script is full");
    for (width, height) in [(0, 600), (900, 0)] {
        assert!(
            RegisterTouchPanel::new(Options {
                interrupt: LINE,
                width,
                height
            })
            .is_err()
        );
    }
}

#[test]
fn a_checkpoint_outside_the_part_s_states_refuses() {
    let ready = serde_json::to_value(Some(Report::default())).unwrap();
    for changes in [
        vec![("/contacts/0/x", serde_json::json!(900))],
        vec![("/reported/1/y", serde_json::json!(600))],
        vec![("/taken/down", serde_json::json!(3))],
        vec![("/on/0", serde_json::json!(false)), ("/ready", ready)],
        vec![("/transfer", serde_json::json!({ "Read": [[0, 0], 3] }))],
        vec![("/transfer", serde_json::json!({ "Write": 1 }))],
        vec![("/ready_at", serde_json::json!(u64::MAX - SCAN_NS + 1))],
        // A report the panel cannot make: a count without its contact, a
        // contact outside the panel, a contact ID that is not its own.
        vec![("/taken/down", serde_json::json!(1))],
        vec![
            ("/taken/down", serde_json::json!(1)),
            ("/taken/records/0", serde_json::json!(record(0x81, 900, 0))),
        ],
        vec![("/taken/records/0", serde_json::json!(record(0x02, 1, 1)))],
        // A read that answers something else than its command does.
        vec![
            ("/command", serde_json::json!(CONTACT)),
            (
                "/transfer",
                serde_json::json!({ "Read": [[1, 0, 0, 0, 0, 0, 0], 0] }),
            ),
        ],
    ] {
        let mut damaged = panel().save();
        for (path, value) in &changes {
            *damaged.pointer_mut(path).unwrap() = value.clone();
        }
        assert!(panel().restore(&damaged).is_err(), "{changes:?}");
    }
}
