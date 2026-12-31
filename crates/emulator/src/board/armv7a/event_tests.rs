//! A Cortex-A7's Event Register and IRQ entries follow the guest's
//! instructions: neither the CPU engine nor how many instructions the board
//! asks for at a time decides whether a WFE suspends or a handler runs.
use super::*;
use crate::board::{
    ExecutionPolicy, InterruptMap, InterruptRegisters,
    bus::{Bus, Mode},
    factory,
};
use fujimod_catalog_configuration::RunEngine;
use fujimod_emulator_devices::{Cx, Device};
use fujimod_emulator_ip_arm::gicv2::Gic;
use serde_json::{Value, json};

const DISTRIBUTOR: u64 = 0x10000;
const CPU_INTERFACE: u64 = 0x18000;
pub(super) const DATA: u64 = 0x3000;
/// The shared interrupt the test device drives; it targets core 0.
const DEVICE_LINE: u32 = 32;
/// Supervisor mode with IRQs taken, and with IRQs masked.
pub(super) const IRQS_ON: u32 = 0x53;
const IRQS_MASKED: u32 = 0xd3;
pub(super) const QUANTUM: usize = 8;

const WFE: u32 = 0xe320_f002;
pub(super) const WFI: u32 = 0xe320_f003;
/// ADD r3,r3,#1: counts how far the program got.
const COUNT: u32 = 0xe283_3001;
/// STR r1,[r0,#0xf00]: writes r1 to the distributor's GICD_SGIR.
const SEND_SGI: u32 = 0xe580_1f00;
/// LDR r5,[r4,#0xc] and STR r5,[r4,#0x10]: GICC_IAR and GICC_EOIR.
const ACKNOWLEDGE: u32 = 0xe594_500c;
const END: u32 = 0xe584_5010;
/// The IRQ handler: ADD r6,r6,#1, acknowledge, end, SUBS pc,lr,#4. The
/// interrupt is still pending after the first instruction, so a run of one
/// instruction ends with the IRQ pin high and a longer one with it low.
const HANDLER: [u32; 4] = [0xe286_6001, ACKNOWLEDGE, END, 0xe25e_f004];
/// GICD_SGIR value: SGI 1 to the writing core.
const SGI_TO_SELF: u32 = 0x0200_0001;

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(super) enum Drive {
    Pulse,
    Level(bool),
    /// Write a word to RAM instead, as a DMA transfer does.
    Store(u64, u32),
    /// Switch a memory decoder to another of its choices instead.
    Select(usize, usize),
}
/// Drives its interrupt line at guest ticks, in order.
struct Line(Vec<(u64, Drive)>);
impl Device for Line {
    fn name(&self) -> &'static str {
        "line"
    }
    fn read(&mut self, _: &mut Cx<'_>, _: u64, _: u8) -> u64 {
        0
    }
    fn write(&mut self, _: &mut Cx<'_>, _: u64, _: u8, _: u64) {}
    fn next_deadline(&self, _: u64) -> Option<u64> {
        self.0.first().map(|&(at, _)| at)
    }
    fn advance(&mut self, cx: &mut Cx<'_>) {
        while self.0.first().is_some_and(|&(at, _)| at <= cx.now()) {
            match self.0.remove(0).1 {
                Drive::Pulse => cx.pulse_irq(DEVICE_LINE),
                Drive::Level(high) => cx.set_irq(DEVICE_LINE, high),
                Drive::Store(address, word) => cx.ram_write(address, &word.to_le_bytes()).unwrap(),
                Drive::Select(decoder, choice) => cx.select_memory(decoder, choice).unwrap(),
            }
        }
    }
    fn save(&self) -> Value {
        json!(self.0.len())
    }
    fn checkpoint(&self) -> Result<fujimod_emulator_devices::checkpoint::Checkpoint, String> {
        fujimod_emulator_devices::checkpoint::Checkpoint::encode("line", &self.0)
    }
    fn validate_checkpoint(
        &self,
        saved: &fujimod_emulator_devices::checkpoint::Checkpoint,
    ) -> Result<(), String> {
        saved.decode::<Vec<(u64, Drive)>>("line").map(drop)
    }
    fn restore_checkpoint(
        &mut self,
        saved: &fujimod_emulator_devices::checkpoint::Checkpoint,
    ) -> Result<(), String> {
        self.0 = saved.decode("line")?;
        Ok(())
    }
}

pub(super) struct Program<'a> {
    pub(super) cpsr: u32,
    /// The value the program writes to the distributor.
    pub(super) r1: u32,
    pub(super) words: &'a [u32],
}

fn engines() -> Vec<&'static str> {
    let mut engines = vec!["unicorn"];
    if cfg!(all(
        feature = "dynarmic",
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "macos")
    )) {
        engines.push("dynarmic");
    }
    engines
}
/// Every engine, with many instructions per engine run and with one.
pub(super) fn runs() -> Vec<(&'static str, u64)> {
    engines()
        .into_iter()
        .flat_map(|engine| [(engine, 1000), (engine, 1)])
        .collect()
}

/// Where a board's memory lies when it is not one RAM every core sees at its
/// physical addresses.
pub(super) struct Layout {
    pub(super) ram: u64,
    /// The graph's processor mappings and memory decoders.
    pub(super) mappings: Value,
    pub(super) decoders: Value,
    /// Where each core starts.
    pub(super) starts: Vec<u64>,
    /// More words to load at physical addresses.
    pub(super) images: Vec<(u64, Vec<u32>)>,
}

/// Exact Cortex-A7 cores on a GICv2 whose interrupts are all enabled. Core n
/// starts at 0x1000 * (n + 1); all share the handler at the IRQ vector.
pub(super) fn board(engine: &str, programs: &[Program], line: &[(u64, Drive)]) -> Board {
    let cores = programs.len();
    let layout = Layout {
        ram: 0x4000,
        mappings: (0..cores)
            .map(|core| json!({"core":core,"address":0,"physical":0,"size":0x4000,"permissions":7}))
            .collect(),
        decoders: json!([]),
        starts: (1..=cores as u64).map(|core| 0x1000 * core).collect(),
        images: vec![],
    };
    board_in(engine, programs, line, &layout)
}

/// The same board with its memory laid out as `layout` says. Each program is
/// still loaded at physical 0x1000 * (n + 1).
pub(super) fn board_in(
    engine: &str,
    programs: &[Program],
    line: &[(u64, Drive)],
    layout: &Layout,
) -> Board {
    let mut bus = Bus::new(Mode::Strict);
    bus.register(0x20000, 4, Box::new(Line(line.to_vec())))
        .unwrap();
    board_with_bus(engine, programs, layout, bus)
}

fn board_with_bus(engine: &str, programs: &[Program], layout: &Layout, bus: Bus) -> Board {
    let cores = programs.len();
    let processors: Vec<_> = programs
        .iter()
        .enumerate()
        .map(|(core, program)| {
            json!({
                "model":"cortex-a7", "cpu_backend":engine, "released":true,
                "mprofile":null, "rprofile":null,
                "registers":[
                    ["Pc",layout.starts[core]],["Pstate",program.cpsr],
                    [{"Arm32":{"R":0}},DISTRIBUTOR],[{"Arm32":{"R":1}},program.r1],
                    [{"Arm32":{"R":2}},DATA],[{"Arm32":{"R":4}},CPU_INTERFACE],
                    [{"Arm32":{"R":9}},5],[{"Arm32":{"R":11}},IRQS_ON]
                ]
            })
        })
        .collect();
    let graph: factory::Graph = serde_json::from_value(json!({
        "processors":processors,"ram":[{"base":0,"size":layout.ram}],
        "mappings":layout.mappings,
        "dma_mappings":[{"address":0,"physical":0,"size":layout.ram,"permissions":3}],
        "peripherals":[],"decoders":layout.decoders,"instructions_per_tick":[1,1]
    }))
    .unwrap();
    let mut interrupts = InterruptMap {
        gic: Box::new(Gic::new(cores, 64)),
        cores,
        registers: InterruptRegisters::GicV2 {
            distributor: DISTRIBUTOR,
            cpu_interface: CPU_INTERFACE,
        },
    };
    let mut write = |core, address, value| {
        interrupts
            .access(core, address, 4, Some(value))
            .unwrap()
            .unwrap();
    };
    write(0, DISTRIBUTOR, 1);
    write(0, DISTRIBUTOR + 0x104, 1);
    for core in 0..cores {
        write(core, CPU_INTERFACE, 1);
        write(core, CPU_INTERFACE + 4, 0xff);
    }
    let mut board = graph
        .build(
            factory::Options::new(RunEngine::Unicorn).with_translation_cache_size_bytes(1 << 20),
            bus,
            Some(interrupts),
        )
        .unwrap();
    board.set_execution_policy(ExecutionPolicy::Exact).unwrap();
    for core in 0..cores {
        board
            .configure_armv7a(
                core,
                Config {
                    mpidr: 0x8000_0000 | core as u32,
                    configuration_base: 0xffff_0000,
                    cycles_per_tick: 1,
                    cache_sizes: None,
                },
            )
            .unwrap();
    }
    let load = |address: u64, words: &[u32]| {
        let bytes: Vec<_> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        board.write_physical(address, &bytes).unwrap();
    };
    load(0x18, &HANDLER);
    for (core, program) in programs.iter().enumerate() {
        load(0x1000 * (core as u64 + 1), program.words);
    }
    for (address, words) in &layout.images {
        load(*address, words);
    }
    board
}

/// Run up to `total` board instructions, `step` per call, or until every core
/// waits with nothing left to wake it.
pub(super) fn run_to(board: &mut Board, total: u64, step: u64) {
    loop {
        let before: u64 = board.instruction_counts().iter().sum();
        if before >= total {
            return;
        }
        board
            .run_for_instructions(step.min(total - before), QUANTUM)
            .unwrap();
        if board.instruction_counts().iter().sum::<u64>() == before {
            return;
        }
    }
}

#[test]
fn a_write_watch_after_plain_slices_observes_every_store() {
    for engine in engines() {
        let run = |polls| {
            // No device reads here. Disabling polls forces the ordinary
            // setup without changing any instructions this program runs.
            let programs = [0, 1].map(|r1| Program {
                cpsr: IRQS_ON,
                r1,
                words: &[COUNT, 0xe582_3000, 0xeaff_fffc], // str r3, [r2]
            });
            let mut b = board(engine, &programs, &[]);
            b.set_poll_loops(polls).unwrap();
            run_to(&mut b, 231, u64::MAX);
            b.watch_writes(&[(DATA, 4)]).unwrap();
            run_to(&mut b, 700, u64::MAX);
            let notes = b.take_write_notes();
            assert!(!notes.0.is_empty());
            (everything(&b), notes, b.loop_statistics().unwrap())
        };
        assert_eq!(run(true), run(false), "{engine}");
    }
}

pub(super) fn register(board: &Board, core: usize, register: Register) -> u64 {
    scalar(board.cpu(core).unwrap(), register).unwrap()
}

/// Everything the engines must agree on: the board's saved state (timeline,
/// instruction counts, waits, Event Registers, controller), each core's
/// registers and the shared data words.
pub(super) fn everything(board: &Board) -> (Value, Vec<u64>, [u8; 8]) {
    let mut registers = vec![];
    for core in 0..board.instruction_counts().len() {
        registers.extend(arm::CORE.iter().map(|&r| register(board, core, r)));
        registers.push(register(board, core, arm::CPSR));
    }
    let mut data = [0; 8];
    board.read_physical(DATA, &mut data).unwrap();
    (board.state(), registers, data)
}

/// Where a one-core program stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stop {
    pc: u64,
    /// COUNT instructions executed, and interrupts the handler took.
    counted: u64,
    handled: u64,
    instructions: u64,
    ticks: u64,
    in_wfe: bool,
}

/// Run a one-core program every way until it waits for good. Each run must
/// stop at `expected`, and all in the same board state.
fn check_one_core(program: Program, line: &[(u64, Drive)], expected: Stop) {
    let mut stops = vec![];
    let mut states = vec![];
    for run @ (engine, step) in runs() {
        let mut board = board(engine, std::slice::from_ref(&program), line);
        run_to(&mut board, 1000, step);
        let state = board.state();
        assert_eq!(state["waiting"], json!([true]), "{run:?}");
        stops.push((
            run,
            Stop {
                pc: register(&board, 0, Register::Pc),
                counted: register(&board, 0, arm::CORE[3]),
                handled: register(&board, 0, arm::CORE[6]),
                instructions: board.instruction_counts()[0],
                ticks: board.now(),
                in_wfe: state["waiting_event"] == json!([true]),
            },
        ));
        states.push((run, everything(&board)));
    }
    let all: Vec<_> = runs().into_iter().map(|run| (run, expected)).collect();
    assert_eq!(stops, all);
    for (run, state) in &states[1..] {
        assert_eq!(state, &states[0].1, "{run:?} against {:?}", states[0].0);
    }
}

/// The core interrupts itself. The entry sets the Event Register, so the
/// first WFE after the handler falls through and the second suspends.
#[test]
fn a_wfe_after_an_interrupt_falls_through_once() {
    check_one_core(
        Program {
            cpsr: IRQS_ON,
            r1: SGI_TO_SELF,
            words: &[SEND_SGI, WFE, COUNT, WFE, COUNT, WFI],
        },
        &[],
        Stop {
            pc: 0x1010,
            counted: 1,
            handled: 1,
            // The SGI, the handler, then WFE, COUNT, WFE.
            instructions: 1 + 4 + 3,
            ticks: 1 + 4 + 3,
            in_wfe: true,
        },
    );
}

/// The core sleeps in WFE when the interrupt arrives. The interrupt ends that
/// WFE and its entry sets the Event Register, so the first WFE after the
/// handler falls through and the second suspends.
#[test]
fn a_wfe_after_an_interrupt_that_ended_a_wfe_falls_through_once() {
    check_one_core(
        Program {
            cpsr: IRQS_ON,
            r1: 0,
            words: &[WFE, COUNT, WFE, COUNT, WFE, COUNT, WFI],
        },
        &[(20, Drive::Pulse)],
        Stop {
            pc: 0x1014,
            counted: 2,
            handled: 1,
            // The WFE that sleeps to tick 20, the handler, then COUNT, WFE,
            // COUNT, WFE.
            instructions: 1 + 4 + 4,
            ticks: 20 + 4 + 4,
            in_wfe: true,
        },
    );
}

/// With IRQs masked in CPSR, WFE does not suspend while the controller
/// signals an interrupt, however often it runs. The interrupt leaves no event
/// behind: the first WFE after its acknowledgment suspends.
#[test]
fn a_wfe_suspends_only_once_a_masked_interrupt_is_no_longer_pending() {
    check_one_core(
        Program {
            cpsr: IRQS_MASKED,
            r1: SGI_TO_SELF,
            words: &[
                SEND_SGI,
                WFE,
                COUNT,
                WFE,
                COUNT,
                ACKNOWLEDGE,
                END,
                WFE,
                COUNT,
                WFI,
            ],
        },
        &[],
        Stop {
            pc: 0x1020,
            counted: 2,
            handled: 0,
            instructions: 8,
            ticks: 8,
            in_wfe: true,
        },
    );
}

#[test]
fn exact_dispatch_matches_generic_dispatch_with_a_sleeping_peer() {
    for engine in engines() {
        let run = |specialized| {
            let code = [WFI, COUNT].map(|first| [first, COUNT, 0xeaff_fffd]);
            let programs = code.each_ref().map(|words| Program {
                cpsr: IRQS_ON,
                r1: 0,
                words,
            });
            let mut b = board(engine, &programs, &[(401, Drive::Pulse)]);
            b.set_register_loop_holds(false);
            let mut trace = Vec::new();
            for tick in [120, 400, 402, 611, 1200] {
                if specialized {
                    b.execute_turns::<true>(Some(tick), None, None, QUANTUM)
                } else {
                    b.execute_turns::<false>(Some(tick), None, None, QUANTUM)
                }
                .unwrap();
                trace.push(everything(&b));
            }
            trace
        };
        assert_eq!(run(true), run(false), "{engine}");
    }
}

/// The device interrupts core 0, which counts in memory and sends core 1 an
/// event between its WFEs; core 1 sums that counter for a varying time and
/// then sleeps in WFE too. The interrupts find both cores asleep, or core 1
/// inside a slice. A WFE that suspends in one run and not in another shows in
/// both cores.
#[test]
fn two_cores_interleave_the_same_way_in_every_run() {
    let interrupted = Program {
        cpsr: IRQS_ON,
        r1: 0,
        // WFE; WFE; ADD r3,r3,#1; STR r3,[r2]; WFE; SEV; B to the start. The
        // SEV sets this core's own Event Register too, so the first WFE falls
        // through and the second sleeps; the third finds the register as the
        // interrupt left it.
        words: &[WFE, WFE, COUNT, 0xe582_3000, WFE, 0xe320_f004, 0xeaff_fff8],
    };
    let summing = Program {
        cpsr: IRQS_MASKED,
        r1: 0,
        // LDR r7,[r2]; ADD r8,r8,r7; STR r8,[r2,#4]; SUBS r9,r9,#1; BNE to
        // the start; WFE; ADD r10,r10,#1; AND r9,r10,#7; ADD r9,r9,#1; B to
        // the start.
        words: &[
            0xe592_7000,
            0xe088_8007,
            0xe582_8004,
            0xe259_9001,
            0x1aff_fffa,
            WFE,
            0xe28a_a001,
            0xe20a_9007,
            0xe289_9001,
            0xeaff_fff5,
        ],
    };
    let programs = [interrupted, summing];
    let line: Vec<_> = (1..100).map(|n| (n * 31, Drive::Pulse)).collect();
    let mut boards: Vec<_> = runs()
        .into_iter()
        .map(|run| (run, board(run.0, &programs, &line)))
        .collect();
    for total in [50, 123, 250, 400, 800] {
        for ((_, step), board) in &mut boards {
            run_to(board, total, *step);
        }
        let (first, reference) = &boards[0];
        for (run, board) in &boards[1..] {
            assert_eq!(
                everything(board),
                everything(reference),
                "{run:?} against {first:?} after {total} instructions"
            );
        }
    }
    let handled = register(&boards[0].1, 0, arm::CORE[6]);
    assert!(handled >= 10, "core 0 took {handled} interrupts");
}

/// CPSIE i, and MSR CPSR_c,r11 with IRQs unmasked in r11.
const UNMASK: [u32; 2] = [0xf108_0080, 0xe121_f00b];
/// STR r1,[r0,#0x204] and STR r1,[r0,#0x184]: with r1 = 1, pend the device's
/// interrupt (GICD_ISPENDR1) and disable it (GICD_ICENABLER1).
const PEND: u32 = 0xe580_1204;
const DISABLE: u32 = 0xe580_1184;

/// One core as the board shows it between runs.
#[derive(Debug, PartialEq, Eq)]
struct Seen {
    pc: u64,
    cpsr: u64,
    /// R14 while the core is in IRQ mode.
    lr_irq: Option<u64>,
    irq_entries: u64,
    counted: u64,
    /// The interrupt ID the handler read last.
    acknowledged: u64,
    handled: u64,
    instructions: u64,
}
fn seen(board: &Board) -> Vec<Seen> {
    (0..board.instruction_counts().len())
        .map(|core| {
            let r = |n: usize| register(board, core, arm::CORE[n]);
            let cpsr = register(board, core, arm::CPSR);
            Seen {
                pc: register(board, core, Register::Pc),
                cpsr,
                lr_irq: (cpsr & 0x1f == 0x12).then(|| r(14)),
                irq_entries: board.armv7a_exception_entries(core).unwrap().irq,
                counted: r(3),
                acknowledged: r(5),
                handled: r(6),
                instructions: board.instruction_counts()[core],
            }
        })
        .collect()
}
/// What each engine shows after each of `steps` runs of that many board
/// instructions, with slices of `quantum`.
fn after_each(
    programs: &[Program],
    line: &[(u64, Drive)],
    quantum: usize,
    steps: &[u64],
) -> Vec<(&'static str, Vec<Vec<Seen>>)> {
    engines()
        .into_iter()
        .map(|engine| {
            let mut board = board(engine, programs, line);
            let shown = steps
                .iter()
                .map(|&step| {
                    board.run_for_instructions(step, quantum).unwrap();
                    seen(&board)
                })
                .collect();
            (engine, shown)
        })
        .collect()
}
fn assert_engines_agree(shown: &[(&'static str, Vec<Vec<Seen>>)]) {
    let (first, reference) = &shown[0];
    for (engine, other) in &shown[1..] {
        for (step, (a, b)) in reference.iter().zip(other).enumerate() {
            assert_eq!(a, b, "{first} against {engine} after run {step}");
        }
    }
}
/// The last observation only: what the guest did, not when it showed.
fn assert_same_result(mut shown: Vec<(&'static str, Vec<Vec<Seen>>)>) {
    for (_, steps) in &mut shown {
        steps.drain(..steps.len() - 1);
    }
    assert_engines_agree(&shown);
}

/// The third instruction unmasks a pending SGI, and the first run ends there
/// with most of its slice left.
fn unmask_at_the_end_of_a_run(unmask: u32) -> Vec<(&'static str, Vec<Vec<Seen>>)> {
    let program = Program {
        cpsr: IRQS_MASKED,
        r1: SGI_TO_SELF,
        words: &[SEND_SGI, COUNT, unmask, COUNT, WFI],
    };
    after_each(&[program], &[], QUANTUM, &[3, 1, 1000])
}
#[test]
fn an_irq_unmasked_by_a_runs_last_instruction_is_entered_in_the_same_run() {
    for unmask in UNMASK {
        assert_engines_agree(&unmask_at_the_end_of_a_run(unmask));
    }
}
#[test]
fn an_irq_unmasked_by_a_runs_last_instruction_is_taken_before_the_next_instruction() {
    for unmask in UNMASK {
        let mut shown = unmask_at_the_end_of_a_run(unmask);
        for (engine, steps) in &mut shown {
            steps.remove(0);
            let next = &steps[0][0];
            // The handler's first instruction ran, not the interrupted COUNT.
            assert_eq!(
                (next.pc, next.lr_irq, next.irq_entries, next.instructions),
                (0x1c, Some(0x1010), 1, 4),
                "{engine}"
            );
            let last = &steps[1][0];
            assert_eq!(
                (last.counted, last.handled, last.acknowledged),
                (2, 1, 1),
                "{engine}"
            );
        }
        assert_engines_agree(&shown);
    }
}

/// Core 0 pends its interrupt and unmasks it with the last instruction of its
/// four-instruction slice; `peer` runs in core 1's slice before core 0 goes
/// on. The runs end with each slice, then after one instruction of core 0.
fn unmask_at_the_end_of_a_slice(
    peer: &[u32],
    unmask: u32,
    steps: &[u64],
) -> Vec<(&'static str, Vec<Vec<Seen>>)> {
    let programs = [
        Program {
            cpsr: IRQS_MASKED,
            r1: 1,
            words: &[PEND, COUNT, COUNT, unmask, COUNT, COUNT, WFI],
        },
        Program {
            cpsr: IRQS_MASKED,
            r1: 1,
            words: peer,
        },
    ];
    after_each(&programs, &[], 4, steps)
}
const PEER: [u32; 5] = [COUNT, COUNT, COUNT, COUNT, WFI];
const WITHDRAWING_PEER: [u32; 5] = [DISABLE, COUNT, COUNT, COUNT, WFI];
#[test]
fn an_irq_unmasked_by_a_slices_last_instruction_is_entered_in_the_same_slice() {
    for unmask in UNMASK {
        assert_engines_agree(&unmask_at_the_end_of_a_slice(
            &PEER,
            unmask,
            &[4, 4, 1, 1000],
        ));
    }
}
#[test]
fn an_irq_unmasked_by_a_slices_last_instruction_is_handled_the_same() {
    for unmask in UNMASK {
        for steps in [&[4, 4, 1][..], &[4, 4, 1, 1000], &[1000]] {
            assert_same_result(unmask_at_the_end_of_a_slice(&PEER, unmask, steps));
        }
    }
}
/// Core 1's slice disables the interrupt before core 0 goes on.
#[test]
fn an_irq_a_peer_withdraws_after_a_slice_unmasks_it_is_handled_the_same() {
    for unmask in UNMASK {
        assert_same_result(unmask_at_the_end_of_a_slice(
            &WITHDRAWING_PEER,
            unmask,
            &[1000],
        ));
    }
}

/// One core in a 64-instruction slice. Its fourth instruction unmasks the
/// device's interrupt, which is high from tick 1, and the device's deadline at
/// tick 4 ends the engine run there. `high_after` is the level it then drives.
fn unmask_at_a_device_deadline(
    high_after: bool,
    unmask: u32,
) -> Vec<(&'static str, Vec<Vec<Seen>>)> {
    let program = Program {
        cpsr: IRQS_MASKED,
        r1: 1,
        words: &[COUNT, COUNT, COUNT, unmask, COUNT, COUNT, WFI],
    };
    after_each(
        &[program],
        &[
            (1, Drive::Level(true)),
            (4, Drive::Level(high_after)),
            (6, Drive::Level(false)),
        ],
        64,
        &[1000],
    )
}
#[test]
fn an_irq_unmasked_at_a_device_deadline_is_handled_the_same() {
    for unmask in UNMASK {
        assert_same_result(unmask_at_a_device_deadline(true, unmask));
    }
}
/// The deadline lowers the line in the instant after the unmasking.
#[test]
fn an_irq_a_device_withdraws_at_the_deadline_that_ends_the_run_is_handled_the_same() {
    for unmask in UNMASK {
        assert_same_result(unmask_at_a_device_deadline(false, unmask));
    }
}

/// The instruction that unmasks a pending interrupt is the last word of the
/// memory and the last instruction of its run. Unicorn fetches the block that
/// follows before its entry hook can take the interrupt, so the run ends on
/// that fetch with the interrupt still pending, and stays there.
#[test]
fn an_irq_unmasked_by_the_last_word_of_memory_waits_behind_the_fetch_that_fails() {
    const LAST: u64 = 0x3ffc;
    for unmask in UNMASK {
        let program = Program {
            cpsr: IRQS_MASKED,
            r1: SGI_TO_SELF,
            // b 0x3ffc
            words: &[SEND_SGI, COUNT, 0xea00_0bfb],
        };
        let shown: Vec<_> = engines()
            .into_iter()
            .map(|engine| {
                let mut board = board(engine, std::slice::from_ref(&program), &[]);
                board.write_physical(LAST, &unmask.to_le_bytes()).unwrap();
                let runs: Vec<_> = [4, 1, 1]
                    .into_iter()
                    .map(|step| {
                        let failed = board.run_for_instructions(step, QUANTUM).is_err();
                        (failed, seen(&board))
                    })
                    .collect();
                (engine, runs)
            })
            .collect();
        let (first, reference) = &shown[0];
        let (failed, cores) = &reference[0];
        assert_eq!(
            (
                *failed,
                cores[0].pc,
                cores[0].irq_entries,
                cores[0].instructions
            ),
            (true, 0x4000, 0, 4),
            "{first}"
        );
        for (engine, other) in &shown[1..] {
            assert_eq!(reference, other, "{first} against {engine}");
        }
    }
}

/// Core 0 spends its slice on a branch and an exclusive at the end of RAM.
/// Core 1 must get its full turn before core 0 tries to fetch at 0x4000.
#[test]
fn a_peer_runs_before_the_fetch_fault_after_a_last_exclusive() {
    let programs = [
        Program {
            cpsr: IRQS_MASKED,
            r1: 0,
            words: &[0xea00_0bfd], // b 0x3ffc
        },
        Program {
            cpsr: IRQS_MASKED,
            r1: 0,
            words: &[COUNT, COUNT, WFI],
        },
    ];
    let run = |engine| {
        // LDREX and LDREXD from [r2].
        [0xe192_6f9fu32, 0xe1b2_6f9f].map(|word| {
            let mut board = board(engine, &programs, &[]);
            board.write_physical(0x3ffc, &word.to_le_bytes()).unwrap();
            let error = board.run_for_instructions(5, 2).unwrap_err();
            assert!(
                error.starts_with("CPU0:") && error.to_lowercase().contains("fetch"),
                "{engine}: {error}"
            );
            (
                register(&board, 0, Register::Pc),
                register(&board, 1, arm::CORE[3]),
                board.instruction_counts(),
                board.now(),
            )
        })
    };
    let mut results = engines().into_iter().map(|engine| (engine, run(engine)));
    let (_, reference) = results.next().unwrap();
    for state in &reference {
        assert_eq!(*state, (0x4000, 2, vec![2, 2], 2));
    }
    for (engine, state) in results {
        assert_eq!(state, reference, "{engine} against unicorn");
    }
}

#[cfg(all(
    feature = "dynarmic",
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
#[test]
fn a_peer_runs_before_the_first_flash_read_after_a_last_exclusive() {
    use fujimod_emulator_devices::capability::ExecuteInPlace;
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };

    struct Flash(Arc<AtomicU64>);
    impl ExecuteInPlace for Flash {
        fn epoch(&self) -> u64 {
            0
        }
    }
    impl Device for Flash {
        fn name(&self) -> &'static str {
            "flash"
        }
        fn read(&mut self, _: &mut Cx<'_>, _: u64, _: u8) -> u64 {
            self.0.fetch_add(1, Ordering::Relaxed);
            COUNT.into()
        }
        fn write(&mut self, cx: &mut Cx<'_>, _: u64, _: u8, _: u64) {
            cx.fail("flash is read-only");
        }
        fn save(&self) -> Value {
            json!({})
        }
        fn execute_in_place(&self) -> Option<&(dyn ExecuteInPlace + 'static)> {
            Some(self)
        }
    }

    let programs = [
        Program {
            cpsr: IRQS_MASKED,
            r1: 0,
            words: &[COUNT, 0xe192_6f9f],
        }, // ldrex r6,[r2]
        Program {
            cpsr: IRQS_MASKED,
            r1: 0,
            words: &[COUNT, COUNT, WFI],
        },
    ];
    let layout = Layout {
        ram: 0x4000,
        mappings: (0..2)
            .map(|core| json!({"core":core,"address":0,"physical":0,"size":0x4000,"permissions":7}))
            .collect(),
        decoders: json!([]),
        starts: vec![0x3ff8, 0x2000],
        images: vec![(0x3ff8, programs[0].words.to_vec())],
    };
    let run = |engine| {
        let reads = Arc::new(AtomicU64::new(0));
        let mut bus = Bus::new(Mode::Strict);
        bus.register(0x4000, 4096, Box::new(Flash(reads.clone())))
            .unwrap();
        let mut b = board_with_bus(engine, &programs, &layout, bus);
        b.map_mmio(0, 0x4000, 4096, 0x4000).unwrap();
        [4, 1].map(|count| {
            b.run_for_instructions(count, 2).unwrap();
            (
                reads.load(Ordering::Relaxed),
                register(&b, 0, Register::Pc),
                register(&b, 0, arm::CORE[3]),
                register(&b, 1, arm::CORE[3]),
                b.instruction_counts(),
                b.now(),
            )
        })
    };
    let reference = run("unicorn");
    assert_eq!(
        reference,
        [
            (0, 0x4000, 1, 2, vec![2, 2], 2),
            (1024, 0x4004, 2, 2, vec![3, 2], 3)
        ]
    );
    assert_eq!(run("dynarmic"), reference);
}

#[test]
fn a_masked_high_irq_wakes_wfi_at_the_next_boundary() {
    // Separate the SGI store and WFI into distinct turns so the store
    // cannot force a full boundary on behalf of the hint.
    let programs = [
        Program {
            cpsr: IRQS_MASKED,
            r1: SGI_TO_SELF,
            words: &[SEND_SGI, WFI, COUNT, 0xeaff_fffd],
        },
        Program {
            cpsr: IRQS_MASKED,
            r1: 0,
            words: &[COUNT, 0xeaff_fffd],
        },
    ];
    let run = |engine: &str, full| {
        let mut b = board(engine, &programs, &[]);
        if full {
            b.state.borrow_mut().gic_guest_accessed = Some(Default::default());
        }
        b.run_for_instructions(6, 1).unwrap();
        let s = b.state.borrow();
        assert_eq!(s.settled.quiet_boundaries > 0, !full, "{engine}");
        assert_eq!(s.pins[0], (true, false));
        drop(s);
        assert_eq!(b.instruction_counts(), [3, 3], "{engine}");
        assert_eq!(register(&b, 0, arm::CORE[3]), 1);
        assert_eq!(register(&b, 1, arm::CORE[3]), 2);
        everything(&b)
    };
    let reference = run("unicorn", true);
    for engine in engines() {
        if engine != "unicorn" {
            assert_eq!(run(engine, true), reference, "{engine}");
        }
        assert_eq!(run(engine, false), reference, "{engine}");
    }
}

#[test]
fn quiet_turns_match_full_boundaries_through_wakes_watches_and_restore() {
    for engine in engines() {
        let run = |full: bool| {
            let mut bus = Bus::new(Mode::Strict);
            // Paired deadlines write the same word. The last writer at
            // each tick depends on the order in the scheduler's queue.
            for i in 0..100 {
                bus.attach(Box::new(Line(vec![(
                    200 + (i / 2) * 31,
                    Drive::Store(DATA, i as u32),
                )])));
            }
            bus.register(
                0x20000,
                4,
                Box::new(Line(vec![(101, Drive::Pulse), (1301, Drive::Pulse)])),
            )
            .unwrap();
            let programs = [
                Program {
                    cpsr: IRQS_ON,
                    r1: 0,
                    words: &[WFI, COUNT, 0xeaff_fffd],
                },
                Program {
                    cpsr: IRQS_ON,
                    r1: 0x20000,
                    // Read the device every 32 iterations.
                    words: &[COUNT, 0xe313_001f, 0x0591_5000, 0xeaff_fffb],
                },
            ];
            let layout = Layout {
                ram: 0x4000,
                mappings: json!([
                    {"core":0,"address":0,"physical":0,"size":0x4000,"permissions":7},
                    {"core":1,"address":0,"physical":0,"size":0x4000,"permissions":7}
                ]),
                decoders: json!([]),
                starts: vec![0x1000, 0x2000],
                images: vec![],
            };
            let mut b = board_with_bus(engine, &programs, &layout, bus);
            b.map_mmio(1, 0x20000, 0x1000, 0x20000).unwrap();
            if full {
                // A shared controller always needs the full boundary.
                b.state.borrow_mut().gic_guest_accessed = Some(Default::default());
            }
            run_to(&mut b, 511, u64::MAX);
            let before = everything(&b);
            let saved = b.checkpoint(None).unwrap();
            run_to(&mut b, 3600, u64::MAX);
            let after = everything(&b);
            b.restore_keyframe(&saved).unwrap();
            assert_eq!(everything(&b), before);
            b.transaction_watch_begin(vec![(0x20000, 0x20004)], 500)
                .unwrap();
            run_to(&mut b, 3600, u64::MAX);
            let log = b.transaction_watch_end().unwrap();
            assert!(!log.transactions.is_empty());
            assert_eq!(everything(&b), after);
            assert_eq!(&after.2[..4], &99u32.to_le_bytes());
            (before, after, json!(log), b.instruction_counts())
        };
        assert_eq!(run(false), run(true), "{engine}");
    }
}

#[cfg(all(
    feature = "dynarmic",
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
mod spent_budget {
    use super::*;

    const TARGET: u64 = 0x200000;
    const BX: u32 = 0xe12f_ff11; // bx r1
    const RETURN: u32 = 0xe1b0_f00e; // movs pc,lr
    const UNMASK_IRQ: u32 = 0xf108_0080; // cpsie i
    const LOAD: u32 = 0xe591_3000; // ldr r3,[r1]
    const PAGE_END: u32 = 0x001f_fff8;

    #[derive(Debug, PartialEq)]
    struct Turn {
        regs: [u64; 16],
        cpsr: u64,
        spsr: Option<u64>,
        ifsr: u64,
        ifar: u64,
        entries: fujimod_emulator_cpu::armv7a::Entries,
        instructions: u64,
        ticks: u64,
    }

    fn fixture(
        engine: &str,
        start: u32,
        last: u32,
        target: u64,
        mode: u32,
        descriptor: u32,
    ) -> Board {
        let program = Program {
            cpsr: mode,
            r1: target as u32,
            words: &[COUNT, last],
        };
        // Map the last page of section one for fall-through. Section two
        // either faults in the walker or leads to absent host memory.
        let layout = Layout {
            ram: TARGET,
            mappings: json!([
                {"core":0,"address":0,"physical":0,"size":0x8000,"permissions":7},
                {"core":0,"address":0x1ff000,"physical":0x1ff000,"size":4096,"permissions":7}
            ]),
            decoders: json!([]),
            starts: vec![start.into()],
            images: vec![
                (0x4000, vec![0xc02, 0x100c02, descriptor]),
                (PAGE_END.into(), vec![COUNT, last]),
                (0xc, vec![COUNT, 0xeaff_fffd]),
            ],
        };
        let b = board_in(engine, &[program], &[], &layout);
        if last == UNMASK_IRQ {
            b.state
                .borrow_mut()
                .interrupts
                .as_mut()
                .unwrap()
                .access(0, DISTRIBUTOR + 0xf00, 4, Some(SGI_TO_SELF.into()))
                .unwrap()
                .unwrap();
        }
        let cpu = b.cpu(0).unwrap();
        if last == RETURN {
            set(cpu, arm::CORE[14], target).unwrap();
            set(cpu, arm::SPSR, 0xd0).unwrap();
        }
        for (crn, value) in [(2, 0x4000), (3, 1), (1, 0x0080_0001)] {
            cpu.coprocessor(cp(0, crn, 0, 0), Some(value)).unwrap();
        }
        b
    }

    fn run(
        engine: &str,
        start: u32,
        last: u32,
        target: u64,
        mode: u32,
        descriptor: u32,
    ) -> [Turn; 2] {
        let mut b = fixture(engine, start, last, target, mode, descriptor);
        if last == LOAD {
            b.coprocessor(0, cp(0, 12, 0, 0), Some(TARGET)).unwrap();
        }
        [0, 1].map(|turn| {
            if last == LOAD {
                // Neither vector can execute. Stop at each engine exit instead
                // of asking the scheduler to retry until an instruction runs.
                let cpu = b.cpu(0).unwrap();
                let begin = if turn == 0 {
                    start.into()
                } else {
                    register(&b, 0, Register::Pc)
                };
                b.state.borrow_mut().accounted[0] = 0;
                cpu.set_loop_window(true).unwrap();
                let exit = cpu
                    .run(fujimod_emulator_cpu::Run {
                        begin,
                        until: None,
                        watchdog_us: 0,
                        instructions: Some(2),
                    })
                    .unwrap();
                assert!(matches!(exit, fujimod_emulator_cpu::Exit::Stopped));
                b.state.borrow_mut().sync(cpu, 0).unwrap();
            } else {
                b.run_for_instructions(2, 2).unwrap();
            }
            if last == UNMASK_IRQ && turn == 0 {
                assert!(b.state.borrow().pins[0].0, "{engine}");
            }
            snapshot(&b)
        })
    }

    fn snapshot(b: &Board) -> Turn {
        Turn {
            regs: arm::CORE.map(|r| register(b, 0, r)),
            cpsr: register(b, 0, arm::CPSR),
            spsr: (register(b, 0, arm::CPSR) & 31 != 0x10).then(|| register(b, 0, arm::SPSR)),
            ifsr: b.coprocessor(0, cp(0, 5, 0, 1), None).unwrap(),
            ifar: b.coprocessor(0, cp(0, 6, 0, 2), None).unwrap(),
            entries: b.armv7a_exception_entries(0).unwrap(),
            instructions: b.instruction_counts()[0],
            ticks: b.now(),
        }
    }
    fn compare(start: u32, last: u32, target: u64, mode: u32, descriptor: u32) {
        let reference = run("unicorn", start, last, target, mode, descriptor);
        let actual = run("dynarmic", start, last, target, mode, descriptor);
        let [first, next] = &reference;
        assert_eq!((first.instructions, first.ticks), (2, 2));
        assert_eq!(first.entries.irq, 0);
        assert_eq!(first.cpsr, 0x1d7);
        if last == LOAD {
            assert_eq!(
                (first.regs[15], first.entries.data_abort),
                (TARGET + 0x10, 1)
            );
            assert_eq!(first.entries.prefetch_abort, 0);
            assert_eq!(
                (next.instructions, next.ticks, next.ifar),
                (2, 2, TARGET + 0x10)
            );
        } else {
            assert_eq!(
                (first.regs[15], first.ifar, first.entries.prefetch_abort),
                (0xc, target & !1, 1)
            );
            assert_eq!((next.instructions, next.ticks), (4, 4));
        }
        assert_eq!(next.entries.prefetch_abort, 1);
        assert_eq!(actual, reference);
    }

    #[test]
    fn translation() {
        compare(0x1000, BX, TARGET, 0xd3, 0);
    }

    #[test]
    fn thumb_target() {
        compare(0x1000, BX, TARGET + 3, 0xd3, 0);
    }

    #[test]
    fn user_permission() {
        compare(0x1000, BX, TARGET, 0xd0, 0x200402);
    }

    #[test]
    fn privileged_xn() {
        compare(0x1000, BX, TARGET, 0xd3, 0x200c12);
    }

    #[test]
    fn domain() {
        compare(0x1000, BX, TARGET, 0xd3, 0x200c22);
    }

    #[test]
    fn page_end() {
        compare(PAGE_END, COUNT, TARGET, 0xd3, 0);
    }

    #[test]
    fn exception_return() {
        compare(0x1000, RETURN, TARGET, 0xd3, 0x200402);
    }

    #[test]
    fn data_vector() {
        compare(0x1000, LOAD, TARGET, 0xd3, 0);
    }

    fn install_thumb_handler(b: &Board, vector: u64) {
        let sctlr = cp(0, 1, 0, 0);
        let value = b.coprocessor(0, sctlr, None).unwrap();
        b.coprocessor(0, sctlr, Some(value | (1 << 30))).unwrap(); // SCTLR.TE
        // Thumb: movs r6, #42; b .
        b.write_physical(vector, &0xe7fe_262au32.to_le_bytes())
            .unwrap();
    }

    #[test]
    fn data_abort_enters_the_thumb_handler_when_sctlr_te_is_set() {
        let run = |engine| {
            let mut b = fixture(engine, 0x1000, LOAD, TARGET, IRQS_MASKED, 0);
            install_thumb_handler(&b, 0x10);
            // The ldr at 0x1004 faults on the missing section descriptor.
            b.run_for_instructions(2, 2).unwrap();
            let entry = snapshot(&b);
            let dfar = b.coprocessor(0, cp(0, 6, 0, 0), None).unwrap();
            let dfsr = b.coprocessor(0, cp(0, 5, 0, 0), None).unwrap();
            b.run_for_instructions(1, 2).unwrap();
            (entry, dfar, dfsr, snapshot(&b))
        };
        let reference = run("unicorn");
        assert_eq!(run("dynarmic"), reference);
        let (entry, dfar, dfsr, next) = reference;
        assert_eq!(entry.entries.data_abort, 1);
        assert_eq!((dfar, dfsr), (TARGET, 5)); // section translation fault
        assert_eq!((entry.regs[15], entry.cpsr), (0x10, 0x1f7)); // Thumb, Abort
        assert_eq!((entry.regs[14], entry.spsr), (0x100c, Some(0xd3)));
        assert_eq!(entry.regs[6], 0);
        assert_eq!((next.regs[6], next.regs[15], next.cpsr), (42, 0x12, 0x1f7));
    }

    #[test]
    fn pending_irq() {
        compare(PAGE_END, UNMASK_IRQ, TARGET, 0xd3, 0);
    }

    #[test]
    fn host_memory_missing_after_successful_translation() {
        for engine in ["unicorn", "dynarmic"] {
            let mut b = fixture(engine, 0x1000, BX, TARGET, 0xd3, 0x200c02);
            let error = b.run_for_instructions(2, 2).unwrap_err();
            assert!(
                error.starts_with("CPU0:") && error.to_lowercase().contains("fetch"),
                "{engine}: {error}"
            );
            assert_eq!(register(&b, 0, Register::Pc), TARGET);
            assert_eq!(b.armv7a_exception_entries(0).unwrap().prefetch_abort, 0);
            assert_eq!((b.instruction_counts(), b.now()), (vec![2], 2));
        }
    }

    // Stop at the second engine exit, even for a sleeping core. This lets
    // us inspect the exception before the scheduler runs its handler.
    fn between_turns(engine: &str, word: u32, thumb: bool, irq: bool) -> [Turn; 2] {
        let narrow = thumb && word >> 16 == 0;
        let start = TARGET as u32 - if narrow { 2 } else { 4 };
        let last = if narrow { word << 16 } else { word };
        let mut b = fixture(engine, start, last, TARGET, IRQS_ON, 0);
        if thumb {
            set(b.cpu(0).unwrap(), arm::CPSR, (IRQS_ON | 32).into()).unwrap();
        }
        if thumb {
            let cpu = b.cpu(0).unwrap();
            let exit = cpu.run(fujimod_emulator_cpu::Run {
                begin: u64::from(start | 1),
                until: None,
                watchdog_us: 0,
                instructions: Some(1),
            });
            // Unicorn reports Thumb WFE as invalid after advancing the PC.
            // Check that known exit separately and compare both full states,
            // including the next run's exception, even for these encodings.
            if engine == "unicorn" && matches!(word, 0xbf20 | 0x8002_f3af) {
                assert!(matches!(
                    exit,
                    Err(fujimod_emulator_cpu::ExecutionError::InvalidInstruction(_))
                ));
            } else {
                exit.unwrap();
            }
            b.state.borrow_mut().sync(cpu, 0).unwrap();
        } else {
            b.run_for_instructions(1, 1).unwrap();
        }
        let first = snapshot(&b);
        let cpu = b.cpu(0).unwrap();
        cpu.set_interrupt(fujimod_emulator_cpu::Interrupt::Irq, irq)
            .unwrap();
        cpu.set_loop_window(false).unwrap();
        b.state.borrow_mut().accounted[0] = 0;
        cpu.run(fujimod_emulator_cpu::Run {
            begin: first.regs[15] | ((first.cpsr >> 5) & 1),
            until: None,
            watchdog_us: 0,
            instructions: Some(1),
        })
        .unwrap();
        b.state.borrow_mut().sync(cpu, 0).unwrap();
        [first, snapshot(&b)]
    }

    #[test]
    fn irq_between_turns() {
        for (word, thumb, fetched) in [
            (WFI, false, false),
            (WFE, false, false),
            (0xf57f_f01f, false, false), // clrex
            (0xe192_6f9f, false, false), // ldrex r6,[r2]
            (0x1192_6f9f, false, false), // ldrexne
            (0xe182_5f96, false, false), // strex r5,r6,[r2]
            (0x0e9f_6f10, false, false), // mrceq CBAR, skipped
            (0x1e9f_6f10, false, false), // mrcne CBAR, taken
            (0xbf30, true, false),       // wfi
            (0xbf20, true, false),       // wfe
            (0x8003_f3af, true, false),  // wfi.w
            (0x8002_f3af, true, false),  // wfe.w
            // Unicorn executes Thumb exclusives itself and reaches the
            // next block before the owner gets control back.
            (0x8f2f_f3bf, true, true), // clrex
            (0x6f00_e852, true, true), // ldrex
            (0x6500_e842, true, true), // strex
        ] {
            for irq in [false, true] {
                let reference = between_turns("unicorn", word, thumb, irq);
                let actual = between_turns("dynarmic", word, thumb, irq);
                assert_eq!(actual, reference, "{word:x} irq={irq}");
                let [first, next] = reference;
                assert_eq!(first.regs[15], if fetched { 12 } else { TARGET });
                assert_eq!(first.entries.prefetch_abort, u64::from(fetched));
                let delivered = irq && !fetched;
                assert_eq!(next.entries.irq, u64::from(delivered));
                assert_eq!(next.entries.prefetch_abort, u64::from(!delivered));
                assert_eq!(next.regs[14], TARGET + 4);
            }
        }
    }

    #[test]
    fn irq_enters_the_thumb_handler_when_sctlr_te_is_set() {
        let run = |engine| {
            let mut b = fixture(engine, 0x1000, COUNT, TARGET, IRQS_ON, 0);
            install_thumb_handler(&b, 0x18);
            // Stop at the engine exit before the scheduler runs the handler.
            let cpu = b.cpu(0).unwrap();
            cpu.set_interrupt(fujimod_emulator_cpu::Interrupt::Irq, true)
                .unwrap();
            cpu.set_loop_window(false).unwrap();
            cpu.run(fujimod_emulator_cpu::Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(1),
            })
            .unwrap();
            b.state.borrow_mut().sync(cpu, 0).unwrap();
            let entry = snapshot(&b);
            b.run_for_instructions(1, 1).unwrap();
            (entry, snapshot(&b))
        };
        let reference = run("unicorn");
        assert_eq!(run("dynarmic"), reference);
        let (entry, next) = reference;
        assert_eq!(entry.entries.irq, 1);
        assert_eq!((entry.regs[15], entry.cpsr), (0x18, 0x1f2)); // Thumb, IRQ
        assert_eq!((entry.regs[14], entry.spsr), (0x1004, Some(0x53)));
        assert_eq!(entry.regs[6], 0);
        assert_eq!((next.regs[6], next.regs[15], next.cpsr), (42, 0x1a, 0x1f2));
    }

    #[test]
    fn wide_thumb_fetch_across_page() {
        for engine in ["unicorn", "dynarmic"] {
            let mut b = fixture(engine, 0x1000, BX, TARGET - 1, IRQS_MASKED, 0);
            b.write_physical(TARGET - 2, &0xf000u16.to_le_bytes())
                .unwrap();
            b.run_for_instructions(2, 2).unwrap();
            let turn = snapshot(&b);
            assert_eq!(
                (turn.regs[15], turn.regs[14], turn.ifar),
                (12, TARGET + 2, TARGET)
            );
            assert_eq!(turn.entries.prefetch_abort, 1);
        }
    }

    #[test]
    fn owned_exclusive_defers_guest_fault() {
        for engine in ["unicorn", "dynarmic"] {
            let mut b = fixture(engine, PAGE_END, 0xe192_6f9f, TARGET, 0xd3, 0); // ldrex r6,[r2]
            b.run_for_instructions(2, 2).unwrap();
            assert_eq!(register(&b, 0, Register::Pc), TARGET);
            assert_eq!(b.armv7a_exception_entries(0).unwrap().prefetch_abort, 0);
            b.run_for_instructions(2, 2).unwrap();
            assert_eq!(register(&b, 0, Register::Pc), 0xc);
            assert_eq!(b.armv7a_exception_entries(0).unwrap().prefetch_abort, 1);
            assert_eq!((b.instruction_counts(), b.now()), (vec![4], 4));
        }
    }
}
