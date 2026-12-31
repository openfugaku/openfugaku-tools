//! The PC trace's output shape with and without a symbol file.

use super::*;
use fujimod_emulator::board::observation::{PcEntries, PcEntry};

fn entries() -> PcEntries {
    PcEntries {
        entries: vec![
            PcEntry {
                core: 0,
                pc: 0x1000,
                size: 4,
            },
            PcEntry {
                core: 0,
                pc: 0x1004,
                size: 4,
            },
            PcEntry {
                core: 1,
                pc: 0x2000,
                size: 2,
            },
        ],
        omitted: 7,
    }
}

fn output(name: &str) -> (PathBuf, PathBuf) {
    let base = std::env::temp_dir().join(format!("fujimod-trace-{}-{name}", std::process::id()));
    (
        base.with_extension("json"),
        base.with_extension("symbols.json"),
    )
}

#[test]
fn without_symbols_the_output_is_the_plain_entry_list() {
    let (path, _) = output("plain");
    let trace = TraceOutput::new(path.clone(), 10, 0, None).unwrap();
    trace.write_entries(entries()).unwrap();
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(value["omitted"], 7);
    assert_eq!(value["entries"].as_array().unwrap().len(), 3);
    assert_eq!(value["entries"][0]["pc"], 0x1000);
    assert!(value["entries"][0].get("name").is_none());
    assert!(value["entries"][2].get("name").is_none());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn with_symbols_only_exact_pcs_get_a_name() {
    let (path, symbols_path) = output("named");
    std::fs::write(
        &symbols_path,
        r#"{"symbols": {"1000": {"name": "start"}, "0X2000": {"name": "idle"}}}"#,
    )
    .unwrap();
    let trace = TraceOutput::new(path.clone(), 10, 0, Some(&symbols_path)).unwrap();
    trace.write_entries(entries()).unwrap();
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(value["omitted"], 7);
    let rows = value["entries"].as_array().unwrap();
    assert_eq!(rows[0]["name"], "start");
    assert_eq!(rows[0]["core"], 0);
    assert_eq!(rows[0]["pc"], 0x1000);
    assert_eq!(rows[0]["size"], 4);
    assert!(rows[1].get("name").is_none());
    assert_eq!(rows[2]["name"], "idle");
    std::fs::remove_file(path).unwrap();
    std::fs::remove_file(symbols_path).unwrap();
}

#[test]
fn an_unreadable_symbol_file_fails_before_the_run_starts() {
    let (path, symbols_path) = output("missing");
    let _ = std::fs::remove_file(&symbols_path);
    // Construction is the check: no board, no instructions, no output file.
    assert!(TraceOutput::new(path.clone(), 10, 0, Some(&symbols_path)).is_err());
    assert!(!path.exists());
}

#[test]
fn a_malformed_symbol_file_fails_before_the_run_starts() {
    let (path, symbols_path) = output("malformed");
    std::fs::write(&symbols_path, r#"{"symbols": {"zz": {"name": "x"}}}"#).unwrap();
    assert!(TraceOutput::new(path.clone(), 10, 0, Some(&symbols_path)).is_err());
    assert!(!path.exists());
    std::fs::remove_file(symbols_path).unwrap();
}
