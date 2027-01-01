//! Exact Cortex-A7 boundaries compared with one-instruction runs.
use super::*;

#[derive(Debug, PartialEq, Eq)]
struct State {
    regs: [u32; 16],
    cpsr: u32,
    spsr: u32,
    entries: armv7a::Entries,
    instructions: u64,
    memory: [u8; 16],
}

fn run(cpu: &Core, stepping: bool, budget: usize, data: u64) -> State {
    cpu.shared.full_steps_only.set(stepping);
    let mut begin = 0x1000;
    let mut instructions = 0;
    for _ in 0..if stepping { budget } else { 1 } {
        cpu.set_loop_window(true).unwrap();
        let exit = cpu
            .run(Run {
                begin,
                until: None,
                watchdog_us: 0,
                instructions: Some(if stepping { 1 } else { budget }),
            })
            .unwrap();
        assert!(matches!(exit, Exit::Stopped), "{exit:?}");
        assert!(!cpu.shared.single_blocks.get());
        instructions += cpu.instruction_progress().unwrap();
        if cpu.exception_entries().unwrap() != armv7a::Entries::default() {
            break;
        }
        begin = u64::from(cpu.reg(15));
    }
    let mut memory = [0; 16];
    cpu.read_memory(data, &mut memory).unwrap();
    State {
        regs: std::array::from_fn(|r| cpu.reg(r as u32)),
        cpsr: cpu.cpsr(),
        spsr: cpu.spsr().unwrap(),
        entries: cpu.exception_entries().unwrap(),
        instructions,
        memory,
    }
}

fn cp(crn: u32) -> arm::Coprocessor {
    arm::Coprocessor {
        cp: 15,
        crn,
        crm: 0,
        opc1: 0,
        opc2: 0,
        secure: 0,
        wide: false,
    }
}

fn enable_mmu(cpu: &dyn Cpu) {
    cpu.coprocessor(cp(2), Some(0x4000)).unwrap();
    cpu.coprocessor(cp(3), Some(1)).unwrap();
    cpu.coprocessor(cp(1), Some(0x0080_0001)).unwrap();
}

fn translated_turn(cpu: &dyn Cpu, begin: u64) -> [u64; 4] {
    cpu.set_loop_window(true).unwrap();
    let exit = cpu
        .run(Run {
            begin,
            until: None,
            watchdog_us: 0,
            instructions: Some(2),
        })
        .unwrap();
    assert!(matches!(exit, Exit::Stopped), "{exit:?}");
    let mut state = [0; 4];
    cpu.read_scalars(&[arm::CORE[0], Register::Pc, arm::CPSR], &mut state[..3])
        .unwrap();
    state[3] = cpu.instruction_progress().unwrap();
    state
}

fn unicorn_a7() -> fujimod_emulator_cpu_unicorn::aprofile::Core {
    use fujimod_emulator_cpu_unicorn::{Library, aprofile};
    let raw = Library::linked()
        .unwrap()
        .open(Model::CortexA7, 1 << 20)
        .unwrap();
    aprofile::Core::new(raw, Default::default()).unwrap()
}

#[test]
fn native_turn_after_restore_uses_the_saved_table() {
    let run = |cpu: &dyn Cpu| {
        cpu.set_execution_policy(ExecutionPolicy::Exact).unwrap();
        cpu.set_armv7a_owner_exclusives(true).unwrap();
        cpu.map_zeroed(0, 0x104000, 7).unwrap();
        cpu.write_register(arm::CPSR, &0xd3u32.to_le_bytes())
            .unwrap();
        cpu.write_memory(0x4000, &0x0000_0c02u32.to_le_bytes())
            .unwrap();
        cpu.write_memory(0x8000, &0x0010_0c02u32.to_le_bytes())
            .unwrap();
        // The two tables put different ADD loops at both virtual addresses.
        for (base, add) in [(0, 0xe280_0001u32), (0x100000, 0xe280_0002)] {
            for pc in [0x1000, 0x2000] {
                cpu.write_memory(
                    base + pc,
                    &[add, 0xeaff_fffd].map(u32::to_le_bytes).concat(),
                )
                .unwrap();
            }
        }
        enable_mmu(cpu);
        let first = translated_turn(cpu, 0x1000);
        let saved = cpu.snapshot(None).unwrap();
        cpu.coprocessor(cp(2), Some(0x8000)).unwrap();
        let second = translated_turn(cpu, 0x2000);
        cpu.restore(&*saved).unwrap();
        [first, second, translated_turn(cpu, first[1])]
    };
    let expected = run(&unicorn_a7());
    assert_eq!(expected.map(|s| s[0]), [1, 3, 2]);
    for (translate, native) in [(true, 6), (false, 0)] {
        let core = Core::new(Model::CortexA7).unwrap();
        core.shared.translate_only.set(translate);
        assert_eq!(run(&core), expected);
        assert_eq!(core.shared.native_entries.get(), native);
    }
}

#[test]
fn an_interpreted_store_can_remap_the_code_behind_it() {
    let run = |stepping: bool| {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.set_execution_policy(ExecutionPolicy::Exact).unwrap();
        cpu.set_armv7a_owner_exclusives(true).unwrap();
        cpu.map_zeroed(0, 0x104000, 7).unwrap();
        cpu.write_register(arm::CPSR, &0xd3u32.to_le_bytes())
            .unwrap();
        // Two section views of the first megabyte, and one small page whose
        // descriptor lies alone in the table at 0x8000.
        for (address, descriptor) in [
            (0x5000, 0x0c02u32),
            (0x6000, 0x0c02),
            (0x7000, 0x8001),
            (0x8004, 0x1032),
        ] {
            cpu.write_memory(address, &descriptor.to_le_bytes())
                .unwrap();
        }
        let store = 0xe582_1000u32; // str r1, [r2]
        let add = |value: u32| 0xe280_0000 | value; // add r0, r0, #value
        let code = [
            (0x1000, [store, add(1), add(1), add(1)]),
            (0x10_1000, [store, add(16), add(16), add(16)]),
            (0x2000, [store, add(0), add(0), 0xeaff_fffe]),
        ];
        for (address, words) in code {
            cpu.write_memory(address, &words.map(u32::to_le_bytes).concat())
                .unwrap();
        }
        enable_mmu(&cpu);
        let turn = |begin: u64, instructions| {
            cpu.set_loop_window(true).unwrap();
            cpu.run(Run {
                begin,
                until: None,
                watchdog_us: 0,
                instructions: Some(instructions),
            })
            .unwrap();
            u64::from(cpu.reg(15))
        };
        // Translated code admits the table's page for native stores.
        cpu.shared.translate_only.set(true);
        cpu.set_reg(2, 0x4000_8010);
        turn(0x8000_2000, 8);
        cpu.shared.translate_only.set(stepping);
        cpu.shared.full_steps_only.set(stepping);
        cpu.set_reg(1, 0x0010_1032);
        cpu.set_reg(2, 0x4000_8004);
        let native = cpu.shared.native_entries.get();
        if stepping {
            let mut pc = 0xc000_1000;
            for _ in 0..4 {
                pc = turn(pc, 1);
            }
        } else {
            turn(0xc000_1000, 4);
            assert_eq!(cpu.shared.native_entries.get(), native);
        }
        (cpu.reg(0), cpu.reg(15))
    };
    assert_eq!(run(true), (48, 0xc000_1010));
    assert_eq!(run(false), (48, 0xc000_1010));
}

#[test]
fn cached_entry_respects_user_execute_permissions() {
    let run = |cpu: &dyn Cpu, check_page: &dyn Fn(bool)| {
        cpu.set_execution_policy(ExecutionPolicy::Exact).unwrap();
        cpu.map_zeroed(0, 0x102000, 7).unwrap();
        cpu.write_register(arm::CPSR, &0xd3u32.to_le_bytes())
            .unwrap();
        // Domain zero is a client. Both modes can run the first section,
        // but AP=01 in the second allows only privileged instruction fetch.
        cpu.write_memory(0x4000, &0x0000_0c02u32.to_le_bytes())
            .unwrap();
        cpu.write_memory(0x4004, &0x0010_0402u32.to_le_bytes())
            .unwrap();
        let target = 0x101000;
        for (pc, branch) in [
            (0x1000, 0xea03_fffdu32),
            (target, 0xeaff_fffd),
            (0xc, 0xeaff_fffd),
        ] {
            cpu.write_memory(pc, &[0xe280_0001, branch].map(u32::to_le_bytes).concat())
                .unwrap();
        }
        enable_mmu(cpu);
        [0xd3u32, 0xd0].map(|cpsr| {
            cpu.write_register(arm::CPSR, &cpsr.to_le_bytes()).unwrap();
            let branch = translated_turn(cpu, 0x1000);
            check_page(cpsr == 0xd3);
            // Run the second turn wherever the first one left the core,
            // including the handler when the user fetch was refused.
            [branch, translated_turn(cpu, branch[1])]
        })
    };
    let reference = run(&unicorn_a7(), &|_| {});
    let compare = |read_word| {
        let core = Core::new(Model::CortexA7).unwrap();
        core.shared.read_entry_word.set(read_word);
        let turns = run(&core, &|privileged| {
            assert_eq!(core.shared.kept_fetch_word(0x101000).is_some(), privileged);
        });
        assert_eq!(core.shared.native_entries.get(), 8);
        turns
    };
    let cached = compare(false);
    let original = compare(true);
    assert_eq!(cached, original, "aligned shortcut versus reading the word");
    assert_eq!(reference[0][1], [2, 0x101000, 0xd3, 2]);
    assert_eq!(reference[1], [[3, 0xc, 0x1d7, 2], [4, 0xc, 0x1d7, 2]]);
    assert_eq!(
        cached, reference,
        "Dynarmic versus Unicorn, by mode and turn"
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Edge {
    Read,
    Write,
    RaiseIrq,
    Cpsie,
    CpsieBeforeLast,
    DataAbort,
    FetchAbort,
    Watched,
    FailedCondition,
    LoadMultiple,
    StoreMultiple,
}

struct Port<'a> {
    cpu: &'a Core,
    raise: bool,
    reads: Cell<u32>,
    writes: Cell<u32>,
    value: Cell<u64>,
}

unsafe fn read(_: u64, _: u32, data: *mut c_void) -> u64 {
    let port = unsafe { &*data.cast::<Port>() };
    port.reads.set(port.reads.get() + 1);
    port.value.get()
}

unsafe fn write(_: u64, _: u32, value: u64, data: *mut c_void) {
    let port = unsafe { &*data.cast::<Port>() };
    port.writes.set(port.writes.get() + 1);
    port.value.set(value);
    if port.raise {
        port.cpu.set_interrupt(Interrupt::Irq, true).unwrap();
    }
}

fn edge_run(edge: Edge, stepping: bool) -> State {
    use Edge::*;
    let cpu = Core::new(Model::CortexA7).unwrap();
    cpu.map_zeroed(0, 0x8000, 7).unwrap();
    let port = Port {
        cpu: &cpu,
        raise: edge == RaiseIrq,
        reads: Cell::new(0),
        writes: Cell::new(0),
        value: Cell::new(123),
    };
    let mut entries = Entries {
        cpu: &cpu,
        seen: vec![],
        stop_at: None,
    };
    // The port and observer live until after the last run.
    unsafe {
        cpu.map_mmio(
            0x9000,
            4096,
            Mmio {
                read,
                write,
                data: (&raw const port).cast_mut().cast(),
            },
        )
        .unwrap();
    }
    cpu.set_cpsr(if edge == RaiseIrq { 0x53 } else { 0xd3 })
        .unwrap();
    cpu.set_reg(1, 0x1004);
    cpu.set_reg(2, 0x9000);
    cpu.set_reg(3, 42);
    cpu.set_reg(4, 43);
    cpu.set_reg(5, 0x2000);
    cpu.write_memory(0x2000, &[1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
    // Some of these words would end the ordinary block. Select the tail
    // first, then rewrite the very next word as a branch to the test word.
    // Even if the code write ends the batch, at least two entries remain
    // so native execution can resume before the boundary.
    let word: u32 = match edge {
        Read => 0xe592_3000,             // ldr r3,[r2]
        Write | RaiseIrq => 0xe582_3000, // str r3,[r2]
        Cpsie | CpsieBeforeLast => {
            cpu.set_interrupt(Interrupt::Irq, true).unwrap();
            0xf108_0080
        }
        DataAbort | FetchAbort => {
            // Only the first MiB is translated. Fall off its last page
            // with one entry left, or load from the missing section.
            cpu.write_memory(0x4000, &0xc02u32.to_le_bytes()).unwrap();
            cpu.map_zeroed(0xff000, 4096, 7).unwrap();
            cpu.write_memory(0xffffc, &0xe283_3001u32.to_le_bytes())
                .unwrap();
            enable_mmu(&cpu);
            if edge == DataAbort {
                cpu.set_reg(2, 0x100000);
                0xe592_3000
            } else {
                cpu.set_reg(2, 0xffffc);
                0xe12f_ff12 // bx r2
            }
        }
        Watched => {
            unsafe {
                cpu.install_hook(Hook::Instruction {
                    callback: record_entry,
                    data: (&raw mut entries).cast(),
                    range: HookRange::Inclusive {
                        begin: 0x1100,
                        end: 0x1100,
                    },
                })
                .unwrap();
            }
            0xe283_3001 // add r3,r3,#1
        }
        FailedCondition => 0x0592_3000, // ldreq r3,[r2] with Z clear
        LoadMultiple => 0xe8b5_0018,    // ldmia r5!,{r3,r4}
        StoreMultiple => 0xe8a5_0018,   // stmia r5!,{r3,r4}
    };
    let budget = match edge {
        CpsieBeforeLast => 4,
        FetchAbort => 5,
        _ => 3,
    };
    let branch = 0xea00_003du32; // b 0x1100 from 0x1004
    cpu.set_reg(0, branch);
    cpu.write_memory(0x1100, &word.to_le_bytes()).unwrap();
    cpu.write_memory(0x1104, &0xe288_8001u32.to_le_bytes())
        .unwrap();
    let code = [
        0xe581_0000u32,
        0xe1a0_8008,
        0xe288_8001,
        0xe288_8001,
        0xe288_8001,
        0xe288_8001,
        0xeaff_fffe,
    ];
    cpu.write_memory(0x1000, &code.map(u32::to_le_bytes).concat())
        .unwrap();
    let state = run(&cpu, stepping, budget, 0x2000);
    assert_eq!(
        cpu.shared.single_block_tails.get(),
        u64::from(!stepping),
        "{edge:?}"
    );
    let mut rewritten = [0; 4];
    cpu.read_memory(0x1004, &mut rewritten).unwrap();
    assert_eq!(rewritten, branch.to_le_bytes());
    assert_eq!(port.reads.get(), u32::from(edge == Read));
    assert_eq!(
        port.writes.get(),
        u32::from(matches!(edge, Write | RaiseIrq))
    );
    assert_eq!(
        port.value.get(),
        if matches!(edge, Write | RaiseIrq) {
            42
        } else {
            123
        }
    );
    // A faulting load enters, but a refused fetch has no entry.
    let expected = match edge {
        FetchAbort => 4,
        _ => 3,
    };
    assert_eq!(
        state.instructions, expected,
        "{edge:?}, stepping={stepping}"
    );
    assert_eq!(cpu.reg(8), 0, "{edge:?}");
    match edge {
        Read => assert_eq!(cpu.reg(3), 123),
        Write => assert_eq!(cpu.reg(15), 0x1104),
        RaiseIrq | Cpsie | CpsieBeforeLast => {
            assert_eq!((cpu.reg(15), state.entries.irq), (0x18, 1))
        }
        DataAbort => assert_eq!((cpu.reg(15), state.entries.data_abort), (0x10, 1)),
        FetchAbort => assert_eq!((cpu.reg(15), state.entries.prefetch_abort), (0xc, 1)),
        Watched => {
            assert_eq!(entries.seen, [0x1100]);
            assert_eq!(cpu.reg(3), 43);
        }
        FailedCondition => assert_eq!(cpu.reg(3), 42),
        LoadMultiple => assert_eq!(
            (cpu.reg(5), cpu.reg(3), cpu.reg(4)),
            (0x2008, 0x04030201, 0x08070605)
        ),
        StoreMultiple => {
            assert_eq!(cpu.reg(5), 0x2008);
            assert_eq!(state.memory[..8], [42, 0, 0, 0, 43, 0, 0, 0]);
        }
    }
    state
}

#[test]
fn tail_edges_match_single_steps() {
    use Edge::*;
    for edge in [
        Read,
        Write,
        RaiseIrq,
        Cpsie,
        CpsieBeforeLast,
        DataAbort,
        FetchAbort,
        Watched,
        FailedCondition,
        LoadMultiple,
        StoreMultiple,
    ] {
        assert_eq!(edge_run(edge, false), edge_run(edge, true), "{edge:?}");
    }
}

#[test]
fn rewriting_a_cached_single_block_matches_steps() {
    let execute = |stepping| {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 0x2000, 7).unwrap();
        cpu.set_reg(1, 0x2000);
        // add r0,r0,#1; str r0,[r1]; mov r8,r8; b .
        let code = [0xe280_0001u32, 0xe581_0000, 0xe1a0_8008, 0xeaff_fffe];
        cpu.write_memory(0x1000, &code.map(u32::to_le_bytes).concat())
            .unwrap();
        let first = run(&cpu, stepping, 2, 0x2000);
        assert_eq!(first.regs[0], 1);
        cpu.write_memory(0x1000, &0xe280_0007u32.to_le_bytes())
            .unwrap();
        let second = run(&cpu, stepping, 2, 0x2000);
        assert_eq!(second.regs[0], 8);
        assert_eq!(second.memory[..4], 8u32.to_le_bytes());
        assert_eq!(
            cpu.shared.single_block_tails.get(),
            if stepping { 0 } else { 2 }
        );
        (first, second)
    };
    assert_eq!(execute(false), execute(true));
}

#[test]
fn seventeen_translation_contexts_match_steps_on_both_visits() {
    let execute = |stepping| {
        let cpu = Core::new(Model::CortexA7).unwrap();
        // Seventeen distinct first-level tables map VA 0 to different
        // sections. Each has a different ADD at the same virtual PC.
        cpu.map_zeroed(0x4000, 17 * 0x4000, 7).unwrap();
        for index in 0..17u32 {
            let section = index << 20;
            let table = u64::from(index + 1) * 0x4000;
            cpu.write_memory(table, &(section | 0xc02).to_le_bytes())
                .unwrap();
            let code = [
                0xe280_0000 | (index + 1),
                0xe581_0000,
                0xe1a0_8008,
                0xeaff_fffe,
            ];
            let page = u64::from(section) + 0x1000;
            cpu.map_zeroed(page, 4096, 7).unwrap();
            cpu.write_memory(page, &code.map(u32::to_le_bytes).concat())
                .unwrap();
        }
        enable_mmu(&cpu);
        cpu.set_reg(1, 0x1100);
        let mut states = Vec::new();
        let mut total = 0u32;
        for _ in 0..2 {
            for index in 0..17u32 {
                let table = u64::from(index + 1) * 0x4000;
                cpu.coprocessor(cp(2), Some(table)).unwrap();
                let state = run(&cpu, stepping, 2, (u64::from(index) << 20) + 0x1100);
                total += index + 1;
                assert_eq!(state.instructions, 2);
                assert_eq!(state.regs[0], total, "context {index}");
                assert_eq!(state.memory[..4], total.to_le_bytes());
                states.push(state);
            }
        }
        assert_eq!(
            cpu.shared.single_block_tails.get(),
            if stepping { 0 } else { 34 }
        );
        states
    };
    assert_eq!(execute(false), execute(true));
}
