//! Host-only fetch/data-abort recorder (local diagnostic, uncommitted).
//!
//! With the recorder armed (`begin`), every block entry that reaches the
//! engine's block observer appends its address to a bounded per-core ring,
//! and the first abort reported by the engine is latched BEFORE
//! `armv7a::abort::enter` rewrites the exception-mode registers: the failed
//! fetch PC (for a prefetch abort the engine reports the fault with PC at
//! the aborted instruction), the guest CPSR/SP/LR as they were entering the
//! exception, the counted-instruction position, and the ring.
//!
//! Verified semantics (measured, not assumed): the recorder state and the
//! engine's block/exception hook context are shared by every board that
//! runs on the armed thread, so `begin` captures across boards (measured:
//! one board armed, another board's run faulted, and the fault landed in
//! the first board's report with its ring cleared). The `spans` list is
//! read from the engine's instruction-accounting ring, which runs for
//! every board regardless of observers; the `blocks` observer ring fills
//! only while the engine installs block observers, so empty `blocks`
//! means the observer was absent, not that no blocks ran. A single-core
//! fault path was verified in
//! `aprofile::tests::abort_recorder_latches_the_first_fetch_fault_*`.
//!
//! The ring label is deliberately modest: an entry means the block passed
//! execution's admission checks (stop, yield, memory flush, interrupt
//! delivery) and reached its observer callbacks; an observer may still
//! stop the run before any of its instructions retire. Block visibility
//! here is "admitted", not "retired".

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};

const RING_CAPACITY: usize = 64;
const FAULT_CAPACITY: usize = 8;

struct Fault {
    core: usize,
    fetch: bool,
    pc: u64,
    cpsr: u64,
    sp: u64,
    lr: u64,
    counted: u64,
    /// R0-R12 as they were entering the exception (the call frame that
    /// produced the abort: argument and base registers of the faulting
    /// control transfer).
    gprs: Vec<u64>,
    /// Newest-first admitted spans from the engine's instruction-accounting
    /// ring (maintained for exact counting, independent of observers).
    spans: Vec<(u64, u64)>,
    /// Observer block ring (only fills when the engine installs block
    /// observers; empty means absent, not that no blocks ran).
    blocks: Vec<u64>,
}

struct Recorder {
    blocks: BTreeMap<usize, VecDeque<u64>>,
    faults: Vec<Fault>,
}

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static RECORDER: RefCell<Recorder> = const {
        RefCell::new(Recorder {
            blocks: BTreeMap::new(),
            faults: Vec::new(),
        })
    };
}

/// Arm an empty capture on this thread.
pub fn begin() {
    ARMED.set(true);
    RECORDER.with(|r| {
        let mut r = r.borrow_mut();
        r.blocks.clear();
        r.faults.clear();
    });
}

/// Disarm. The last capture stays readable until the next `begin`.
pub fn stop() {
    ARMED.set(false);
}

pub fn armed() -> bool {
    ARMED.get()
}

pub(super) fn note_block(core: usize, address: u64) {
    if !armed() {
        return;
    }
    RECORDER.with(|r| {
        let mut r = r.borrow_mut();
        let ring = r.blocks.entry(core).or_default();
        if ring.len() == RING_CAPACITY {
            ring.pop_front();
        }
        ring.push_back(address);
    });
}

/// Latch one engine-reported abort with pre-entry register state.
pub(super) fn note_fault(
    core: usize,
    fetch: bool,
    pc: u64,
    cpsr: u64,
    sp: u64,
    lr: u64,
    counted: u64,
    gprs: Vec<u64>,
    spans: Vec<(u64, u64)>,
) {
    if !armed() {
        return;
    }
    RECORDER.with(|r| {
        let mut r = r.borrow_mut();
        if r.faults.len() == FAULT_CAPACITY {
            return;
        }
        let blocks = r
            .blocks
            .get(&core)
            .map(|ring| ring.iter().copied().collect())
            .unwrap_or_default();
        r.faults.push(Fault {
            core,
            fetch,
            pc,
            cpsr,
            sp,
            lr,
            counted,
            gprs,
            spans,
            blocks,
        });
    });
}

/// JSON capture: latched faults with their rings and the live rings.
pub fn report() -> String {
    RECORDER.with(|r| {
        let r = r.borrow();
        let mut out = String::from("{\"armed\":");
        out.push_str(if armed() { "true" } else { "false" });
        out.push_str(",\"faults\":[");
        for (index, f) in r.faults.iter().enumerate() {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"core\":{},\"kind\":\"{}\",\"failed_pc\":\"{:#x}\",\
                 \"cpsr_at_entry\":\"{:#x}\",\"sp_at_entry\":\"{:#x}\",\
                 \"lr_at_entry\":\"{:#x}\",\"r_at_entry\":{},\
                 \"counted_instructions\":{},\
                 \"spans\":{},\"blocks\":{}}}",
                f.core,
                if f.fetch { "prefetch" } else { "data" },
                f.pc,
                f.cpsr,
                f.sp,
                f.lr,
                gpr_list(&f.gprs),
                f.counted,
                span_list(&f.spans),
                block_list(&f.blocks),
            ));
        }
        out.push_str("],\"live_blocks\":{");
        for (index, (core, ring)) in r.blocks.iter().enumerate() {
            if index != 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "\"{}\":{}",
                core,
                block_list(&ring.iter().copied().collect::<Vec<_>>())
            ));
        }
        out.push_str("}}");
        out
    })
}

fn block_list(blocks: &[u64]) -> String {
    let items: Vec<String> = blocks.iter().map(|b| format!("\"{b:#x}\"")).collect();
    format!("[{}]", items.join(","))
}

fn gpr_list(gprs: &[u64]) -> String {
    let items: Vec<String> = gprs.iter().map(|r| format!("\"{r:#x}\"")).collect();
    format!("[{}]", items.join(","))
}

fn span_list(spans: &[(u64, u64)]) -> String {
    let items: Vec<String> = spans
        .iter()
        .map(|(a, i)| format!("{{\"address\":\"{a:#x}\",\"instructions\":{i}}}"))
        .collect();
    format!("[{}]", items.join(","))
}
