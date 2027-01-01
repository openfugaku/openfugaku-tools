//! Poll proofs must inspect the instructions fetched through the guest MMU.
use super::*;
use fujimod_catalog_configuration::RunEngine;
use fujimod_emulator_devices::checkpoint::Checkpoint;
use fujimod_emulator_devices::{Cx, Device};

const CODE_VA: u64 = 0x10000;
const CODE_PA: u64 = 0x6000;
const DATA: u64 = 0x8000;
const DEVICE_VA: u64 = 0x50000;
const DEVICE_PA: u64 = 0x40000;
const NORMAL: u64 = 0x407;
const NOP: u32 = 0xd503_201f;
// ldr w0,[x1]; nop; nop; nop; mov w3,#0; b back to load.
const PURE: [u32; 6] = [0xb940_0020, NOP, NOP, NOP, 0x5280_0003, 0x17ff_fffb];
// The same register state at each device read, but a RAM counter advances.
const STORES: [u32; 6] = [
    0xb940_0020, // ldr w0,[x1]
    0xb940_0043, // ldr w3,[x2]
    0x1100_0463, // add w3,w3,#1
    0xb900_0043, // str w3,[x2]
    0x5280_0003, // mov w3,#0
    0x17ff_fffb, // b back to load
];

struct Status;
impl Device for Status {
    fn name(&self) -> &'static str {
        "poll-translation-status"
    }
    fn read(&mut self, _: &mut Cx<'_>, _: u64, _: u8) -> u64 {
        0
    }
    fn write(&mut self, _: &mut Cx<'_>, _: u64, _: u8, _: u64) {}
    fn poll_stable(&self, _: u64, _: u8) -> bool {
        true
    }
    fn checkpoint(&self) -> Result<Checkpoint, String> {
        Checkpoint::encode(self.name(), &())
    }
}

fn poll_keyframe(board: &Board) -> Vec<u8> {
    // Give both boards the same polling option for future runs.
    board.set_poll_loops(true).unwrap();
    board
        .checkpoint(None)
        .unwrap()
        .export()
        .unwrap()
        .to_bytes()
        .unwrap()
}

fn code(board: &Board, at: u64, words: &[u32]) {
    board
        .write_physical(
            at,
            &words
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect::<Vec<_>>(),
        )
        .unwrap();
}
fn leaf(board: &Board, va: u64, descriptor: u64) {
    board
        .write_physical(0x3000 + (va >> 12) * 8, &descriptor.to_le_bytes())
        .unwrap();
}
fn translated(program: &[u32], decoy: &[u32], enabled: bool) -> Board {
    translated_on_worker(program, decoy, enabled, false)
}
fn translated_on_worker(program: &[u32], decoy: &[u32], enabled: bool, worker: bool) -> Board {
    translated_with_spin(program, decoy, enabled, worker, None)
}
fn translated_with_spin(
    program: &[u32],
    decoy: &[u32],
    enabled: bool,
    worker: bool,
    handoff_spin: Option<std::time::Duration>,
) -> Board {
    let mut graph: factory::Graph = serde_json::from_value(json!({
        "processors":[{"model":"armv8a","registers":[],"released":true,"mprofile":null,"rprofile":null}],
        "ram":[{"base":0,"size":262144}],
        "mappings":[{"core":0,"address":0,"physical":0,"size":262144,"permissions":7}],
        "dma_mappings":[{"address":0,"physical":0,"size":262144,"permissions":3}],
        "decoders":[],
        "peripherals":[{"core":0,"address":DEVICE_PA,"physical":DEVICE_PA,"size":4}],
        "instructions_per_tick":[1,1]
    })).unwrap();
    if worker {
        graph.processors.push(factory::Processor {
            cpu_backend: Default::default(),
            model: Model::CortexM4,
            registers: vec![],
            released: false,
            parked_until_sgi: false,
            mprofile: Some(mprofile::Config {
                clock_hz: 1_000_000_000,
                board_ticks_per_second: 1_000_000_000,
                vector_base: 0,
            }),
            rprofile: None,
        });
        graph.mappings.push(factory::MemoryMap {
            core: 1,
            address: 0,
            physical: 0,
            size: 262144,
            permissions: 7,
        });
    }
    let mut bus = Bus::new(bus::Mode::Strict);
    bus.register(DEVICE_PA, 4, Box::new(Status)).unwrap();
    let mut options = factory::Options::new(RunEngine::Unicorn)
        .with_unicorn_workers(worker)
        .with_translation_cache_size_bytes(1 << 20);
    if let Some(spin) = handoff_spin {
        options = options.with_handoff_spin(spin);
    }
    let board = graph.build(options, bus, None).unwrap();
    assert_eq!(board.cpu(0).unwrap().features().asynchronous_runs, worker);
    board
        .write_physical(0x1000, &0x2003u64.to_le_bytes())
        .unwrap();
    board
        .write_physical(0x2000, &0x3003u64.to_le_bytes())
        .unwrap();
    leaf(&board, CODE_VA, CODE_PA | NORMAL);
    leaf(&board, DATA, DATA | NORMAL);
    leaf(&board, DEVICE_VA, DEVICE_PA | 0x403);
    code(&board, CODE_PA, program);
    code(&board, CODE_VA, decoy);
    for (name, value) in [
        ("MAIR_EL1", 0x4400),
        ("TTBR0_EL1", 0x1000),
        ("TCR_EL1", 0x20),
        ("SCTLR_EL1", 1),
    ] {
        board
            .write_register(
                0,
                Register::Arm64System(arm64::system_register(name).unwrap()),
                value,
            )
            .unwrap();
    }
    for (reg, value) in [
        (Register::Pstate, 0x3c5),
        (Register::Pc, CODE_VA),
        (Register::X(1), DEVICE_VA),
        (Register::X(2), DATA),
    ] {
        board.write_register(0, reg, value).unwrap();
    }
    board.set_poll_loops(enabled).unwrap();
    board
}

#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    registers: Vec<u64>,
    counts: Vec<u64>,
    ticks: u64,
    memory: [u8; 8],
}
fn outcome(board: &Board) -> Outcome {
    let mut memory = [0; 8];
    board.read_physical(DATA, &mut memory).unwrap();
    Outcome {
        registers: (0..31)
            .map(Register::X)
            .chain([Register::Pc, Register::Sp, Register::Pstate])
            .map(|r| board.read_register(0, r).unwrap())
            .collect(),
        counts: board.instruction_counts(),
        ticks: board.now(),
        memory,
    }
}

/// The handoff spin decides how the owner and the CPU workers wait for each
/// other, never what they compute.
#[test]
fn a_worker_board_runs_the_same_with_every_handoff_spin() {
    use std::time::Duration;
    let run = |spin: Option<Duration>| {
        let mut board = translated_with_spin(&STORES, &PURE, true, true, spin);
        assert_eq!(
            board.handoff_spin(),
            spin.unwrap_or(fujimod_emulator_cpu::DEFAULT_HANDOFF_SPIN)
        );
        board.run_until(600, 600).unwrap();
        outcome(&board)
    };
    let reference = run(None);
    assert_eq!(u64::from_le_bytes(reference.memory), 100);
    for micros in [0, 20, 5_000] {
        assert_eq!(run(Some(Duration::from_micros(micros))), reference);
    }
    // It may change while the board exists.
    let two_runs = |spin: Option<Duration>| {
        let mut board = translated_on_worker(&STORES, &PURE, true, true);
        board.run_until(300, 600).unwrap();
        if let Some(spin) = spin {
            board.set_handoff_spin(spin);
            assert_eq!(board.handoff_spin(), spin);
        }
        board.run_until(600, 600).unwrap();
        outcome(&board)
    };
    assert_eq!(two_runs(Some(Duration::ZERO)), two_runs(None));
}

#[test]
fn translated_poll_ignores_a_pure_physical_decoy_for_a_memory_writing_round() {
    let run = |enabled| {
        let mut board = translated(&STORES, &PURE, enabled);
        board.run_until(600, 600).unwrap();
        (outcome(&board), board.state.borrow().polls.reads[0])
    };
    let (reference, _) = run(false);
    assert_eq!(u64::from_le_bytes(reference.memory), 100);
    let (accelerated, skipped) = run(true);
    assert_eq!(accelerated, reference);
    assert_eq!(skipped, 0);
}

#[test]
fn translated_pure_poll_accelerates_despite_an_impure_physical_decoy() {
    let run = |enabled| {
        let mut board = translated(&PURE, &STORES, enabled);
        board.run_until(600, 600).unwrap();
        (outcome(&board), board.state.borrow().polls.reads[0])
    };
    let (reference, _) = run(false);
    let (accelerated, skipped) = run(true);
    assert_eq!(accelerated, reference);
    assert!(
        skipped > 80,
        "expected translated poll acceleration, skipped {skipped}"
    );
}

/// A round found to store stays refused without comparing registers again.
#[test]
fn a_refused_poll_round_is_not_compared_again() {
    let mut board = translated(&STORES, &PURE, true);
    board.run_until(600, 600).unwrap();
    let state = board.state.borrow();
    assert_eq!(state.polls.refused[0], 1);
    assert!(
        state.polls.compared[0] < 5,
        "compared {} of 100 rounds",
        state.polls.compared[0]
    );
}

#[test]
fn translated_poll_preserves_portable_keyframes() {
    for quantum in [31, 64] {
        let mut reference = translated(&PURE, &STORES, false);
        let mut accelerated = translated(&PURE, &STORES, true);
        for cut in [31, 95] {
            reference.set_poll_loops(false).unwrap();
            let before = accelerated.state.borrow().polls.reads[0];
            reference.run_until(cut, quantum).unwrap();
            accelerated.run_until(cut, quantum).unwrap();
            assert_eq!(reference.state.borrow().polls.reads[0], 0);
            assert!(accelerated.state.borrow().polls.reads[0] > before);
            assert!(
                poll_keyframe(&reference) == poll_keyframe(&accelerated),
                "quantum {quantum}, cut {cut}"
            );
        }
    }
}

#[test]
fn translated_poll_proof_refuses_an_execute_never_alternative() {
    // The taken CBZ path returns after four entries; the untaken path reaches
    // an execute-never page within the same proof. Its readable bytes cannot
    // authorize a fetch, even though the observed path never takes it.
    let program = [0xb940_0020, 0x3400_0060, 0x1400_03fe, NOP, NOP, 0x17ff_fffb];
    let run = |enabled| {
        let mut board = translated(&program, &program, enabled);
        leaf(&board, CODE_VA + 0x1000, 0x7000 | NORMAL | (1 << 53));
        code(&board, 0x7000, &[NOP]);
        code(&board, CODE_VA + 0x1000, &[NOP]);
        board.run_until(600, 600).unwrap();
        (outcome(&board), board.state.borrow().polls.reads[0])
    };
    let (reference, _) = run(false);
    let (accelerated, skipped) = run(true);
    assert_eq!(accelerated, reference);
    assert_eq!(
        skipped, 0,
        "unfetchable proof paths must refuse acceleration"
    );
}

#[test]
fn translated_poll_rechecks_replaced_code_and_page_mapping_between_runs() {
    for remap in [false, true] {
        let run = |enabled| {
            let mut board = translated(&PURE, &PURE, enabled);
            leaf(&board, 0xa000, 0xa000 | NORMAL);
            code(&board, 0xa000, &[0xd508_871f]); // TLBI VMALLE1
            board.run_until(600, 600).unwrap();
            let before = board.state.borrow().polls.reads[0];
            if remap {
                code(&board, 0x9000, &STORES);
                leaf(&board, CODE_VA, 0x9000 | NORMAL);
                // Execute architectural maintenance before re-entering the
                // remapped code, rather than relying on a raw host TTBR write.
                board.write_register(0, Register::Pc, 0xa000).unwrap();
                board.run_until(601, 600).unwrap();
                board.write_register(0, Register::Pc, CODE_VA).unwrap();
            } else {
                code(&board, CODE_PA, &STORES);
            }
            board.run_until(1200 + u64::from(remap), 600).unwrap();
            (
                outcome(&board),
                board.state.borrow().polls.reads[0] - before,
            )
        };
        let (reference, _) = run(false);
        assert_eq!(u64::from_le_bytes(reference.memory), 100);
        let (accelerated, skipped) = run(true);
        assert_eq!(accelerated, reference, "remap={remap}");
        assert_eq!(skipped, 0, "remap={remap}");
    }
}

#[test]
#[cfg(not(target_os = "emscripten"))]
fn translated_poll_worker_uses_the_same_fetch_proof() {
    for (program, decoy, pure) in [(&PURE, &STORES, true), (&STORES, &PURE, false)] {
        let run = |enabled| {
            let mut board = translated_on_worker(program, decoy, enabled, true);
            board.run_until(600, 600).unwrap();
            (outcome(&board), board.state.borrow().polls.reads[0])
        };
        let (reference, _) = run(false);
        let (accelerated, skipped) = run(true);
        assert_eq!(accelerated, reference);
        assert_eq!(skipped > 80, pure);
        if !pure {
            assert_eq!(skipped, 0);
        }
    }
}

#[test]
fn translated_a32_poll_proves_mapped_instructions_instead_of_the_physical_decoy() {
    use fujimod_emulator_cpu::arm;
    const VA: u64 = 0x101000;
    const PA: u64 = 0x1000;
    const IO: u64 = 0x8000000;
    // ldr r0,[r1]; ldr r3,[r2]; add r3,r3,#1; str r3,[r2];
    // mov r3,#0; b back to load. The decoy replaces memory effects with NOPs.
    const STORES32: [u32; 6] = [
        0xe591_0000,
        0xe592_3000,
        0xe283_3001,
        0xe582_3000,
        0xe3a0_3000,
        0xeaff_fff9,
    ];
    const PURE32: [u32; 6] = [
        0xe591_0000,
        0xe320_f000,
        0xe320_f000,
        0xe320_f000,
        0xe3a0_3000,
        0xeaff_fff9,
    ];
    for (program, decoy, pure) in [(&STORES32, &PURE32, false), (&PURE32, &STORES32, true)] {
        let run = |enabled| {
            let graph: factory::Graph = serde_json::from_value(json!({
                "processors":[{"model":"cortex-a7","registers":[],"released":true,"mprofile":null,"rprofile":null}],
                "ram":[{"base":0,"size":2097152}],
                "mappings":[{"core":0,"address":0,"physical":0,"size":2097152,"permissions":7}],
                "dma_mappings":[{"address":0,"physical":0,"size":2097152,"permissions":3}],
                "decoders":[],
                "peripherals":[{"core":0,"address":IO,"physical":IO,"size":4}],
                "instructions_per_tick":[1,1]
            })).unwrap();
            let mut bus = Bus::new(bus::Mode::Strict);
            bus.register(IO, 4, Box::new(Status)).unwrap();
            let mut board = graph
                .build(
                    factory::Options::new(RunEngine::Unicorn)
                        .with_translation_cache_size_bytes(1 << 20),
                    bus,
                    None,
                )
                .unwrap();
            board
                .configure_armv7a(
                    0,
                    armv7a::Config {
                        mpidr: 0x80000000,
                        configuration_base: 0xffff0000,
                        cycles_per_tick: 1,
                        cache_sizes: None,
                    },
                )
                .unwrap();
            code(&board, PA, program);
            code(&board, VA, decoy);
            code(&board, 0x4000, &[0xc0e, 0xc0e]); // VA 0 and 1 MiB share frame 0.
            code(&board, 0x4000 + 0x80 * 4, &[IO as u32 | 0xc02]);
            let cpu = board.cpu(0).unwrap();
            for (crn, opc2, value) in [(2, 2, 0), (2, 0, 0x4000), (3, 0, 1), (1, 0, 0x0080_0001)] {
                cpu.coprocessor(
                    arm::Coprocessor {
                        cp: 15,
                        opc1: 0,
                        crn,
                        crm: 0,
                        opc2,
                        secure: 0,
                        wide: false,
                    },
                    Some(value),
                )
                .unwrap();
            }
            for (reg, value) in [
                (arm::CPSR, 0xd3),
                (Register::Pc, VA),
                (arm::CORE[1], IO),
                (arm::CORE[2], DATA),
            ] {
                board.write_register(0, reg, value).unwrap();
            }
            board.set_poll_loops(enabled).unwrap();
            board.run_until(600, 600).unwrap();
            let registers: Vec<_> = arm::CORE
                .into_iter()
                .chain([arm::CPSR])
                .map(|r| board.read_register(0, r).unwrap())
                .collect();
            let mut memory = [0; 8];
            board.read_physical(DATA, &mut memory).unwrap();
            (
                (registers, board.instruction_counts(), board.now(), memory),
                board.state.borrow().polls.reads[0],
                poll_keyframe(&board),
            )
        };
        let (reference, _, off) = run(false);
        assert_eq!(u64::from_le_bytes(reference.3), if pure { 0 } else { 100 });
        let (accelerated, skipped, on) = run(true);
        assert_eq!(accelerated, reference);
        assert_eq!(skipped > 80, pure);
        assert!(off == on, "A32 checkpoint differs, pure={pure}");
        if !pure {
            assert_eq!(skipped, 0);
        }
    }
}
