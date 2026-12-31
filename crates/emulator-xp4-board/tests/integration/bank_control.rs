use crate::support;
use fujimod_emulator_cpu::{ExecutionPolicy, arm};
use serde_json::{Value, json};

const ENTRY: u64 = 0x1000;
const BANK: u64 = 0x1000_1000;

fn definition() -> Value {
    json!({"ram_size": 65536, "cores": 1, "discovery": false,
        "cbar": 0x2000_0000u32, "instructions_per_tick": [1, 1],
        "initial_registers": [[["Pc", ENTRY]]]})
}
fn configured() -> Value {
    let mut value = definition();
    value["bank_command_registers"] = json!([BANK, BANK + 16]);
    value
}
fn program(board: &support::Board, instruction: u32, address: u64, value: u64) {
    board
        .write(ENTRY as usize, &instruction.to_le_bytes())
        .unwrap();
    board.write_register(0, arm::PC, ENTRY).unwrap();
    board.write_register(0, arm::CORE[0], address).unwrap();
    board.write_register(0, arm::CORE[1], value).unwrap();
}

#[test]
fn wiring_is_optional_and_rejects_invalid_or_overlapping_words() {
    let board = support::board(definition()).unwrap();
    program(&board, 0xe580_1000, BANK, 1); // STR r1,[r0]
    assert!(board.run(0, 1).is_err());
    for words in [
        json!([BANK, BANK]),
        json!([BANK + 1]),
        json!([0x1_0000_0000u64]),
    ] {
        let mut input = definition();
        input["bank_command_registers"] = words;
        assert!(support::board(input).is_err());
    }
    let mut input = configured();
    input["register_banks"] = json!([[BANK, BANK + 4]]);
    assert!(support::board(input).is_err());
    let mut input = configured();
    input["memory_regions"] = json!([{ "base": BANK, "size": 4096, "permissions": 3 }]);
    assert!(support::board(input).is_err());
}

#[test]
fn guest_commands_and_checkpoint_preserve_independent_history() {
    let board = support::board(configured()).unwrap();
    program(&board, 0xe580_1000, BANK, 1);
    board.run(0, 1).unwrap();
    let saved = board.checkpoint().unwrap();
    let restored = support::board(configured()).unwrap();
    restored.restore(&saved).unwrap();
    program(&restored, 0xe580_1000, BANK, 0);
    restored.run(0, 1).unwrap();
    assert_eq!(
        restored
            .device_records()
            .iter()
            .filter(|v| v["name"] == "XP4 bank control write")
            .count(),
        2
    );
    // A fresh board has no corresponding command history.
    let fresh = support::board(configured()).unwrap();
    program(&fresh, 0xe580_1000, BANK, 0);
    assert!(fresh.run(0, 1).is_err());
    let other = support::board(configured()).unwrap();
    other.restore(&saved).unwrap();
    program(&other, 0xe580_1000, BANK + 16, 0);
    assert!(other.run(0, 1).is_err());
    let read = support::board(configured()).unwrap();
    program(&read, 0xe590_2000, BANK, 0); // LDR r2,[r0]
    assert!(read.run(0, 1).is_err());
}

#[test]
fn keep_device_records_requires_a_boolean() {
    for bad in [
        Value::Null,
        json!(0),
        json!(1),
        json!("false"),
        json!([]),
        json!({}),
    ] {
        let mut options = configured();
        options["keep_device_records"] = bad;
        let error = serde_json::from_value::<fujimod_emulator_xp4_board::Definition>(options)
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("keep_device_records") && error.contains("boolean"),
            "{error}"
        );
    }
}

fn write_command(keep: Option<bool>) -> support::Board {
    let mut options = configured();
    if let Some(keep) = keep {
        options["keep_device_records"] = keep.into();
    }
    let board = support::board(options).unwrap();
    program(&board, 0xe580_1000, BANK, 1);
    board.run(0, 1).unwrap();
    board
}

#[test]
fn keeping_records_by_default_and_explicitly_publishes_the_same_command() {
    let default = write_command(None);
    let explicit = write_command(Some(true));
    let records = default.device_records();
    assert_eq!(records, explicit.device_records());
    let command = records
        .iter()
        .find(|row| row["name"] == "XP4 bank control write")
        .unwrap();
    assert_eq!(command["address"], BANK);
    assert_eq!(command["value"], 1);
    let state = default.0.borrow().board.complete_state().unwrap();
    assert!(state.to_json()["records"].is_array());
    assert_eq!(state, explicit.0.borrow().board.complete_state().unwrap());
}

#[test]
fn discarding_records_changes_only_the_history_of_a_guest_write() {
    let kept = write_command(None);
    let discarded = write_command(Some(false));
    assert_eq!(kept.instructions(), 1);
    assert_eq!(discarded.instructions(), kept.instructions());
    assert_eq!(
        discarded.read_register(0, arm::PC).unwrap(),
        kept.read_register(0, arm::PC).unwrap()
    );

    let session = discarded.0.borrow();
    let error = session.board.device_records().unwrap_err();
    assert!(
        error.contains("keep_device_records = false")
            && error.contains("device records are not kept"),
        "{error}"
    );
    assert_eq!(session.board.state()["keep_device_records"], false);
    let mut state = session.board.complete_state().unwrap();
    let json = state.to_json();
    assert_eq!(json["records"], "not_kept");
    assert!(!json["bus"]["devices"].as_array().unwrap().is_empty());
    let error = state.to_checkpoint().unwrap_err();
    assert!(error.contains("device records were not kept"), "{error}");
    let other = kept.0.borrow().board.complete_state().unwrap();
    assert_ne!(state, other);
    assert_ne!(state, state.clone());
    for message in [state.diff(&state), state.diff(&other), other.diff(&state)] {
        assert!(message.unwrap().contains("device records were not kept"));
    }
    // Compare all modeled state, including device checkpoints and scheduler.
    state.records = other.records.clone();
    assert_eq!(state, other);
}

#[test]
fn missing_records_do_not_hide_board_or_session_differences() {
    use fujimod_emulator_devices::signals::Level;
    use fujimod_emulator_exr2_resources::Wire;

    let board = write_command(Some(false));
    let mut session = board.0.borrow_mut();
    let state = session.complete_state().unwrap();
    assert!(
        state
            .to_bytes()
            .unwrap_err()
            .contains("device records were not kept")
    );
    assert!(
        state
            .diff(&state)
            .unwrap()
            .contains("device records were not kept")
    );
    let mut other = state.clone();
    other.board.console.push("message".into());
    assert_eq!(
        state.board.diff(&other.board).as_deref(),
        Some("console differs")
    );
    assert_eq!(state.diff(&other).as_deref(), Some("board/console differs"));
    other.board.console.clear();
    other.board.pc_entries = json!({"changed": true});
    assert!(state.diff(&other).unwrap().starts_with("board/pc_entries"));

    session
        .resources
        .wires
        .insert("input".into(), Wire::LogicLevel(Level::new(true)));
    let changed = session.complete_state().unwrap();
    assert!(state.diff(&changed).unwrap().starts_with("wires.input"));
}

#[test]
fn four_cores_reach_the_same_state_with_or_without_record_history() {
    let run = |keep: bool| {
        let mut options = configured();
        options["cores"] = 4.into();
        options["parallel_windows"] = 8.into();
        options["keep_device_records"] = keep.into();
        let board = support::board(options).unwrap();
        // Core 0 publishes a bank command, then all four cores increment r2.
        program(&board, 0xe580_1000, BANK, 1);
        for core in 1..4 {
            board.write_register(core, arm::PC, ENTRY + 4).unwrap();
        }
        let increment = [0xe282_2001u32, 0xeaff_fffd]; // ADD r2,r2,#1; B to ADD
        board
            .write(
                ENTRY as usize + 4,
                &increment.map(u32::to_le_bytes).concat(),
            )
            .unwrap();
        let mut session = board.0.borrow_mut();
        let board = &mut session.board;
        board
            .set_execution_policy(ExecutionPolicy::Interactive)
            .unwrap();
        board.run_until(32, 8).unwrap();
        if fujimod_emulator::board::factory::dynarmic_available() {
            assert!(board.interactive_window_count() > 0);
        }
        if keep {
            let records = board.device_records().unwrap();
            assert_eq!(records[0]["name"], "XP4 bank control write");
        }
        // Give each A7 an Exact turn to return exclusive monitors to the board before capture.
        board.set_execution_policy(ExecutionPolicy::Exact).unwrap();
        board.run_for_instructions(4 * 8, 8).unwrap();
        (
            board.instruction_counts(),
            board.now(),
            board.complete_state().unwrap(),
        )
    };
    let (counts, now, kept) = run(true);
    let (other_counts, other_now, mut discarded) = run(false);
    assert!(counts.iter().all(|&count| count > 1));
    assert_eq!(counts, other_counts);
    assert_eq!(now, other_now);
    assert_eq!(discarded.to_json()["records"], "not_kept");
    discarded.records = kept.records.clone();
    assert_eq!(discarded, kept);
}

#[test]
fn keyframes_preserve_record_retention_and_refuse_mismatched_boards() {
    let source = write_command(Some(false));
    let point = source.0.borrow().board.checkpoint(None).unwrap();
    program(&source, 0xe580_1000, BANK, 0);
    source.run(0, 1).unwrap();
    source
        .0
        .borrow_mut()
        .board
        .restore_keyframe(&point)
        .unwrap();
    assert_eq!(source.instructions(), 1);
    assert!(source.0.borrow().board.device_records().is_err());

    let saved = source.checkpoint().unwrap();
    let mut options = configured();
    options["keep_device_records"] = false.into();
    let restored = support::board(options).unwrap();
    restored.restore(&saved).unwrap();
    // The bank is still armed. A second publication must also be discarded.
    program(&restored, 0xe580_1000, BANK, 0);
    restored.run(0, 1).unwrap();
    assert_eq!(restored.instructions(), 2);
    assert!(restored.0.borrow().board.device_records().is_err());
    let state = restored.0.borrow().board.complete_state().unwrap();
    assert_eq!(state.to_json()["records"], "not_kept");

    let kept = support::board(configured()).unwrap();
    let empty = kept.checkpoint().unwrap();
    for error in [
        kept.restore(&saved).unwrap_err(),
        restored.restore(&empty).unwrap_err(),
    ] {
        assert!(error.contains("keep_device_records"), "{error}");
    }
    assert_eq!(restored.instructions(), 2);
    assert_eq!(kept.device_records(), Vec::<Value>::new());
}
