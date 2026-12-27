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
const DATA: u64 = 0x3000;
/// The shared interrupt the test device drives; it targets core 0.
const DEVICE_LINE: u32 = 32;
/// Supervisor mode with IRQs taken, and with IRQs masked.
const IRQS_ON: u32 = 0x53;
const IRQS_MASKED: u32 = 0xd3;
const QUANTUM: usize = 8;

const WFE: u32 = 0xe320_f002;
const WFI: u32 = 0xe320_f003;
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

#[derive(Clone, Copy)]
enum Drive {
    Pulse,
    Level(bool),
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
            }
        }
    }
    fn save(&self) -> Value {
        json!(self.0.len())
    }
}

struct Program<'a> {
    cpsr: u32,
    /// The value the program writes to the distributor.
    r1: u32,
    words: &'a [u32],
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
fn runs() -> Vec<(&'static str, u64)> {
    engines()
        .into_iter()
        .flat_map(|engine| [(engine, 1000), (engine, 1)])
        .collect()
}

/// Exact Cortex-A7 cores on a GICv2 whose interrupts are all enabled. Core n
/// starts at 0x1000 * (n + 1); all share the handler at the IRQ vector.
fn board(engine: &str, programs: &[Program], line: &[(u64, Drive)]) -> Board {
    let cores = programs.len();
    let processors: Vec<_> = programs
        .iter()
        .enumerate()
        .map(|(core, program)| {
            json!({
                "model":"cortex-a7", "cpu_backend":engine, "released":true,
                "mprofile":null, "rprofile":null,
                "registers":[
                    ["Pc",0x1000 * (core + 1)],["Pstate",program.cpsr],
                    [{"Arm32":{"R":0}},DISTRIBUTOR],[{"Arm32":{"R":1}},program.r1],
                    [{"Arm32":{"R":2}},DATA],[{"Arm32":{"R":4}},CPU_INTERFACE],
                    [{"Arm32":{"R":9}},5],[{"Arm32":{"R":11}},IRQS_ON]
                ]
            })
        })
        .collect();
    let graph: factory::Graph = serde_json::from_value(json!({
        "processors":processors,"ram":[{"base":0,"size":0x4000}],
        "mappings":(0..cores).map(|core|json!({"core":core,"address":0,"physical":0,"size":0x4000,"permissions":7})).collect::<Vec<_>>(),
        "dma_mappings":[{"address":0,"physical":0,"size":0x4000,"permissions":3}],
        "peripherals":[],"decoders":[],"instructions_per_tick":[1,1]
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
    let mut bus = Bus::new(Mode::Strict);
    bus.register(0x20000, 4, Box::new(Line(line.to_vec())))
        .unwrap();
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
    board
}

/// Run up to `total` board instructions, `step` per call, or until every core
/// waits with nothing left to wake it.
fn run_to(board: &mut Board, total: u64, step: u64) {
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

fn register(board: &Board, core: usize, register: Register) -> u64 {
    scalar(board.cpu(core).unwrap(), register).unwrap()
}

/// Everything the engines must agree on: the board's saved state (timeline,
/// instruction counts, waits, Event Registers, controller), each core's
/// registers and the shared data words.
fn everything(board: &Board) -> (Value, Vec<u64>, [u8; 8]) {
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
#[ignore = "Unicorn enters an IRQ at the end of the run that unmasks it, Dynarmic at the start of the next"]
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
#[ignore = "Unicorn enters an IRQ at the end of the slice that unmasks it, Dynarmic at the start of the next"]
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
#[ignore = "Unicorn runs the handler, which reads ID 1023; Dynarmic does not take the withdrawn IRQ"]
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
#[ignore = "Unicorn runs the handler, which reads ID 1023; Dynarmic does not take the withdrawn IRQ"]
fn an_irq_a_device_withdraws_at_the_deadline_that_ends_the_run_is_handled_the_same() {
    for unmask in UNMASK {
        assert_same_result(unmask_at_a_device_deadline(false, unmask));
    }
}
