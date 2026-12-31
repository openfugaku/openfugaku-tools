//! Synthetic exact-turn benchmark. Build with --release --features dynarmic --example turn.
use fujimod_catalog_configuration::{RunCpuBackend, RunEngine};
use fujimod_emulator::board::{
    Board, InterruptMap, InterruptRegisters, armv7a,
    bus::{Bus, Mode},
    factory, memory,
};
use fujimod_emulator_cpu::{ExecutionPolicy, Model, Register, arm, timeline::Ratio};
use fujimod_emulator_devices::{Cx, Device, gic::InterruptController};
use fujimod_emulator_ip_arm::gicv2::Gic;
use fujimod_perf::EngineEndReason;
use sha2::{Digest, Sha256};

const CORES: usize = 4;
const QUANTUM: usize = 64;
const INSTRUCTIONS: u64 = 256_000_000;
const CODE: u64 = 0x1000;
const DATA: u64 = 0x2000;
const RAM: usize = 0x3000;
const SCRATCH: u64 = 0x21000;
const SHARED: u64 = DATA + 256 * CORES as u64;
const INTERFACE: u64 = 0x18000;
// An odd period moves the IRQ through different positions in the loop and turn.
const PERIOD: u64 = 65_537;

struct Timer(u64);

impl Device for Timer {
    fn name(&self) -> &'static str {
        "periodic"
    }
    fn read(&mut self, _: &mut Cx<'_>, _: u64, _: u8) -> u64 {
        0
    }
    fn write(&mut self, _: &mut Cx<'_>, _: u64, _: u8, _: u64) {}
    fn next_deadline(&self, _: u64) -> Option<u64> {
        Some(self.0)
    }
    fn advance(&mut self, cx: &mut Cx<'_>) {
        while self.0 <= cx.now() {
            cx.pulse_irq(32);
            self.0 += PERIOD;
        }
    }
    fn save(&self) -> serde_json::Value {
        self.0.into()
    }
}

// A register with no deadlines. Mix access times and values so the CPU
// and RAM digests depend on the order and timing of device callbacks.
#[derive(Default)]
struct Scratch {
    value: u32,
    reads: u64,
    writes: u64,
}

impl Device for Scratch {
    fn name(&self) -> &'static str {
        "scratch"
    }
    fn read(&mut self, cx: &mut Cx<'_>, _: u64, _: u8) -> u64 {
        self.reads += 1;
        u64::from(self.value ^ cx.now() as u32)
    }
    fn write(&mut self, cx: &mut Cx<'_>, _: u64, _: u8, value: u64) {
        self.writes += 1;
        self.value = self.value.rotate_left(5) ^ value as u32 ^ cx.now() as u32;
    }
    fn save(&self) -> serde_json::Value {
        serde_json::json!({"reads": self.reads, "writes": self.writes, "value": self.value})
    }
}

fn board(devices: bool) -> Result<Board, String> {
    let graph = factory::Graph {
        processors: (0..CORES)
            .map(|core| factory::Processor {
                model: Model::CortexA7,
                cpu_backend: RunCpuBackend::Dynarmic,
                released: true,
                parked_until_sgi: false,
                mprofile: None,
                rprofile: None,
                registers: vec![
                    (Register::Pc, CODE),
                    (Register::Pstate, 0x53), // Supervisor, IRQ enabled
                    (arm::CORE[0], DATA + 256 * core as u64),
                    (arm::CORE[4], INTERFACE),
                    (arm::CORE[7], core as u64 + 1),
                ],
            })
            .collect(),
        ram: vec![factory::Ram { base: 0, size: RAM }],
        mappings: (0..CORES)
            .map(|core| factory::MemoryMap {
                core,
                address: 0,
                physical: 0,
                size: RAM,
                permissions: 7,
            })
            .collect(),
        dma_mappings: vec![memory::BusMapping::ram(0, RAM)],
        peripherals: (0..CORES)
            .filter(|_| devices)
            .map(|core| factory::Peripheral {
                core,
                address: SCRATCH,
                physical: SCRATCH,
                size: 4,
            })
            .collect(),
        decoders: vec![],
        instructions_per_tick: Ratio::new(1, 1)?,
    };
    let mut gic = Gic::new(CORES, 64);
    gic.distributor(0, 0, 4, Some(1))?;
    gic.distributor(0, 0x104, 4, Some(1))?; // SPI 32 targets core 0
    for core in 0..CORES {
        gic.cpu_interface(core, 0, 4, Some(1))?;
        gic.cpu_interface(core, 4, 4, Some(0xff))?;
    }
    let interrupts = InterruptMap {
        gic: Box::new(gic),
        cores: CORES,
        registers: InterruptRegisters::GicV2 {
            distributor: 0x10000,
            cpu_interface: INTERFACE,
        },
    };
    let mut bus = Bus::new(Mode::Strict);
    bus.register(0x20000, 4, Box::new(Timer(PERIOD)))?;
    if devices {
        bus.register(SCRATCH, 4, Box::<Scratch>::default())?;
    }
    // The per-processor backend selects Dynarmic on the software board.
    let mut board = graph.build(
        factory::Options::new(RunEngine::Unicorn),
        bus,
        Some(interrupts),
    )?;
    board.set_execution_policy(ExecutionPolicy::Exact)?;
    for core in 0..CORES {
        board.configure_armv7a(
            core,
            armv7a::Config {
                mpidr: 0x8000_0000 | core as u32,
                configuration_base: 0xffff_0000,
                cycles_per_tick: 1,
                cache_sizes: None,
            },
        )?;
    }

    let load = |address, words: &[u32]| {
        let bytes: Vec<_> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        board.write_physical(address, &bytes)
    };
    load(
        0x18,
        &[
            0xe594_500c, // ldr r5, [r4, #12] (acknowledge)
            0xe286_6001, // add r6, r6, #1
            0xe584_5010, // str r5, [r4, #16] (end interrupt)
            0xe25e_f004, // subs pc, lr, #4
        ],
    )?;
    // Each core cycles through 64 words on the same shared RAM page.
    load(
        CODE,
        &[
            0xe790_2001, // loop: ldr r2, [r0, r1]
            0xe082_2007, // add r2, r2, r7
            0xe023_3382, // eor r3, r3, r2, lsl #7
            0xeb00_0006, // bl mix
            0xe780_2001, // str r2, [r0, r1]
            0xe281_1004, // add r1, r1, #4
            0xe201_10fc, // and r1, r1, #252
            0xe087_7003, // add r7, r7, r3
            0xe027_7627, // eor r7, r7, r7, lsr #12
            0xe287_7011, // add r7, r7, #17
            0xeaff_fff4, // b loop
            0xe083_3002, // mix: add r3, r3, r2
            0xe022_24e3, // eor r2, r2, r3, ror #9
            0xe082_2001, // add r2, r2, r1
            0xe023_3822, // eor r3, r3, r2, lsr #16
            0xe12f_ff1e, // bx lr
        ],
    )?;
    if devices {
        // Replace the back edge. Every 32 iterations, access the shared
        // register twice and contend for the word after the four arrays.
        load(CODE + 40, &[0xea00_0004])?; // b test
        load(
            CODE + 64,
            &[
                0xe311_007c, // test: tst r1, #124
                0x1aff_ffed, // bne loop
                0xe598_a000, // ldr r10, [r8]
                0xe027_700a, // eor r7, r7, r10
                0xe588_7000, // str r7, [r8]
                0xe199_bf9f, // ldrex r11, [r9]
                0xe28b_b001, // add r11, r11, #1
                0xe189_cf9b, // strex r12, r11, [r9]
                0xe087_700c, // add r7, r7, r12
                0xeaff_ffe5, // b loop
            ],
        )?;
        for core in 0..CORES {
            let cpu = board.cpu(core)?;
            cpu.write_register(arm::CORE[8], &(SCRATCH as u32).to_le_bytes())?;
            cpu.write_register(arm::CORE[9], &(SHARED as u32).to_le_bytes())?;
        }
    }
    Ok(board)
}

fn main() -> Result<(), String> {
    let devices = match std::env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [] => false,
        [flag] if flag == "--devices" => true,
        _ => return Err("usage: turn [--devices]".into()),
    };
    let mut board = board(devices)?;
    fujimod_perf::begin_guide("turn");
    board.run_for_instructions(INSTRUCTIONS, QUANTUM)?;
    let engines = fujimod_perf::end_guide().engines;
    let runs: u64 = engines.iter().map(|e| e.runs).sum();
    let budget = EngineEndReason::QuantumOrInstructionBudget.name();
    let limits: u64 = engines
        .iter()
        .filter_map(|e| e.end_reasons.get(budget))
        .sum();
    let counts = board.instruction_counts();
    assert_eq!(counts.iter().sum::<u64>(), INSTRUCTIONS);
    assert_eq!(
        engines.iter().map(|e| e.instructions).sum::<u64>(),
        INSTRUCTIONS
    );
    assert!(limits * 100 >= runs * 95);

    let mut registers = Sha256::new();
    for core in 0..CORES {
        // Include banked, vector and system registers in the digest.
        registers.update(board.cpu(core)?.state()?.architecture);
    }
    let irqs = board.armv7a_exception_entries(0)?.irq;
    assert!(irqs > 0);
    let mut ram = vec![0; 256 * CORES + 4 * usize::from(devices)];
    board.read_physical(DATA, &mut ram)?;
    assert!(
        ram.as_chunks::<256>()
            .0
            .iter()
            .all(|region| region.iter().any(|&b| b != 0))
    );
    if devices {
        let scratch = board.device_states("scratch")?;
        let successes = u32::from_le_bytes(ram[256 * CORES..].try_into().unwrap());
        assert!(successes > 0 && scratch[0]["reads"].as_u64().unwrap() > 0);
        println!("scratch={scratch} successful_strex={successes}");
    }
    println!(
        "instructions={INSTRUCTIONS} cores={counts:?} ticks={} runs={runs} budget_exits={limits} irqs={irqs}",
        board.now()
    );
    println!(
        "registers={:x} ram={:x}",
        registers.finalize(),
        Sha256::digest(ram)
    );
    Ok(())
}
