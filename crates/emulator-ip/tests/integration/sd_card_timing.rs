//! A slow, stalling or silent SD card on a polled SDMA host: the card timing
//! model across checkpoints, and transfers whose completion never comes.
use fujimod_emulator_devices::Device;
use fujimod_emulator_devices::parts::card_contacts::Contacts;
use fujimod_emulator_devices::parts::sd_card::faults::DataFault;
use fujimod_emulator_devices::parts::sd_card::{Card, Options as CardOptions};
use fujimod_emulator_devices::test_host::ram::Ram;
use fujimod_emulator_ip::sdhci::host::SdHost;
use serde_json::{Value, json};

const BASE: u64 = 0x12000000;
const TRANSFER_TICKS: u64 = 5;
const WRITE: u32 = 0x193a0027;
const READ: u32 = 0x123a0037;
const COMMAND_COMPLETE: u64 = 1;
const TRANSFER_COMPLETE: u64 = 2;
const ERROR: u64 = 0x8000;

fn host(extra: Value) -> SdHost {
    let mut options = json!({
        "base": BASE,
        "protocol": "sdhc",
        "transfer_ticks": TRANSFER_TICKS,
        "clock_ticks": 2,
        "rca": 7,
        "ram_bytes": 0x10000,
    });
    options
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let card = Card::new(CardOptions {
        sectors: 0x400000,
        max_dirty_sectors: 64,
    })
    .unwrap();
    SdHost::new_polled(
        serde_json::from_value(options).unwrap(),
        card,
        Contacts::new(true, false),
    )
    .unwrap()
}

/// Every duration a range, so a restarted random stream shows; every write is
/// followed by garbage collection.
fn timing() -> Value {
    json!({
        "seed": 11,
        "ticks_per_us": 1,
        "command_us": [10, 90],
        "read_access_us": [100, 900],
        "read_block_us": [30, 60],
        "write_block_us": [50, 80],
        "write_busy_us": [300, 2000],
        "write_stall_permille": 300,
        "write_stall_us": [20_000, 50_000],
        "gc_permille": 1000,
        "gc_us": [5_000, 9_000],
    })
}

fn write(host: &mut SdHost, ram: &mut Ram, offset: u64, size: u8, value: u64) {
    let mut cx = ram.cx();
    host.write(&mut cx, BASE + offset, size, value);
    assert_eq!(cx.refusal(), None);
}

fn read(host: &mut SdHost, ram: &mut Ram, offset: u64, size: u8) -> u64 {
    let mut cx = ram.cx();
    let value = host.read(&mut cx, BASE + offset, size);
    assert_eq!(cx.refusal(), None);
    value
}

fn due(host: &mut SdHost, ram: &mut Ram) {
    ram.now = host.next_deadline(ram.now).unwrap();
    let mut cx = ram.cx();
    host.advance(&mut cx);
    assert_eq!(cx.refusal(), None);
}

fn command(host: &mut SdHost, ram: &mut Ram, word: u32, argument: u32, blocks: u32) {
    write(host, ram, 0x30, 4, 0xffffffff);
    write(host, ram, 0, 4, 0x1000);
    write(host, ram, 4, 4, u64::from(blocks << 16 | 0x7200));
    write(host, ram, 8, 4, u64::from(argument));
    write(host, ram, 12, 4, u64::from(word));
}

/// Initialize the card to its transfer state with a 4-bit bus.
fn ready(host: &mut SdHost) -> Ram {
    let mut ram = Ram::new(0x10000);
    write(host, &mut ram, 0x2c, 2, 0x105);
    ram.now += 2;
    write(host, &mut ram, 0x28, 4, 0xf02);
    write(host, &mut ram, 0x34, 4, 0xffffffff);
    for (word, argument) in [
        (0, 0),
        (0x081a0000, 0x1aa),
        (0x371a0000, 0),
        (0x29020000, 0x40100000),
        (0x02090000, 0),
        (0x031a0000, 0),
        (0x071b0000, 7 << 16),
    ] {
        command(host, &mut ram, word, argument, 0);
        due(host, &mut ram);
        assert_eq!(read(host, &mut ram, 0x30, 2) & 0x8001, 1);
    }
    ram
}

/// Ticks one transfer of `blocks` takes from its command to its completion.
fn transfer(host: &mut SdHost, ram: &mut Ram, word: u32, sector: u32, blocks: u32) -> u64 {
    let start = ram.now;
    command(host, ram, word, sector, blocks);
    due(host, ram);
    assert_eq!(read(host, ram, 0x30, 2) & 0x8003, 3);
    ram.now - start
}

/// What a driver does after its own timeout: reset the command and data
/// lines, then stop the card's transfer with CMD12.
fn recover(host: &mut SdHost, ram: &mut Ram) {
    write(host, ram, 0x2f, 1, 6);
    assert_eq!(read(host, ram, 0x24, 4) & 3, 0);
    command(host, ram, 0x0cdb0000, 0, 0);
    due(host, ram);
    assert_eq!(read(host, ram, 0x30, 2) & 0x8001, 1);
}

fn fault(value: Value) -> DataFault {
    serde_json::from_value(value).unwrap()
}

/// The transfer got its command response and then nothing more: no transfer
/// complete, no error and no deadline at which either would come.
fn assert_silent(host: &mut SdHost, ram: &mut Ram) {
    assert_eq!(
        read(host, ram, 0x30, 2) & (COMMAND_COMPLETE | TRANSFER_COMPLETE | ERROR),
        COMMAND_COMPLETE
    );
    assert_eq!(read(host, ram, 0x32, 2), 0);
    write(host, ram, 0x30, 4, COMMAND_COMPLETE);
    assert_eq!(host.next_deadline(ram.now), None);
    ram.now += 60_000_000_000;
    assert_eq!(read(host, ram, 0x30, 2), 0);
    // The command line is free and the data line is not.
    assert_eq!(read(host, ram, 0x24, 4) & 3, 2);
    assert!(host.busy());
}

#[test]
fn a_restored_card_continues_its_timing_sequence_and_garbage_collection() {
    let mut live = host(json!({ "latency": timing() }));
    let mut ram = ready(&mut live);
    for sector in 0..5 {
        transfer(&mut live, &mut ram, WRITE, sector * 4, 4);
    }
    let saved = live.checkpoint().unwrap();
    let mut restored = host(json!({ "latency": timing() }));
    restored.restore_checkpoint(&saved).unwrap();
    assert_eq!(restored.fingerprint().unwrap(), live.fingerprint().unwrap());
    let mut other = Ram::new(0x10000);
    other.now = ram.now;
    let sequence = |host: &mut SdHost, ram: &mut Ram| -> Vec<u64> {
        (0..6)
            .map(|index| {
                let word = if index % 3 == 2 { READ } else { WRITE };
                transfer(host, ram, word, index * 4, 4)
            })
            .collect()
    };
    let uninterrupted = sequence(&mut live, &mut ram);
    // The first write waits out the garbage collection the last one started.
    assert!(uninterrupted[0] >= 5_000, "{uninterrupted:?}");
    assert_eq!(sequence(&mut restored, &mut other), uninterrupted);
    assert_eq!(live.save()["latency"], restored.save()["latency"]);
}

#[test]
fn a_checkpoint_refuses_a_card_with_another_timing() {
    let timed = host(json!({ "latency": timing() })).checkpoint().unwrap();
    let plain = host(json!({})).checkpoint().unwrap();
    let mut slower = timing();
    slower["write_block_us"] = json!([500, 800]);
    for (saved, receiver) in [
        (&timed, json!({})),
        (&timed, json!({ "latency": slower })),
        (&plain, json!({ "latency": timing() })),
    ] {
        let error = host(receiver).restore_checkpoint(saved).unwrap_err();
        assert!(error.contains("card timing"), "{error}");
    }
    host(json!({})).restore_checkpoint(&plain).unwrap();
}

#[test]
fn a_read_waits_for_garbage_collection_too() {
    let mut cfg = timing();
    cfg["gc_us"] = json!([1_000_000, 1_000_000]);
    let mut sd = host(json!({ "latency": cfg }));
    let mut ram = ready(&mut sd);
    transfer(&mut sd, &mut ram, WRITE, 0, 1);
    assert!(transfer(&mut sd, &mut ram, READ, 0, 1) >= 1_000_000);
    // The card is idle again afterwards.
    assert!(transfer(&mut sd, &mut ram, READ, 0, 1) < 10_000);
}

#[test]
fn a_write_the_card_never_answers_stays_open_until_the_driver_resets_the_lines() {
    let mut sd = host(json!({}));
    let mut ram = ready(&mut sd);
    ram.bytes[0x1000..0x1800].fill(0x5a);
    sd.inject_data_fault(fault(json!({
        "kind": "no_answer", "direction": "write", "sector": null,
        "after_sectors": 1, "occurrences": 2,
    })))
    .unwrap();
    for attempt in 1..=2 {
        command(&mut sd, &mut ram, WRITE, 8, 4);
        due(&mut sd, &mut ram);
        assert_silent(&mut sd, &mut ram);
        // Only the block before the silence reached the card.
        assert_eq!(sd.card().sector(8).unwrap(), [0x5a; 512]);
        assert_eq!(sd.card().sector(9).unwrap(), [0; 512]);
        assert_eq!(sd.fault_history().len(), attempt);
        recover(&mut sd, &mut ram);
    }
    assert!(sd.data_faults().is_empty());
    transfer(&mut sd, &mut ram, WRITE, 8, 4);
    assert_eq!(sd.card().sector(11).unwrap(), [0x5a; 512]);
}

#[test]
fn a_lost_completion_moves_all_the_data_and_then_says_nothing() {
    let mut sd = host(json!({}));
    let mut ram = ready(&mut sd);
    ram.bytes[0x1000..0x1800].fill(0x77);
    for direction in ["write", "read"] {
        sd.inject_data_fault(fault(json!({
            "kind": "lost_completion", "direction": direction, "sector": null,
            "after_sectors": 0, "occurrences": 1, "after_transfers": 1,
        })))
        .unwrap();
    }
    // `after_transfers` lets the first write and the first read complete.
    transfer(&mut sd, &mut ram, WRITE, 0, 4);
    transfer(&mut sd, &mut ram, READ, 0, 4);
    command(&mut sd, &mut ram, WRITE, 8, 4);
    due(&mut sd, &mut ram);
    assert_silent(&mut sd, &mut ram);
    assert_eq!(sd.card().sector(11).unwrap(), [0x77; 512]);
    recover(&mut sd, &mut ram);
    ram.bytes[0x1000..0x1800].fill(0);
    command(&mut sd, &mut ram, READ, 8, 4);
    due(&mut sd, &mut ram);
    assert_silent(&mut sd, &mut ram);
    assert_eq!(ram.bytes[0x1000..0x1800], [0x77; 2048]);
    recover(&mut sd, &mut ram);
    let history = serde_json::to_value(sd.fault_history()).unwrap();
    assert_eq!(
        history,
        json!([
            {"kind": "lost_completion", "command": 25, "sector": 8, "transferred": 2048},
            {"kind": "lost_completion", "command": 18, "sector": 8, "transferred": 2048},
        ])
    );
    transfer(&mut sd, &mut ram, READ, 8, 4);
}

#[test]
fn a_silent_transfer_stays_silent_across_a_checkpoint() {
    let mut sd = host(json!({ "data_faults": [{
        "kind": "no_answer", "direction": "read", "sector": null,
        "after_sectors": 0, "occurrences": 1,
    }] }));
    let mut ram = ready(&mut sd);
    command(&mut sd, &mut ram, READ, 8, 4);
    // Saved with the fault armed, and again once the card has gone silent.
    let armed = sd.checkpoint().unwrap();
    due(&mut sd, &mut ram);
    let silent = sd.checkpoint().unwrap();
    for (saved, pending) in [(armed, true), (silent, false)] {
        let mut restored = host(json!({}));
        restored.restore_checkpoint(&saved).unwrap();
        let mut other = Ram::new(0x10000);
        other.now = ram.now;
        if pending {
            due(&mut restored, &mut other);
        }
        assert_silent(&mut restored, &mut other);
        recover(&mut restored, &mut other);
        transfer(&mut restored, &mut other, READ, 8, 4);
    }
}

#[test]
fn a_refused_block_of_a_pio_write_is_not_stored() {
    let mut sd = host(json!({}));
    let mut ram = ready(&mut sd);
    for (kind, stored) in [("no_answer", 0), ("lost_completion", 0x33)] {
        sd.inject_data_fault(fault(json!({
            "kind": kind, "direction": "write", "sector": null,
            "after_sectors": 0, "occurrences": 1,
        })))
        .unwrap();
        command(&mut sd, &mut ram, 0x193a0026, 6, 1);
        due(&mut sd, &mut ram);
        due(&mut sd, &mut ram);
        write(&mut sd, &mut ram, 0x30, 4, 0x11);
        for _ in 0..128 {
            write(&mut sd, &mut ram, 0x20, 4, 0x3333_3333);
        }
        due(&mut sd, &mut ram);
        assert_eq!(read(&mut sd, &mut ram, 0x30, 4), 0, "{kind}");
        assert_eq!(sd.next_deadline(ram.now), None);
        assert!(sd.busy());
        assert_eq!(sd.card().sector(6).unwrap(), [stored; 512], "{kind}");
        recover(&mut sd, &mut ram);
    }
}

/// The stock X-Processor 5 driver gives up after 30 s without touching the
/// resets first: it sets up its next command while the data line is still
/// busy. CMD12 is the command that stops a transfer.
#[test]
fn a_driver_can_query_and_stop_a_silent_transfer_without_a_reset() {
    for (word, direction, state) in [(WRITE, "write", 6), (READ, "read", 5)] {
        let mut sd = host(json!({ "latency": timing(), "data_faults": [{
            "kind": "lost_completion", "direction": direction, "after_sectors": 0, "occurrences": 1,
        }] }));
        let mut ram = ready(&mut sd);
        command(&mut sd, &mut ram, word, 8, 4);
        due(&mut sd, &mut ram);
        assert_silent(&mut sd, &mut ram);
        let saved = sd.checkpoint().unwrap();
        let mut sd = host(json!({ "latency": timing() }));
        sd.restore_checkpoint(&saved).unwrap();

        // A second data transfer cannot start, but the card answers CMD13
        // with its receiving or sending state.
        let mut blocked = host(json!({ "latency": timing() }));
        blocked.restore_checkpoint(&saved).unwrap();
        write(&mut blocked, &mut ram, 8, 4, 0);
        let mut cx = ram.cx();
        blocked.write(&mut cx, BASE + 12, 4, u64::from(READ));
        assert!(format!("{:?}", cx.refusal()).contains("data line"));
        command(&mut sd, &mut ram, 0x0d1a0000, 7 << 16, 0);
        due(&mut sd, &mut ram);
        assert_eq!(read(&mut sd, &mut ram, 0x10, 4) >> 9 & 15, state);
        assert_eq!(read(&mut sd, &mut ram, 0x24, 4) & 3, 2);

        write(&mut sd, &mut ram, 0x30, 4, 0xffffffff);
        write(&mut sd, &mut ram, 8, 2, 0);
        write(&mut sd, &mut ram, 10, 2, 0);
        write(&mut sd, &mut ram, 12, 2, 0);
        write(&mut sd, &mut ram, 14, 2, 0x0cdb);
        due(&mut sd, &mut ram);
        assert_eq!(read(&mut sd, &mut ram, 0x30, 2) & 0x8001, 1);
        assert_eq!(read(&mut sd, &mut ram, 0x24, 4) & 3, 0);
        assert!(!sd.busy());
        // It then requires all four data lines released (Present State bits
        // 20..23), which a running transfer holds.
        assert_eq!(read(&mut sd, &mut ram, 0x26, 2), 0x1f3);
        command(&mut sd, &mut ram, word, 8, 4);
        assert_eq!(read(&mut sd, &mut ram, 0x26, 2), 0x3);
        due(&mut sd, &mut ram);
        transfer(&mut sd, &mut ram, word, 8, 4);
    }
}
