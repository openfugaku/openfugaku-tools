use super::*;
use fujimod_catalog_configuration::RunCpuBackend;

const CORES: usize = 4;
const DEVICE: u64 = 0x1000_0000;
const QUANTUM: usize = 4;
const PREFIX: u64 = (CORES * QUANTUM) as u64;
const SUFFIX: u64 = 128;

fn graph(cpu_backend: RunCpuBackend, size: usize) -> Graph {
    Graph {
        processors: (0..CORES)
            .map(|core| Processor {
                model: Model::CortexA7,
                cpu_backend,
                released: true,
                parked_until_sgi: false,
                mprofile: None,
                rprofile: None,
                registers: vec![
                    (Register::Pc, 0x1000),
                    (Register::Pstate, 0xd3),
                    (arm::CORE[0], 10 + core as u64),
                    (arm::CORE[1], if core == 0 { DEVICE } else { 0x2000 }),
                    (arm::CORE[2], 0x4000 + core as u64 * 0x1000),
                    (arm::CORE[3], 0x8000 + core as u64 * 0x1000),
                ],
            })
            .collect(),
        ram: vec![Ram { base: 0, size }],
        mappings: (0..CORES)
            .map(|core| MemoryMap {
                core,
                address: 0,
                physical: 0,
                size,
                permissions: 7,
            })
            .collect(),
        dma_mappings: vec![BusMapping::ram(0, size)],
        peripherals: vec![Peripheral {
            core: 0,
            address: DEVICE,
            physical: DEVICE,
            size: 0x1000,
        }],
        decoders: vec![],
        instructions_per_tick: Ratio::new(1, 1).unwrap(),
    }
}

fn build(graph: Graph, options: Options) -> Board {
    let mut bus = bus::Bus::new(bus::Mode::Strict);
    bus.register(DEVICE, 4, Box::<PendingDma>::default())
        .unwrap();
    let mut board = graph
        .build(
            options.with_translation_cache_size_bytes(1 << 20),
            bus,
            None,
        )
        .unwrap();
    board.set_execution_policy(ExecutionPolicy::Exact).unwrap();
    for core in 0..CORES {
        if board.cpu(core).unwrap().model() != Model::CortexA7 {
            continue;
        }
        board
            .configure_armv7a(
                core,
                armv7a::Config {
                    mpidr: 0x8000_0000 | core as u32,
                    configuration_base: 0xffff_0000,
                    cycles_per_tick: 1,
                    cache_sizes: None,
                },
            )
            .unwrap();
    }
    board
}

fn machine(cpu_backend: RunCpuBackend, size: usize) -> Board {
    let board = build(graph(cpu_backend, size), Options::new(RunEngine::Unicorn));
    let code = [
        0xe581_0000u32, // str r0, [r1] (core 0 schedules DMA)
        0xe582_0000,    // str r0, [r2]
        0xe592_4000,    // ldr r4, [r2]
        0xe593_5000,    // ldr r5, [r3] (read before the first store)
        // One quantum per core ends here.
        0xe284_4001, // add r4, r4, #1
        0xe582_4000, // str r4, [r2] (overwrite)
        0xe583_4000, // str r4, [r3] (new page)
        0xeaff_fffb, // b .-12
    ];
    board
        .write_physical(0x1000, &code.map(u32::to_le_bytes).concat())
        .unwrap();
    board
}

fn word(board: &Board, address: u64) -> u32 {
    let mut bytes = [0; 4];
    board.read_physical(address, &mut bytes).unwrap();
    u32::from_le_bytes(bytes)
}

#[test]
fn restores_every_core_ram_and_pending_dma() {
    for backend in [RunCpuBackend::Unicorn, RunCpuBackend::Dynarmic] {
        if backend == RunCpuBackend::Dynarmic && !dynarmic_available() {
            continue;
        }
        let new_board = || machine(backend, 0x10000);
        let mut reference = new_board();
        reference
            .run_for_instructions(PREFIX + SUFFIX, QUANTUM)
            .unwrap();
        let expected = reference.complete_state().unwrap();
        let mut board = new_board();
        board.run_for_instructions(PREFIX, QUANTUM).unwrap();
        assert_eq!(board.instruction_counts(), vec![4; CORES]);
        assert!(
            board
                .inspect_device::<PendingDma, _>(0, |dma| Ok(dma.due.is_some()))
                .unwrap()
        );
        // Capture before complete_state's independent full RAM scan.
        let saved = board.checkpoint(None).unwrap();
        let before = board.complete_state().unwrap();
        assert_eq!(saved.memory.diff(&before.memory), None);
        assert_eq!(word(&board, 0x4000), 10);
        assert_eq!(word(&board, 0x8000), 0);
        // Exercise restore directly, with no intervening full scan.
        board.run_for_instructions(SUFFIX, QUANTUM).unwrap();
        assert_eq!(word(&board, 0x3000), 10);
        assert_eq!(word(&board, 0x4000), 18);
        assert_eq!(word(&board, 0x8000), 18);
        assert_eq!(word(&board, 0xf000), 0);
        board.restore_keyframe(&saved).unwrap();
        assert_eq!(board.complete_state().unwrap(), before);
        for _ in 0..3 {
            board.run_for_instructions(SUFFIX, QUANTUM).unwrap();
            assert_eq!(board.instruction_counts(), reference.instruction_counts());
            assert_eq!(board.now(), reference.now());
            assert_eq!(board.complete_state().unwrap(), expected);
            board.restore_keyframe(&saved).unwrap();
            assert_eq!(board.complete_state().unwrap(), before);
        }
        // Inspecting a running scenario between two stores must not lose
        // later inline writes through already writable translations.
        board.run_for_instructions(SUFFIX / 2, QUANTUM).unwrap();
        board.complete_state().unwrap();
        board.run_for_instructions(SUFFIX / 2, QUANTUM).unwrap();
        let later = board.checkpoint(Some(&saved)).unwrap();
        assert_eq!(later.memory.diff(&expected.memory), None, "{backend:?}");
    }
}

fn store_machine() -> Board {
    let mut graph = graph(RunCpuBackend::Dynarmic, 0x10000);
    graph.mappings.push(MemoryMap {
        core: 0,
        address: 0x10000,
        physical: 0x8000,
        size: 0x1000,
        permissions: 3,
    });
    graph.processors[3] = Processor {
        model: Model::CortexM4,
        cpu_backend: RunCpuBackend::Dynarmic,
        released: true,
        parked_until_sgi: false,
        registers: vec![],
        mprofile: Some(mprofile::Config {
            clock_hz: 1_000_000,
            board_ticks_per_second: 1_000_000,
            vector_base: 0,
        }),
        rprofile: None,
    };
    let board = build(graph, Options::new(RunEngine::Unicorn));
    for core in 1..3 {
        board
            .write_register(core, Register::Pc, 0x1000 + 0x100 * core as u64)
            .unwrap();
    }
    // Each core executes four instructions before capture. Each store below
    // then targets a separate clean page, so none can mask a missed mark.
    let exclusive = [
        0xe3a0_4801u32, // mov r4, #0x10000 (alias of r3's page)
        0xe593_5000,    // ldr r5, [r3]
        0xe592_6000,    // ldr r6, [r2]
        0xe280_0001,    // add r0, r0, #1
        0xe192_6f9f,    // ldrex r6, [r2]
        0xe286_6001,    // add r6, r6, #1
        0xe182_7f96,    // strex r7, r6, [r2]
        0xe584_0000,    // str r0, [r4]
        0xe593_5000,    // ldr r5, [r3] through the original mapping
        0xeaff_fff9,    // b 0x1010
    ];
    let patch = [
        0xe3a0_4001u32, // mov r4, #1
        0xe3a0_5c11,    // mov r5, #0x1100
        0xe59f_600c,    // ldr r6, [pc, #12]
        0xe592_7000,    // ldr r7, [r2]
        0xe882_0011,    // stmia r2, {r0,r4}
        0xe585_6000,    // str r6, [r5] replaces the first instruction
        0xeaff_fff8,    // b 0x1100
        0xe3a0_4002,    // mov r4, #2
    ];
    let enter_thumb = [
        0xe592_5000u32, // ldr r5, [r2]
        0xe280_0001,    // add r0, r0, #1
        0xe28f_4001,    // add r4, pc, #1
        0xe12f_ff14,    // bx r4
    ];
    let thumb = [
        0x6010u16, // str r0, [r2]
        0x3001,    // adds r0, #1
        0xe7fc,    // b 0x1210
    ];
    let push = [
        0x2013u16, // movs r0, #19
        0x211d,    // movs r1, #29
        0x9a00,    // ldr r2, [sp]
        0xbf00,    // nop
        0xb403,    // push {r0,r1}
        0x3001,    // adds r0, #1
        0xe7fc,    // b 0x1308
    ];
    for (address, bytes) in [
        (0, [0xc100u32, 0x1301].map(u32::to_le_bytes).concat()),
        (0x1000, exclusive.map(u32::to_le_bytes).concat()),
        (0x1100, patch.map(u32::to_le_bytes).concat()),
        (0x1200, enter_thumb.map(u32::to_le_bytes).concat()),
        (0x1210, thumb.map(u16::to_le_bytes).concat()),
        (0x1300, push.map(u16::to_le_bytes).concat()),
    ] {
        board.write_physical(address, &bytes).unwrap();
    }
    board
}

#[test]
fn replays_first_strex_alias_stm_code_patch_and_thumb_stores() {
    if !dynarmic_available() {
        return;
    }
    let mut reference = store_machine();
    reference.run_for_instructions(3 * PREFIX, QUANTUM).unwrap();
    let expected = reference.complete_state().unwrap();
    assert_eq!(reference.instruction_counts(), [12; CORES]);
    assert_eq!(word(&reference, 0x4000), 1);
    assert_eq!(word(&reference, 0x8000), 11);
    assert_eq!(reference.read_register(0, arm::CORE[5]).unwrap(), 11);
    assert_eq!(word(&reference, 0x5000), 11);
    assert_eq!(word(&reference, 0x5004), 2);
    assert_eq!(word(&reference, 0x1100), 0xe3a0_4002);
    assert_eq!(word(&reference, 0x6000), 15);
    assert_eq!(word(&reference, 0xc0f8), 19);
    assert_eq!(word(&reference, 0xc0fc), 29);

    let mut board = store_machine();
    board.run_for_instructions(PREFIX, QUANTUM).unwrap();
    let older = board.checkpoint(None).unwrap();
    let before = board.complete_state().unwrap();
    assert_eq!(older.memory.diff(&before.memory), None);
    board.run_for_instructions(2 * PREFIX, QUANTUM).unwrap();
    let newer = board.checkpoint(Some(&older)).unwrap();
    assert_eq!(newer.memory.diff(&expected.memory), None);
    assert_eq!(board.complete_state().unwrap(), expected);

    // The newer capture cleared all marks. Restoring the older image must
    // still undo every changed page, including the translated instruction.
    board.restore_keyframe(&older).unwrap();
    assert_eq!(board.complete_state().unwrap(), before);
    board.run_for_instructions(2 * PREFIX, QUANTUM).unwrap();
    let replay = board.checkpoint(Some(&older)).unwrap();
    assert_eq!(replay.memory.diff(&expected.memory), None);
    assert_eq!(board.complete_state().unwrap(), expected);
    board.restore_keyframe(&older).unwrap();
    board.restore_keyframe(&newer).unwrap();
    assert_eq!(board.complete_state().unwrap(), expected);
    reference.run_for_instructions(SUFFIX, QUANTUM).unwrap();
    board.run_for_instructions(SUFFIX, QUANTUM).unwrap();
    assert_eq!(board.instruction_counts(), reference.instruction_counts());
    assert_eq!(board.now(), reference.now());
    assert_eq!(
        board.complete_state().unwrap(),
        reference.complete_state().unwrap()
    );
}

#[test]
fn replays_fill_and_copy_in_parallel_windows() {
    if !dynarmic_available() {
        return;
    }
    let machine = || {
        let mut graph = graph(RunCpuBackend::Dynarmic, 0x10000);
        // Each worker writes its own page. The copy sources are read-only
        // throughout the run so host interleaving cannot affect the result.
        for (core, processor) in graph.processors.iter_mut().enumerate() {
            let destination = 0x4000 + core as u64 * 0x1000;
            processor.registers = if core < 2 {
                vec![
                    (Register::Pc, 0x1000),
                    (arm::CORE[0], destination),
                    (arm::CORE[1], 17),
                    (arm::CORE[2], 32),
                ]
            } else {
                vec![
                    (Register::Pc, 0x1100),
                    (arm::CORE[0], 0x3000),
                    (arm::CORE[1], destination),
                    (arm::CORE[4], 24),
                ]
            };
        }
        let board = build(
            graph,
            Options::new(RunEngine::Unicorn)
                .with_parallel_windows(48)
                .unwrap(),
        );
        let fill = [
            0xe480_1004u32, // str r1, [r0], #4
            0xe252_2001,    // subs r2, r2, #1
            0x1aff_fffc,    // bne 0x1000
            0xeaff_fffe,    // b .
        ];
        let copy = [
            0xe0c0_20d8u32, // ldrd r2, r3, [r0], #8
            0xe0c1_20f8,    // strd r2, r3, [r1], #8
            0xe254_4001,    // subs r4, r4, #1
            0x1aff_fffb,    // bne 0x1100
            0xeaff_fffe,    // b .
        ];
        board
            .write_physical(0x1000, &fill.map(u32::to_le_bytes).concat())
            .unwrap();
        board
            .write_physical(0x1100, &copy.map(u32::to_le_bytes).concat())
            .unwrap();
        board.write_physical(0x3000, &[0x5a; 192]).unwrap();
        board
    };
    let run = |board: &mut Board| {
        board
            .set_execution_policy(ExecutionPolicy::Interactive)
            .unwrap();
        board.run_until(144, QUANTUM).unwrap();
        // A7 snapshots require board-owned exclusives. An Exact slice
        // restores that ownership after all four loops have stopped writing.
        board.set_execution_policy(ExecutionPolicy::Exact).unwrap();
        board.run_for_instructions(PREFIX, QUANTUM).unwrap();
    };
    let mut reference = machine();
    run(&mut reference);
    assert_eq!(reference.interactive_window_count(), 3);
    for base in [0x4000, 0x5000] {
        assert_eq!(word(&reference, base + 124), 17);
    }
    for base in [0x6000, 0x7000] {
        assert_eq!(word(&reference, base + 188), 0x5a5a_5a5a);
    }
    let expected = reference.complete_state().unwrap();
    let mut board = machine();
    let saved = board.checkpoint(None).unwrap();
    let before = board.complete_state().unwrap();
    for _ in 0..2 {
        run(&mut board);
        let later = board.checkpoint(Some(&saved)).unwrap();
        assert_eq!(later.memory.diff(&expected.memory), None);
        assert_eq!(board.instruction_counts(), reference.instruction_counts());
        assert_eq!(board.now(), reference.now());
        assert_eq!(board.complete_state().unwrap(), expected);
        board.restore_keyframe(&saved).unwrap();
        assert_eq!(board.complete_state().unwrap(), before);
    }
}

#[cfg(all(feature = "dynarmic", any(target_os = "macos", target_os = "linux")))]
mod residency {
    use super::*;

    // mincore sees populated mappings even when a Linux read fault maps a
    // shared zero page that contributes nothing to process RSS.
    fn resident_bytes(board: &Board) -> usize {
        let backing = &board.physical_memory.regions()[0].1;
        let page = usize::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).unwrap();
        let mut flags = vec![0u8; backing.len().div_ceil(page)];
        // The board retains this flat mapping, and the vector has one byte
        // for every host page in it.
        let result = unsafe {
            libc::mincore(
                backing.as_ptr().cast(),
                backing.len(),
                flags.as_mut_ptr().cast(),
            )
        };
        assert_eq!(result, 0, "{}", std::io::Error::last_os_error());
        flags.iter().filter(|&&flag| flag & 1 != 0).count() * page
    }

    fn peak_bytes() -> u64 {
        let mut usage = unsafe { std::mem::zeroed() };
        assert_eq!(unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) }, 0);
        usage.ru_maxrss as u64 * if cfg!(target_os = "linux") { 1024 } else { 1 }
    }

    fn exercise(keyframe: bool) {
        let mut board = machine(RunCpuBackend::Dynarmic, 128 << 20);
        board.run_for_instructions(PREFIX, QUANTUM).unwrap();
        let before = resident_bytes(&board);
        let saved = keyframe.then(|| board.checkpoint(None).unwrap());
        let captured = resident_bytes(&board);
        for _ in 0..16 {
            board.run_for_instructions(SUFFIX, QUANTUM).unwrap();
            if let Some(saved) = &saved {
                board.restore_keyframe(saved).unwrap();
            }
        }
        let after = resident_bytes(&board);
        eprintln!(
            "RAM resident bytes {before} -> {captured} -> {after}, peak RSS {} bytes",
            peak_bytes()
        );
        // Allow for host page clustering around the program and DMA data.
        assert!(before < 16 << 20);
        assert!(captured.max(after) <= before + (4 << 20));
    }

    #[test]
    fn sparse_keyframe_keeps_untouched_ram_nonresident() {
        exercise(true);
    }

    #[test]
    #[ignore = "peak RSS control, run separately from the keyframe test"]
    fn sparse_board_without_keyframe() {
        exercise(false);
    }
}
