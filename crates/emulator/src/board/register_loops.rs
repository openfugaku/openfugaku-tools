//! Cortex-A7 processors of an ordered board that all stand in proven counted
//! register loops.
//!
//! A counted loop of register arithmetic (`loop_proof::RegisterLoop`: data
//! processing on registers and operations the processor model declares to have
//! no effect, closed by a counter's decrement and a backward branch) reads no
//! memory and no device, stores nothing, and ends only when its counter runs
//! out. When every runnable processor of an exact board stands in such a
//! loop, their turns execute nothing any other part of the board can observe:
//! each turn runs its whole budget and returns.
//!
//! The board then holds them all:
//!
//! - a turn accounts the entries the processor would execute, without
//!   running it;
//! - nothing runs while they are held, so no processor stores anywhere;
//! - they all run again, each from the exact state the loop reaches at its
//!   entry count, before a turn that would pass the end of its processor's
//!   loop, when an interrupt a processor does not mask is asserted, when a
//!   processor would no longer fetch the instructions of its proof, when
//!   the set of runnable processors changes, and when the run ends.
//!
//! The proof reads only the loop's instruction bytes and the processor's
//! registers. The bytes are those the processor fetches: read through its
//! own translation and its own view of memory, with the permission a fetch
//! needs. Before each turn is accounted they are fetched again and must be
//! the proof's. Whatever a device did meanwhile to the bytes, to a
//! translation table or to the memory a processor is shown, a turn is
//! accounted only for the loop its processor would execute. No firmware
//! address, function identity or software structure takes part.
use super::*;
use fujimod_emulator_cpu::{
    Access, Model, arm, armv7a,
    loop_proof::{self, Isa, RegisterLoop},
};
use std::collections::BTreeMap;

/// Instruction words read from a processor's PC on to find its loop's branch.
const AHEAD: usize = 24;

/// A processor whose last two turns began this close together may be in a
/// small loop: only then is a proof worth its cost.
const NEAR: u64 = 256;

/// Single instructions a proof may take to reach its loop's branch.
const STEPS: u64 = 4096;

/// Fewest entries every processor must have left in its loop for a hold.
const WORTH: u64 = 1024;

/// Most turns to wait after a refused hold before the next proof.
const BACKOFF: u32 = 256;

/// Most bytes of a loop.
const SPAN: usize = 64;

/// A held processor.
struct Held {
    proof: RegisterLoop,
    /// The loop's first instruction.
    start: u64,
    /// The processor's registers, instruction index in the loop and entry
    /// count when it was held.
    registers: loop_proof::State,
    index: usize,
    entered: u64,
    /// Entries from there until it stands at the loop's branch, not taken.
    left: u64,
    /// The loop's instruction bytes as the processor fetched them.
    code: [u8; SPAN],
    size: usize,
}

impl Held {
    /// Whether the processor still fetches the proof's instructions.
    fn fetches(&self, cpu: &dyn Cpu) -> bool {
        let mut code = [0; SPAN];
        cpu.read_virtual(self.start, Access::Fetch, &mut code[..self.size])
            .is_ok()
            && code == self.code
    }
}

/// Held register loops. Every run ends with no processor held, so none of
/// this is board state.
pub(super) struct RegisterLoops {
    held: Vec<Option<Held>>,
    holding: bool,
    enabled: bool,
    /// Whether the board accelerates loops at all.
    accelerate: bool,
    /// Where each processor's last two turns began.
    starts: Vec<[u64; 2]>,
    /// Number of pairs outside NEAR, including sleeping processors.
    distant: usize,
    /// Turns to let pass before the next proof, and the wait after the next
    /// refusal.
    wait: u32,
    backoff: u32,
    counters: Vec<BTreeMap<&'static str, u64>>,
}

impl RegisterLoops {
    pub(super) fn new(cores: usize) -> Self {
        Self {
            held: (0..cores).map(|_| None).collect(),
            holding: false,
            enabled: true,
            accelerate: true,
            starts: vec![[0, u64::MAX]; cores],
            distant: cores,
            wait: 0,
            backoff: 0,
            counters: vec![BTreeMap::new(); cores],
        }
    }
    pub(super) fn holding(&self) -> bool {
        self.holding
    }
    /// Follow the board's loop mode: only an accelerating board holds.
    pub(super) fn set_mode(&mut self, mode: fujimod_emulator_cpu::loops::LoopMode) {
        self.accelerate = mode == fujimod_emulator_cpu::loops::LoopMode::Accelerate;
    }
    pub(super) fn counters(&self, core: usize) -> &BTreeMap<&'static str, u64> {
        &self.counters[core]
    }
    fn count(&mut self, core: usize, name: &'static str, n: u64) {
        *self.counters[core].entry(name).or_default() += n;
    }
    fn refused(&mut self) {
        self.backoff = (self.backoff * 2).clamp(1, BACKOFF);
        self.wait = self.backoff;
    }
}

/// Whether a processor with this CPSR takes an interrupt its pins assert.
fn takes_interrupt((irq, fiq): (bool, bool), cpsr: u32) -> bool {
    irq && cpsr & 0x80 == 0 || fiq && cpsr & 0x40 == 0
}

/// Prove the counted register loop `cpu` stands in, from its registers and
/// the loop's instruction bytes alone.
fn prove(cpu: &dyn Cpu, memory: &memory::Memory, entered: u64) -> Option<Held> {
    let mut names = [Register::Pc; 17];
    names[..15].copy_from_slice(&arm::CORE[..15]);
    names[16] = Register::Pstate;
    let mut values = [0; 17];
    cpu.read_scalars(&names, &mut values).ok()?;
    let (pc, cpsr) = (values[15], values[16] as u32);
    // A32 state without an IT block, big-endian data or Jazelle, as the
    // proof's instruction decode assumes.
    if cpsr & 0x0700_fe20 != 0 || pc & 3 != 0 {
        return None;
    }
    let registers = loop_proof::State {
        registers: std::array::from_fn(|n| values[n] as u32),
        cpsr,
    };
    // The loop lies within the page of the PC. Its words are those the
    // processor fetches there.
    let page = pc & !0xfff;
    let words = AHEAD.min(((page + 0x1000 - pc) / 4) as usize);
    let mut ahead = [0; 4 * AHEAD];
    cpu.read_virtual(pc, Access::Fetch, &mut ahead[..4 * words])
        .ok()?;
    let (ahead, _) = ahead[..4 * words].as_chunks::<4>();
    // Set/way cache maintenance has no effect on a privileged processor of a
    // board that models no data cache.
    let privileged = cpsr & 31 != 0x10 && !memory.models_data_cache();
    // The outermost loop that proves holds the processor longest.
    for (at, word) in ahead.iter().enumerate().rev() {
        let word = u32::from_le_bytes(*word);
        let branch = pc + 4 * at as u64;
        if word >> 28 != 10 {
            continue;
        }
        let Some(start) = loop_proof::loop_start(Isa::A32, branch, word) else {
            continue;
        };
        if start > pc || start < page {
            continue;
        }
        let size = (branch + 4 - start) as usize;
        let mut code = [0; SPAN];
        if size > code.len()
            || cpu
                .read_virtual(start, Access::Fetch, &mut code[..size])
                .is_err()
        {
            continue;
        }
        let Some(proof) = RegisterLoop::decode(start, &code[..size], |word| {
            privileged && armv7a::data_cache_set_way(word)
        }) else {
            continue;
        };
        let index = ((pc - start) / 4) as usize;
        let Some(left) = proof.entries_left(registers, index, STEPS) else {
            continue;
        };
        if !cpu.admits_loop_hold(start, branch + 3) {
            return None;
        }
        return Some(Held {
            proof,
            start,
            registers,
            index,
            entered,
            left,
            code,
            size,
        });
    }
    None
}

impl State {
    /// Run every held processor again, each from the state its loop reaches
    /// at its entry count.
    pub(super) fn register_loop_release(&mut self, cpus: &[Rc<dyn Cpu>]) -> Result<(), String> {
        if !self.register_loops.holding {
            return Ok(());
        }
        self.register_loops.holding = false;
        for core in 0..self.register_loops.held.len() {
            let Some(held) = self.register_loops.held[core].take() else {
                continue;
            };
            let entries = self.instructions[core]
                .checked_sub(held.entered)
                .ok_or("held processor entry count moved backward")?;
            let (after, index) = held
                .proof
                .after(held.registers, held.index, entries)
                .ok_or("held processor ran past its proven loop")?;
            let cpu = &*cpus[core];
            for (n, (&value, &before)) in after
                .registers
                .iter()
                .zip(&held.registers.registers)
                .enumerate()
            {
                if value != before {
                    set(cpu, arm::CORE[n], value.into())?;
                }
            }
            if after.cpsr != held.registers.cpsr {
                set(cpu, Register::Pstate, after.cpsr.into())?;
            }
            if index != held.index {
                set(cpu, Register::Pc, held.start + 4 * index as u64)?;
            }
            self.register_loops.count(core, "loop_register_releases", 1);
            if entries != 0 {
                // The processor's entries, as those a run fast-forwards are:
                // the per-processor totals of a performance report do not
                // depend on holds.
                let mut run =
                    fujimod_perf::engine_run(u8::try_from(core).unwrap_or(u8::MAX), false);
                run.set_instructions(entries);
                run.finish(fujimod_perf::EngineEndReason::QuantumOrInstructionBudget);
            }
        }
        Ok(())
    }
    /// Serve a held processor's turn of `budget` entries: account them
    /// instead of running it. Any reason for one processor to run releases
    /// them all, and the turn runs.
    pub(super) fn register_loop_turn(
        &mut self,
        cpus: &[Rc<dyn Cpu>],
        core: usize,
        budget: u64,
    ) -> Result<bool, String> {
        if !self.register_loops.holding {
            return Ok(false);
        }
        let loops = &self.register_loops;
        // Exactly the runnable processors are held, and none takes an
        // interrupt.
        let stands = (0..loops.held.len()).all(|c| {
            let runnable = self.released[c] && !self.waiting[c];
            match &loops.held[c] {
                Some(held) => runnable && !takes_interrupt(self.pins[c], held.registers.cpsr),
                None => !runnable,
            }
        });
        // The turn stays within the proven loop, the processor would fetch
        // that loop now, and its engine still has no reason to run it.
        let within = loops.held[core].as_ref().is_some_and(|held| {
            self.instructions[core] - held.entered + budget <= held.left
                && held.fetches(&*cpus[core])
                && cpus[core].admits_loop_hold(held.start, held.start + held.size as u64 - 1)
        });
        if !stands || !within || self.error.is_some() {
            self.register_loop_release(cpus)?;
            return Ok(false);
        }
        self.account(core, budget)?;
        self.instructions[core] = self.instructions[core]
            .checked_add(budget)
            .ok_or("instruction counter overflow")?;
        // What the processor's run of this turn leaves in the board's saved
        // state: its progress, and that it ran last.
        self.accounted[core] = budget;
        self.code_run = RunCode::Running(core);
        self.register_loops
            .count(core, "loop_register_held_instructions", budget);
        Ok(true)
    }
}

impl Board {
    /// Hold proven register loops (the default), or always run them, which is
    /// how tests compare held loops with execution without them.
    pub fn set_register_loop_holds(&self, enabled: bool) {
        self.state.borrow_mut().register_loops.enabled = enabled;
    }
    /// After a processor's turn that began at `start`: hold every runnable
    /// processor if each stands in a proven register loop.
    #[inline]
    pub(super) fn register_loop_hold(
        &self,
        s: &mut State,
        core: usize,
        start: u64,
        ran_budget: bool,
        plain_a7: bool,
    ) -> Result<(), String> {
        // This is the only change to starts, including on refused turns.
        // Maintain the old proximity filter, never a prediction of a proof.
        let loops = &mut s.register_loops;
        let [before, last] = loops.starts[core];
        loops.starts[core] = [last, start];
        let far = last.abs_diff(start) > NEAR;
        loops.distant -= usize::from(before.abs_diff(last) > NEAR);
        loops.distant += usize::from(far);
        if plain_a7 && far && s.released[core] && !s.waiting[core] {
            return Ok(());
        }
        if !s.register_loops.enabled
            || !s.register_loops.accelerate
            || s.register_loops.holding
            || !ran_budget
            || s.execution_policy != ExecutionPolicy::Exact
            || s.parallel.is_some()
            || s.error.is_some()
            || !s.runnable_peer(core)
            || !s.loop_window()
            || s.memory.watching_writes()
            || self.read_watch.is_some()
            || self.isolated_core.get().is_some()
            || self.isolated_caller.get()
        {
            return Ok(());
        }
        let runnable = |s: &State, c: usize| s.released[c] && !s.waiting[c];
        let cores = self.cpus.len();
        // When every core qualifies so does every runnable subset. If
        // one fails it may be asleep, so use the original runnable test
        // before consuming backoff. Wakes require no cache maintenance.
        let all_near = plain_a7 && s.register_loops.distant == 0;
        let may_loop = || {
            (0..cores).filter(|&c| runnable(s, c)).all(|c| {
                let [before, last] = s.register_loops.starts[c];
                before.abs_diff(last) <= NEAR
                    && self.cpus[c].model() == Model::CortexA7
                    && s.entry_points[c].is_empty()
            })
        };
        debug_assert!(!all_near || may_loop());
        if !all_near && !may_loop() {
            return Ok(());
        }
        if s.register_loops.wait != 0 {
            s.register_loops.wait -= 1;
            return Ok(());
        }
        self.prove_register_loops(s)
    }

    #[inline(never)]
    fn prove_register_loops(&self, s: &mut State) -> Result<(), String> {
        let cores = self.cpus.len();
        let mut held = Vec::with_capacity(cores);
        for c in 0..cores {
            if !s.released[c] || s.waiting[c] {
                continue;
            }
            s.register_loops.count(c, "loop_register_proofs", 1);
            match prove(&*self.cpus[c], &s.memory, s.instructions[c]) {
                Some(proved)
                    if proved.left >= WORTH
                        && !takes_interrupt(s.pins[c], proved.registers.cpsr) =>
                {
                    held.push((c, proved));
                }
                _ => {
                    s.register_loops.refused();
                    return Ok(());
                }
            }
        }
        for (c, proved) in held {
            s.register_loops.held[c] = Some(proved);
            s.register_loops.count(c, "loop_register_holds", 1);
        }
        s.register_loops.holding = true;
        s.register_loops.backoff = 0;
        Ok(())
    }
}
