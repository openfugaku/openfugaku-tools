use super::*;
fn cpu() -> Core {
    let raw = crate::test_support::library()
        .open(Model::ArmV8A, 1 << 20)
        .unwrap();
    let cpu = Core::new(raw, Memory::default()).unwrap();
    cpu.map_zeroed(0x1000, 0x4000, 7).unwrap();
    cpu.write_register(Register::Pstate, &0x3cdu64.to_le_bytes())
        .unwrap();
    cpu
}
fn value(cpu: &dyn Cpu, r: Register) -> u64 {
    let mut b = [0; 8];
    cpu.read_register(r, &mut b).unwrap();
    u64::from_le_bytes(b)
}
fn code(cpu: &Core, words: &[u32]) {
    cpu.write_memory(
        0x1000,
        &words
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect::<Vec<_>>(),
    )
    .unwrap()
}
fn run(cpu: &Core, begin: u64, budget: usize) -> Exit {
    cpu.run(Run {
        begin,
        until: None,
        instructions: Some(budget),
        watchdog_us: 0,
    })
    .unwrap()
}
#[test]
fn interactive_policy_is_forwarded_and_keeps_exact_instruction_limits() {
    let cpu = cpu();
    cpu.set_execution_policy(ExecutionPolicy::Interactive)
        .unwrap();
    code(&cpu, &[0x91000400, 0x17ffffff]);
    assert!(matches!(run(&cpu, 0x1000, 1), Exit::Stopped));
    assert_eq!(cpu.instruction_progress(), Some(1));
    assert_eq!(value(&cpu, Register::X(0)), 1);
}
#[test]
fn every_budget_boundary_matches_instruction_entries() {
    let cpu = cpu();
    code(
        &cpu,
        &[0x91000400, 0x91000400, 0x91000400, 0x91000400, 0x17fffffc],
    );
    for n in 0..83 {
        cpu.write_register(Register::Pc, &0x1000u64.to_le_bytes())
            .unwrap();
        cpu.write_register(Register::X(0), &0u64.to_le_bytes())
            .unwrap();
        run(&cpu, 0x1000, n);
        assert_eq!(cpu.instruction_progress(), Some(n as u64));
        assert_eq!(value(&cpu, Register::Pc), 0x1000 + (n % 5) as u64 * 4);
        assert_eq!(value(&cpu, Register::X(0)), (n - n / 5) as u64);
    }
}
#[test]
fn framework_exit_precedes_entry_and_preserves_exact_budget() {
    let cpu = cpu();
    code(&cpu, &[0x91000400, 0x91000400, 0xd53be040, 0x91000400]); // MRS x0,CNTVCT_EL0
    assert!(matches!(run(&cpu, 0x1000, 2), Exit::Stopped));
    assert_eq!(cpu.instruction_progress(), Some(2));
    assert!(matches!(
        run(&cpu, 0x1000, 3),
        Exit::BeforeInstruction(0xd53be040)
    ));
    assert_eq!(cpu.instruction_progress(), Some(2));
    assert_eq!(value(&cpu, Register::Pc), 0x1008);
}

struct Device<'a> {
    cpu: &'a Core,
    reads: Vec<u64>,
    writes: Vec<u64>,
    tighten: bool,
}
unsafe fn read(_: u64, _: u32, data: *mut c_void) -> u64 {
    let d = unsafe { &mut *data.cast::<Device<'_>>() };
    d.reads.push(d.cpu.instruction_progress().unwrap());
    if d.tighten {
        d.cpu.tighten_instruction_limit(3).unwrap();
    }
    42
}
unsafe fn write(_: u64, _: u32, _: u64, data: *mut c_void) {
    let d = unsafe { &mut *data.cast::<Device<'_>>() };
    d.writes.push(d.cpu.instruction_progress().unwrap());
}
#[test]
fn mmio_entries_and_tightened_deadlines_are_exact() {
    for tighten in [false, true] {
        let cpu = cpu();
        code(
            &cpu,
            &[
                0x91000442, 0x91000442, 0xb9400020, 0x91000442, 0xb9000020, 0x91000442, 0x14000000,
            ],
        );
        cpu.write_register(Register::X(1), &0x8000u64.to_le_bytes())
            .unwrap();
        let mut d = Device {
            cpu: &cpu,
            reads: vec![],
            writes: vec![],
            tighten,
        };
        unsafe {
            cpu.map_mmio(
                0x8000,
                0x1000,
                Mmio {
                    read,
                    write,
                    data: (&mut d as *mut Device<'_>).cast(),
                },
            )
            .unwrap()
        }
        run(&cpu, 0x1000, 6);
        assert_eq!(d.reads, [3]);
        assert_eq!(value(&cpu, Register::X(0)), 42);
        assert_eq!(d.writes, if tighten { vec![] } else { vec![5] });
        assert_eq!(
            cpu.instruction_progress(),
            Some(if tighten { 3 } else { 6 })
        );
        assert_eq!(
            value(&cpu, Register::Pc),
            if tighten { 0x100c } else { 0x1018 }
        );
    }
}
struct HighAddressDevice {
    reads: Vec<(u64, u32)>,
}
unsafe fn high_address_read(offset: u64, size: u32, data: *mut c_void) -> u64 {
    let device = unsafe { &mut *data.cast::<HighAddressDevice>() };
    device.reads.push((offset, size));
    0x1234_5678
}
unsafe fn high_address_write(_: u64, _: u32, _: u64, _: *mut c_void) {}

#[test]
fn exclusive_translation_abort_reaches_el1_without_completing_the_load() {
    let cpu = cpu();
    let sys = |n| Register::Arm64System(arm::SystemRegister::from_encoding(n));
    let set = |reg, n: u64| cpu.write_register(reg, &n.to_le_bytes()).unwrap();
    code(&cpu, &[0x885f7c26, 0xd503207f]); // LDXR W6, [X1]; WFI
    cpu.write_memory(0x3000, &0x609u64.to_le_bytes()).unwrap();
    set(Register::Pstate, 0x3c5);
    set(sys(0xc600), 0x2000);
    set(sys(0xc100), 0x3000);
    set(sys(0xc102), 0x1a59c251c); // 36-bit VA, only first GiB mapped.
    set(sys(0xc510), 0xff4404);
    set(sys(0xc080), 0x30d00801);
    set(Register::X(1), 0x4000_0000);
    set(Register::X(6), 91);
    run(&cpu, 0x1000, 2);
    assert_eq!(value(&cpu, Register::Pc), 0x2200);
    assert_eq!(value(&cpu, sys(0xc201)), 0x1000);
    assert_eq!(value(&cpu, sys(0xc300)), 0x4000_0000);
    assert_eq!(value(&cpu, sys(0xc290)), 0x96000005);
    assert_eq!(value(&cpu, Register::X(6)), 91);
}
#[test]
fn x100vi_el1_mmio_read_uses_scr_rw_and_reaches_callback() {
    let raw = crate::test_support::library()
        .open(Model::ArmV8A, 1 << 20)
        .unwrap();
    let cpu = Core::new(raw, Memory::default()).unwrap();
    cpu.map_zeroed(0, 0x68000000, 7).unwrap(); // X100VI DRAM extent.
    let system_value = |encoding| {
        value(
            &cpu,
            Register::Arm64System(arm::SystemRegister::from_encoding(encoding)),
        )
    };
    assert_eq!(system_value(0xf088) & 0x400, 0x400);
    assert_eq!(system_value(0xe088) & 0x8000_0000, 0x8000_0000);
    cpu.write_register(Register::Pstate, &0x3c4u64.to_le_bytes())
        .unwrap();
    let system = |encoding: u16, value: u64| {
        cpu.write_register(
            Register::Arm64System(arm::SystemRegister::from_encoding(encoding)),
            &value.to_le_bytes(),
        )
        .unwrap();
    };
    cpu.write_memory(0x108000, &0x609u64.to_le_bytes()).unwrap();
    cpu.write_memory(0x108018, &0x109003u64.to_le_bytes())
        .unwrap();
    cpu.write_memory(
        0x109000 + 0x1d0 * 8,
        &0x0010_0000_fa00_0601u64.to_le_bytes(),
    )
    .unwrap();
    system(0xc100, 0x108000); // TTBR0_EL1.
    system(0xc102, 0x1a59c251c); // 36-bit VA, 4 KiB granule.
    system(0xc510, 0xff4404); // MAIR_EL1.
    system(0xc080, 0x30d00801); // SCTLR_EL1 at the observed failure.
    // LDR W0, [X0] from the observed boot stop.
    cpu.write_memory(0x9ed88, &0xb9400000u32.to_le_bytes())
        .unwrap();
    cpu.write_register(Register::X(0), &0xfa090400u64.to_le_bytes())
        .unwrap();
    let mut device = HighAddressDevice { reads: vec![] };
    unsafe {
        cpu.map_mmio(
            0xfa000000,
            0x100000,
            Mmio {
                read: high_address_read,
                write: high_address_write,
                data: (&mut device as *mut HighAddressDevice).cast(),
            },
        )
        .unwrap()
    }
    assert_eq!(cpu.translate(0xfa090400, Access::Read).unwrap(), 0xfa090400);
    run(&cpu, 0x9ed88, 1);
    assert_eq!(device.reads, [(0x90400, 4)]);
    assert_eq!(value(&cpu, Register::X(0)), 0x1234_5678);
}
unsafe fn intercept(_: u64, _: u32, data: *mut c_void) {
    unsafe { &*data.cast::<Core>() }
        .stop_before_instruction()
        .unwrap();
}
#[test]
fn observer_intercepts_before_entry_and_effect() {
    let cpu = cpu();
    code(&cpu, &[0x91000400, 0x91000400, 0x91000400]);
    unsafe {
        cpu.install_hook(Hook::Instruction {
            range: HookRange::Inclusive {
                begin: 0x1004,
                end: 0x1004,
            },
            callback: intercept,
            data: (&cpu as *const Core).cast_mut().cast(),
        })
        .unwrap();
    }
    run(&cpu, 0x1000, 3);
    assert_eq!(cpu.instruction_progress(), Some(1));
    assert_eq!(value(&cpu, Register::X(0)), 1);
    assert_eq!(value(&cpu, Register::Pc), 0x1004);
}
#[test]
fn irq_unmask_stops_before_the_following_instruction() {
    let cpu = cpu();
    code(&cpu, &[0xd50342ff, 0x91000400]); // DAIFClr #2; ADD x0,x0,#1.
    let sys = |n| Register::Arm64System(arm::SystemRegister::from_encoding(n));
    cpu.write_register(sys(0xf088), &0x400u64.to_le_bytes())
        .unwrap();
    cpu.write_register(Register::Pstate, &0x3c5u64.to_le_bytes())
        .unwrap();
    cpu.write_register(sys(0xc600), &0x2000u64.to_le_bytes())
        .unwrap();
    cpu.set_interrupt(Interrupt::Irq, true).unwrap();
    run(&cpu, 0x1000, 2);
    assert_eq!(cpu.instruction_progress(), Some(1));
    assert_eq!(value(&cpu, Register::Pc), 0x2280);
    assert_eq!(value(&cpu, sys(0xc201)), 0x1004);
    assert_eq!(value(&cpu, Register::X(0)), 0);
}
#[test]
fn host_code_write_invalidates_every_core_sharing_backing() {
    use fujimod_emulator_cpu::memory::Backing;
    let memory = Memory::default();
    let backing = Backing::aligned_zeros(0x4000, 4096).unwrap();
    let open = || {
        let raw = crate::test_support::library()
            .open(Model::ArmV8A, 1 << 20)
            .unwrap();
        let cpu = Core::new(raw, memory.clone()).unwrap();
        unsafe {
            cpu.map_physical(
                0x1000,
                0x1000,
                0x4000,
                7,
                NonNull::new(backing.as_ptr()).unwrap(),
            )
            .unwrap()
        };
        cpu
    };
    let a = open();
    let b = open();
    code(&a, &[0x91000400, 0x14000000]);
    run(&a, 0x1000, 1);
    run(&b, 0x1000, 1);
    code(&a, &[0x91001400, 0x14000000]);
    run(&b, 0x1000, 1);
    assert_eq!(value(&b, Register::X(0)), 6);
}

#[test]
fn snapshots_restore_pending_interrupt_inputs() {
    let cpu = cpu();
    code(&cpu, &[0xd50342ff, 0x91000400]);
    let sys = |n| Register::Arm64System(arm::SystemRegister::from_encoding(n));
    cpu.write_register(sys(0xf088), &0x400u64.to_le_bytes())
        .unwrap();
    cpu.write_register(sys(0xc600), &0x2000u64.to_le_bytes())
        .unwrap();
    cpu.write_register(Register::Pstate, &0x3c5u64.to_le_bytes())
        .unwrap();
    cpu.set_interrupt(Interrupt::Irq, true).unwrap();
    let saved = cpu.snapshot(None).unwrap();
    cpu.set_interrupt(Interrupt::Irq, false).unwrap();
    cpu.restore(&*saved).unwrap();
    run(&cpu, 0x1000, 2);
    assert_eq!(value(&cpu, Register::Pc), 0x2280);
    assert_eq!(cpu.instruction_progress(), Some(1));
}

#[test]
fn completed_store_observers_see_ram_and_can_stop_before_the_next_entry() {
    unsafe fn stop(_: Access, address: u64, _: i32, _: i64, data: *mut c_void) {
        let cpu = unsafe { &*data.cast::<Core>() };
        let mut bytes = [0; 4];
        cpu.read_memory(address, &mut bytes).unwrap();
        assert_eq!(u32::from_le_bytes(bytes), 42);
        cpu.tighten_instruction_limit(cpu.instruction_progress().unwrap())
            .unwrap();
    }
    let cpu = cpu();
    // Two stores to data-only pages ensure cached fast-path stores stay observed.
    code(
        &cpu,
        &[0x52800540, 0xb9000020, 0xb9000020, 0x91000400, 0x14000000],
    );
    cpu.write_register(Register::X(1), &0x3000u64.to_le_bytes())
        .unwrap();
    let hook = unsafe {
        cpu.install_hook(Hook::CompletedStore {
            range: HookRange::Inclusive {
                begin: 0x3000,
                end: 0x3003,
            },
            callback: stop,
            data: (&cpu as *const Core).cast_mut().cast(),
        })
    }
    .unwrap();
    run(&cpu, 0x1000, 20);
    assert_eq!(cpu.instruction_progress(), Some(2));
    assert_eq!(value(&cpu, Register::Pc), 0x1008);
    run(&cpu, 0x1008, 20);
    assert_eq!(cpu.instruction_progress(), Some(1));
    assert_eq!(value(&cpu, Register::Pc), 0x100c);
    cpu.remove_hook(hook).unwrap();
    run(&cpu, 0x100c, 1);
    assert_eq!(value(&cpu, Register::X(0)), 43);
}

#[test]
fn armv7a_checkpoint_reports_its_backing_extents_and_imports_into_a_fresh_core() {
    let library = crate::test_support::library();
    let open = || {
        let raw = library.open(Model::CortexA7, 1 << 20).unwrap();
        let cpu = Core::new(raw, Memory::default()).unwrap();
        cpu.map_zeroed(0x1000, 0x4000, 7).unwrap();
        cpu
    };
    let set = |cpu: &Core, n: usize, value: u32| {
        cpu.write_register(arm::CORE[n], &value.to_le_bytes())
            .unwrap()
    };
    let cpu = open();
    assert_eq!(
        cpu.checkpoint_backings()
            .unwrap()
            .iter()
            .map(|b| b.1)
            .collect::<Vec<_>>(),
        [0x4000]
    );
    set(&cpu, 3, 0x1234);
    cpu.set_interrupt(Interrupt::Irq, true).unwrap();
    let state = cpu.state().unwrap();
    assert_eq!(cpu.state().unwrap(), state);
    let saved = cpu.snapshot(None).unwrap();
    let bytes = saved.export().unwrap();
    set(&cpu, 3, 0x9999);
    cpu.set_interrupt(Interrupt::Irq, false).unwrap();
    assert_ne!(cpu.state().unwrap(), state);
    cpu.restore(&*saved).unwrap();
    assert_eq!(cpu.state().unwrap(), state);
    // A fresh processor adopts the exported state, pending IRQ included.
    let fresh = open();
    assert_ne!(fresh.state().unwrap(), state);
    let imported = fresh.import_snapshot(&bytes).unwrap();
    fresh.restore(&*imported).unwrap();
    assert_eq!(fresh.state().unwrap(), state);
    assert!(fresh.import_snapshot(&bytes[..bytes.len() - 1]).is_err());
}

#[test]
fn high_code_retains_coherence_after_host_and_guest_writes() {
    let cpu = cpu();
    let high = 0x1_0000_0000u64;
    cpu.map_zeroed(high, 0x4000, 7).unwrap();
    let set = |word: u32| cpu.write_memory(high, &word.to_le_bytes()).unwrap();
    set(0xd2800020); // mov x0,#1
    run(&cpu, high, 1);
    assert_eq!(value(&cpu, Register::X(0)), 1);
    set(0xd2800040); // mov x0,#2
    run(&cpu, high, 1);
    assert_eq!(value(&cpu, Register::X(0)), 2);
    code(&cpu, &[0xb9000022]); // str w2,[x1]
    cpu.write_register(Register::X(1), &high.to_le_bytes())
        .unwrap();
    cpu.write_register(Register::X(2), &0xd2800060u64.to_le_bytes())
        .unwrap();
    run(&cpu, 0x1000, 1);
    run(&cpu, high, 1);
    assert_eq!(value(&cpu, Register::X(0)), 3);
}

#[test]
fn high_code_aliases_keep_shared_backing_dependencies() {
    use fujimod_emulator_cpu::memory::Backing;
    let memory = Memory::default();
    let backing = Backing::aligned_zeros(0x4000, 4096).unwrap();
    let raw = crate::test_support::library()
        .open(Model::ArmV8A, 1 << 20)
        .unwrap();
    let cpu = Core::new(raw, memory).unwrap();
    let high = 0x1_0000_0000u64;
    for address in [0x1000, high] {
        unsafe {
            cpu.map_physical(
                address,
                high,
                0x4000,
                7,
                NonNull::new(backing.as_ptr()).unwrap(),
            )
            .unwrap()
        }
    }
    cpu.write_memory(0x1000, &0xd2800020u32.to_le_bytes())
        .unwrap();
    cpu.write_memory(0x3000, &0x91000421u32.to_le_bytes())
        .unwrap(); // add x1,x1,#1 on a separate backing page
    run(&cpu, high, 1);
    assert_eq!(value(&cpu, Register::X(0)), 1);
    run(&cpu, 0x3000, 1);
    assert_eq!(value(&cpu, Register::X(1)), 1);
    let counter = |name| cpu.raw().exit_counters().unwrap()[name];
    let translations = counter("translations");
    let flushes = counter("translation_flushes");

    // Rewrite the low alias; the high alias must observe the new code.
    cpu.write_memory(0x1000, &0xd2800040u32.to_le_bytes())
        .unwrap();
    run(&cpu, high, 1);
    assert_eq!(value(&cpu, Register::X(0)), 2);
    let after_alias = counter("translations");
    assert!(after_alias > translations);
    assert_eq!(counter("translation_flushes"), flushes);

    // The independent backing page must retain its warmed translation.
    run(&cpu, 0x3000, 1);
    assert_eq!(value(&cpu, Register::X(1)), 2);
    assert_eq!(counter("translations"), after_alias);
    assert_eq!(counter("translation_flushes"), flushes);
}

fn cortex_a7(start: u64, size: usize) -> Core {
    let raw = crate::test_support::library()
        .open(Model::CortexA7, 1 << 20)
        .unwrap();
    let cpu = Core::new(raw, Memory::default()).unwrap();
    cpu.map_zeroed(start, size, 7).unwrap();
    cpu.write_register(arm::CPSR, &0xd3u32.to_le_bytes())
        .unwrap();
    cpu
}

#[test]
fn armv7a_exact_budget_survives_entry_trace_changes() {
    let cpu = cortex_a7(0x1000, 0x4000);
    code(&cpu, &[0xe280_0001, 0xe280_0001, 0xe280_0001, 0xeaff_fffb]);
    let r0 = arm::CORE[0];
    for trace in [0, 12, 0] {
        cpu.set_entry_trace(trace).unwrap();
        for count in 1..=23 {
            cpu.write_register(r0, &0u32.to_le_bytes()).unwrap();
            assert!(matches!(run(&cpu, 0x1000, count), Exit::Stopped));
            assert_eq!(cpu.instruction_progress(), Some(count as u64));
            assert_eq!(value(&cpu, Register::Pc), 0x1000 + (count % 4) as u64 * 4);
            assert_eq!(value(&cpu, r0), (count - count / 4) as u64);
            if trace != 0 {
                let expected = (count.saturating_sub(trace)..count)
                    .map(|i| 0x1000 + (i % 4) as u64 * 4)
                    .collect::<Vec<_>>();
                assert_eq!(cpu.take_entries().unwrap(), expected);
            }
        }
    }
}

#[test]
fn armv7a_predicated_arithmetic_preserves_flags_at_each_stop() {
    let cpu = cortex_a7(0x1000, 0x4000);
    code(
        &cpu,
        &[
            0xe150_0001, // cmp r0, r1
            0x2040_0001, // subhs r0, r0, r1
            0x2382_2080, // orrhs r2, r2, #128
            0x31a0_3221, // movlo r3, r1, lsr #4
            0xa3a0_402a, // movge r4, #42
            0xeaff_fffe, // b .
        ],
    );

    for (left, right) in [
        (0u32, 1u32),
        (1, 1),
        (0x7fff_ffff, u32::MAX),
        (0x8000_0000, 1),
        (u32::MAX, 0),
    ] {
        let result = left.wrapping_sub(right);
        let carry = left >= right;
        let signed_ge = (left as i32) >= (right as i32);
        let overflow = ((left ^ right) & (left ^ result) & 0x8000_0000) != 0;
        let flags = (result & 0x8000_0000)
            | u32::from(result == 0) << 30
            | u32::from(carry) << 29
            | u32::from(overflow) << 28;

        for budget in 1..=8 {
            cpu.write_register(arm::CPSR, &0xd3u32.to_le_bytes())
                .unwrap();
            for (register, initial) in arm::CORE.into_iter().zip([left, right, 1, 2, 3]) {
                cpu.write_register(register, &initial.to_le_bytes())
                    .unwrap();
            }

            assert!(matches!(run(&cpu, 0x1000, budget), Exit::Stopped));
            assert_eq!(cpu.instruction_progress(), Some(budget as u64));
            assert_eq!(value(&cpu, Register::Pc), 0x1000 + budget.min(5) as u64 * 4);
            assert_eq!(value(&cpu, arm::CPSR) & 0xf000_0000, u64::from(flags));
            let expected = [
                if budget >= 2 && carry { result } else { left },
                right,
                if budget >= 3 && carry { 129 } else { 1 },
                if budget >= 4 && !carry { right >> 4 } else { 2 },
                if budget >= 5 && signed_ge { 42 } else { 3 },
            ];
            for (register, expected) in arm::CORE.into_iter().zip(expected) {
                assert_eq!(value(&cpu, register), u64::from(expected));
            }
        }
    }
}

#[test]
fn armv7a_warm_indirect_targets_follow_code_replacement() {
    let cpu = cortex_a7(0x1000, 0x4000);
    cpu.write_register(arm::CORE[4], &0x1000u32.to_le_bytes())
        .unwrap();
    code(&cpu, &[0xe12f_ff13]); // bx r3
    let target = |address, add: u32| {
        // add r0, r0, #add; bx r4
        let words = [0xe280_0000 | add, 0xe12f_ff14];
        let bytes: Vec<_> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        cpu.write_memory(address, &bytes).unwrap();
    };
    let verify = |address: u32, result| {
        cpu.write_register(arm::CORE[3], &address.to_le_bytes())
            .unwrap();
        assert!(matches!(run(&cpu, 0x1000, 600), Exit::Stopped));
        assert_eq!(cpu.instruction_progress(), Some(600));
        assert_eq!(value(&cpu, Register::Pc), 0x1000);
        assert_eq!(value(&cpu, arm::CORE[0]), result);
    };
    target(0x2000, 1);
    target(0x3000, 3);
    verify(0x2000, 200);
    verify(0x3000, 800);
    target(0x3000, 2);
    verify(0x3000, 1200);
    verify(0x2000, 1400);
}

#[test]
fn armv7a_mmio_tightening_settles_the_restarted_block() {
    let cpu = cortex_a7(0x1000, 0x4000);
    cpu.write_register(arm::CORE[1], &0x8000u32.to_le_bytes())
        .unwrap();
    code(
        &cpu,
        &[
            0xe282_2001,
            0xe282_2001,
            0xe591_0000,
            0xe282_2001,
            0xe581_0000,
        ],
    );
    let mut device = Device {
        cpu: &cpu,
        reads: vec![],
        writes: vec![],
        tighten: true,
    };
    unsafe {
        cpu.map_mmio(
            0x8000,
            0x1000,
            Mmio {
                read,
                write,
                data: (&mut device as *mut Device<'_>).cast(),
            },
        )
        .unwrap();
    }
    assert!(matches!(run(&cpu, 0x1000, 5), Exit::Stopped));
    assert_eq!(device.reads, [3]);
    assert!(device.writes.is_empty());
    assert_eq!(cpu.instruction_progress(), Some(3));
    assert_eq!(value(&cpu, Register::Pc), 0x100c);
    assert_eq!(value(&cpu, arm::CORE[0]), 42);
    assert_eq!(value(&cpu, arm::CORE[2]), 2);

    assert!(matches!(run(&cpu, 0x100c, 2), Exit::Stopped));
    assert_eq!(device.reads, [3]);
    assert_eq!(device.writes, [2]);
    assert_eq!(cpu.instruction_progress(), Some(2));
    assert_eq!(value(&cpu, Register::Pc), 0x1014);
    assert_eq!(value(&cpu, arm::CORE[2]), 3);
}

#[test]
fn armv7a_wired_cbar_preserves_exact_limits_and_observers() {
    let cpu = cortex_a7(0x1000, 0x4000);
    const CBAR: u32 = 0xee9f_1f10;
    const CONDITIONAL: u32 = 0x0e9f_2f10;
    const BASE: u32 = 0x1200_0000;
    code(&cpu, &[CBAR, 0xe280_0001, CONDITIONAL]);
    assert!(matches!(
        run(&cpu, 0x1000, 1),
        Exit::BeforeInstruction(CBAR)
    ));
    assert!(cpu.set_armv7a_configuration_base(BASE));

    assert!(matches!(run(&cpu, 0x1000, 1), Exit::Stopped));
    assert_eq!(cpu.instruction_progress(), Some(1));
    assert_eq!(value(&cpu, Register::Pc), 0x1004);
    assert_eq!(value(&cpu, arm::CORE[1]), u64::from(BASE));
    assert_eq!(value(&cpu, arm::CORE[0]), 0);
    assert!(matches!(run(&cpu, 0x1000, 2), Exit::Stopped));
    assert_eq!(cpu.instruction_progress(), Some(2));
    assert_eq!(value(&cpu, Register::Pc), 0x1008);
    assert_eq!(value(&cpu, arm::CORE[0]), 1);
    assert!(matches!(
        run(&cpu, 0x1008, 1),
        Exit::BeforeInstruction(CONDITIONAL)
    ));

    cpu.set_entry_trace(8).unwrap();
    assert!(matches!(run(&cpu, 0x1000, 1), Exit::Stopped));
    assert_eq!(cpu.take_entries().unwrap(), [0x1000]);
    assert_eq!(value(&cpu, arm::CORE[1]), u64::from(BASE));
    cpu.set_entry_trace(0).unwrap();
    cpu.write_register(arm::CORE[1], &0u32.to_le_bytes())
        .unwrap();

    unsafe {
        cpu.install_hook(Hook::Instruction {
            range: HookRange::Inclusive {
                begin: 0x1000,
                end: 0x1000,
            },
            callback: intercept,
            data: (&cpu as *const Core).cast_mut().cast(),
        })
        .unwrap();
    }
    assert!(matches!(run(&cpu, 0x1000, 2), Exit::Stopped));
    assert_eq!(cpu.instruction_progress(), Some(0));
    assert_eq!(value(&cpu, Register::Pc), 0x1000);
    assert_eq!(value(&cpu, arm::CORE[1]), 0);
}

fn a32_code_rewritten_in_place_runs_the_new_code(base: u64) {
    // Code runs at `base`, then a routine elsewhere overwrites it in place with
    // a CPU store and branches back: the new code must run.
    let raw = crate::test_support::library()
        .open(Model::CortexA7, 1 << 20)
        .unwrap();
    let cpu = Core::new(raw, Memory::default()).unwrap();
    cpu.map_zeroed(0, 0x8000, 7).unwrap();
    cpu.write_register(arm::CPSR, &0xd3u64.to_le_bytes())
        .unwrap();
    let words = |address: u64, words: &[u32]| {
        let bytes = words
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect::<Vec<_>>();
        cpu.write_memory(address, &bytes).unwrap();
    };
    let routine = base + 0x2000;
    let branch = |from: u64, to: u64| {
        0xea00_0000 | (((to as i64 - from as i64 - 8) >> 2) as u32 & 0x00ff_ffff)
    };
    // base: mov r0, #1; b routine
    words(base, &[0xe3a00001, branch(base + 4, routine)]);
    // routine: ldr r1, [pc, #8]; ldr r2, [pc, #8]; str r1, [r2]; bx r2; mov r0, #2; base
    words(
        routine,
        &[
            0xe59f1008,
            0xe59f2008,
            0xe5821000,
            0xe12fff12,
            0xe3a00002,
            base as u32,
        ],
    );
    run(&cpu, base, 7);
    assert_eq!(value(&cpu, arm::CORE[0]), 2);
}

#[test]
fn graph_mpidr_policy_uses_native_reads_in_exact_and_interactive_runs() {
    let raw = crate::test_support::library()
        .open(Model::CortexA7, 1 << 20)
        .unwrap();
    let cpu = Core::new(raw, Memory::default()).unwrap();
    cpu.map_zeroed(0x1000, 0x1000, 7).unwrap();
    cpu.write_register(arm::CPSR, &0xd3u32.to_le_bytes())
        .unwrap();
    let mpidr = 0xee10_0fb0;
    code(&cpu, &[mpidr]);
    cpu.set_armv7a_affinity(0x8000_0001).unwrap();

    cpu.select_armv7a_affinity_policy(ExecutionPolicy::Exact)
        .unwrap();
    assert!(matches!(run(&cpu, 0x1000, 1), Exit::Stopped));
    assert_eq!(value(&cpu, arm::CORE[0]), 0x8000_0001);

    cpu.select_armv7a_affinity_policy(ExecutionPolicy::Interactive)
        .unwrap();
    assert!(matches!(run(&cpu, 0x1000, 1), Exit::Stopped));
    assert_eq!(value(&cpu, arm::CORE[0]), 0x8000_0001);
    assert_eq!(cpu.instruction_progress(), Some(1));
}

#[test]
fn a32_code_rewritten_in_place_at_physical_page_zero_runs_the_new_code() {
    a32_code_rewritten_in_place_runs_the_new_code(0);
}

#[test]
fn a32_code_rewritten_in_place_above_page_zero_runs_the_new_code() {
    a32_code_rewritten_in_place_runs_the_new_code(0x4000);
}

#[test]
fn code_rewritten_again_while_a_peer_has_not_flushed_runs_the_new_code() {
    // Two processors map one RAM backing. The peer never runs, so it keeps its
    // queued invalidation of the first rewrite; later rewrites of code the
    // running processor translated again must still reach that processor.
    use crate::memory::SharedMemory;
    use fujimod_emulator_cpu::memory::Backing;
    let shared = SharedMemory::default();
    let backing = Backing::aligned_zeros(0x4000, 4096).unwrap();
    let core = |memory| {
        let raw = crate::test_support::library()
            .open(Model::CortexA7, 1 << 20)
            .unwrap();
        let cpu = Core::new(raw, memory).unwrap();
        unsafe {
            cpu.map_backing(0, 0x4000, 7, NonNull::new(backing.as_ptr()).unwrap())
                .unwrap()
        }
        cpu.write_register(arm::CPSR, &0xd3u64.to_le_bytes())
            .unwrap();
        cpu
    };
    let cpu = core(shared.processor());
    let _peer = core(shared.processor());
    for n in 1..=3u32 {
        // mov r0, #n
        cpu.write_memory(0, &(0xe3a00000 | n).to_le_bytes())
            .unwrap();
        run(&cpu, 0, 1);
        assert_eq!(value(&cpu, arm::CORE[0]), u64::from(n));
    }
}

#[test]
fn a32_thumb_code_runs_one_counted_instruction_per_block() {
    // ARM: add r0, pc, #1; bx r0. Thumb at 8: movs r1, #41; movs r2, #1; adds r1, r1, r2;
    // movw r3, #5 (a 32-bit Thumb-2 instruction). Every budget stops after exactly that
    // many instructions.
    let halfwords: [u16; 5] = [0x2129, 0x2201, 0x1889, 0xf240, 0x0305];
    let pcs = [0x4, 0x8, 0xa, 0xc, 0xe, 0x12];
    for (budget, pc) in (1..).zip(pcs) {
        let raw = crate::test_support::library()
            .open(Model::CortexA7, 1 << 20)
            .unwrap();
        let cpu = Core::new(raw, Memory::default()).unwrap();
        cpu.map_zeroed(0, 0x1000, 7).unwrap();
        cpu.write_register(arm::CPSR, &0xd3u64.to_le_bytes())
            .unwrap();
        let mut bytes: Vec<u8> = [0xe28f0001u32, 0xe12fff10]
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect();
        bytes.extend(halfwords.iter().flat_map(|h| h.to_le_bytes()));
        cpu.write_memory(0, &bytes).unwrap();
        run(&cpu, 0, budget);
        assert_eq!(value(&cpu, Register::Pc) & !1, pc, "budget {budget}");
        assert_eq!(
            cpu.instruction_progress(),
            Some(budget as u64),
            "budget {budget}"
        );
        if budget >= 5 {
            assert_eq!(value(&cpu, arm::CORE[1]), 42);
        }
        assert_eq!(value(&cpu, arm::CORE[3]), if budget == 6 { 5 } else { 0 });
    }
}
#[test]
fn guest_profile_is_forwarded_to_the_block_counter() {
    let cpu = cpu();
    // Four ADDs and a backward branch to the start: one block entered each iteration.
    code(
        &cpu,
        &[0x91000400, 0x91000400, 0x91000400, 0x91000400, 0x17fffffc],
    );
    cpu.start_guest_profile().unwrap();
    assert!(cpu.start_guest_profile().is_err());
    run(&cpu, 0x1000, 15);
    cpu.guest_profile_phase(GuestProfilePhase::Key).unwrap();
    run(&cpu, 0x1000, 15);
    let blocks = cpu.finish_guest_profile().unwrap().unwrap();
    let entry = blocks
        .iter()
        .find(|block| block.address == 0x1000)
        .expect("the loop block is profiled through the wrapper");
    assert!(entry.idle_instructions > 0 && entry.key_instructions > 0);
    assert!(cpu.finish_guest_profile().unwrap().is_none());
}
#[test]
fn watched_entries_keep_the_registers_of_the_first_entries() {
    let cpu = cpu();
    // x0 += 1 four times, then a backward branch to the entry: the entry is reached each iteration.
    code(
        &cpu,
        &[0x91000400, 0x91000400, 0x91000400, 0x91000400, 0x17fffffc],
    );
    cpu.write_register(Register::X(0), &5u64.to_le_bytes())
        .unwrap();
    cpu.watch_guest_entries(&[0x1000]).unwrap();
    cpu.start_guest_profile().unwrap();
    run(&cpu, 0x1000, 100);
    cpu.finish_guest_profile().unwrap().unwrap();
    let samples = cpu.take_guest_entry_samples().unwrap();
    assert_eq!(samples.len(), 20, "100 instructions are 20 entries");
    assert!(samples.iter().all(|sample| sample.address == 0x1000));
    assert_eq!(samples[0].registers[0], 5);
    assert_eq!(samples[1].registers[0], 9, "four ADDs per iteration");
    assert!(cpu.take_guest_entry_samples().unwrap().is_empty());
}

unsafe fn ignore_instruction(_: u64, _: u32, _: *mut std::ffi::c_void) {}

#[test]
fn a32_thumb_pair_with_an_arm_exclusive_encoding_runs_as_thumb() {
    // ARM: add r0, pc, #1; bx r0. Thumb at 8: cmp r1, #6; ite ls; rsbls.w r1, r1, #4;
    // movhi r1, #0; movs r2, #7. The word at 0xa (`ite ls` and the first half of
    // `rsbls.w`, 0xf1c1bf94) also encodes an ARM STREXB. With exclusive exits and an
    // instruction hook the engine must not retire it as that ARM instruction.
    let halfwords: [u16; 6] = [0x2906, 0xbf94, 0xf1c1, 0x0104, 0x2100, 0x2207];
    let raw = crate::test_support::library()
        .open(Model::CortexA7, 1 << 20)
        .unwrap();
    let cpu = Core::new(raw, Memory::default()).unwrap();
    cpu.map_zeroed(0, 0x1000, 7).unwrap();
    cpu.write_register(arm::CPSR, &0xd3u64.to_le_bytes())
        .unwrap();
    cpu.set_armv7a_owner_exclusives(true).unwrap();
    unsafe {
        cpu.install_hook(Hook::Instruction {
            range: HookRange::All,
            callback: ignore_instruction,
            data: std::ptr::null_mut(),
        })
        .unwrap();
    }
    let mut bytes: Vec<u8> = [0xe28f0001u32, 0xe12fff10]
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .collect();
    bytes.extend(halfwords.iter().flat_map(|h| h.to_le_bytes()));
    cpu.write_memory(0, &bytes).unwrap();
    cpu.write_register(arm::CORE[1], &2u64.to_le_bytes())
        .unwrap();
    let exit = run(&cpu, 0, 7);
    assert!(
        !matches!(exit, Exit::BeforeInstruction(_)),
        "a Thumb pair exited as an ARM framework instruction"
    );
    assert_ne!(
        value(&cpu, arm::CPSR) & 0x20,
        0,
        "the core left Thumb state"
    );
    assert_eq!(value(&cpu, Register::Pc) & !1, 0x14);
    assert_eq!(value(&cpu, arm::CORE[1]), 2);
    assert_eq!(value(&cpu, arm::CORE[2]), 7);
}

#[test]
fn smc_enters_the_guest_monitor_and_returns_after_the_call() {
    for immediate in [0u32, 1, 0xabcd] {
        let cpu = cpu();
        let sys = |r| Register::Arm64System(arm::SystemRegister::from_encoding(r));
        let set = |r, v: u64| cpu.write_register(r, &v.to_le_bytes()).unwrap();
        set(sys(0xf088), 0x401); // Nonsecure lower EL, AArch64.
        set(sys(0xe088), 1 << 31);
        set(sys(0xf600), 0x2000);
        set(Register::Sp, 0x4800);
        set(Register::Pstate, 0xa000_03c5);
        set(Register::Sp, 0x3800);
        // ADD x0,x0,#1; SMC #imm; ADD x0,x0,#1
        code(
            &cpu,
            &[0x91000400, 0xd4000003 | (immediate << 5), 0x91000400],
        );
        // ADD x0,x0,#4; ERET
        cpu.write_memory(0x2400, &[0x00, 0x10, 0x00, 0x91, 0xe0, 0x03, 0x9f, 0xd6])
            .unwrap();
        assert!(matches!(run(&cpu, 0x1000, 6), Exit::Stopped));
        assert_eq!(cpu.instruction_progress(), Some(2));
        assert_eq!(value(&cpu, Register::Pc), 0x2400);
        assert_eq!(value(&cpu, Register::Pstate), 0xa000_03cd);
        assert_eq!(value(&cpu, Register::Sp), 0x4800);
        assert_eq!(value(&cpu, sys(0xf201)), 0x1008);
        assert_eq!(value(&cpu, sys(0xf200)), 0xa000_03c5);
        assert_eq!(value(&cpu, sys(0xf290)), u64::from(0x5e00_0000 | immediate));
        assert_eq!(value(&cpu, Register::X(0)), 1);
        run(&cpu, 0x2400, 2);
        assert_eq!(value(&cpu, Register::Pc), 0x1008);
        assert_eq!(value(&cpu, Register::Pstate), 0xa000_03c5);
        assert_eq!(value(&cpu, Register::Sp), 0x3800);
        run(&cpu, 0x1008, 1);
        assert_eq!(value(&cpu, Register::X(0)), 6);
    }
}

#[test]
fn smc_refuses_disabled_or_redirected_calls_before_writing_el3() {
    let cpu = cpu();
    let sys = |r| Register::Arm64System(arm::SystemRegister::from_encoding(r));
    let set = |r, v: u64| cpu.write_register(r, &v.to_le_bytes()).unwrap();
    set(sys(0xf201), 0x3300);
    set(Register::Pstate, 0x3c5);
    for (scr, hcr) in [(0x481, 0), (0x401, 1 << 19)] {
        set(sys(0xf088), scr);
        set(sys(0xe088), hcr | (1 << 31));
        assert!(arm64::enter_smc(&cpu, 0x1004, 1).is_err());
        assert_eq!(value(&cpu, sys(0xf201)), 0x3300);
        assert_eq!(value(&cpu, Register::Pstate), 0x3c5);
    }
}

#[test]
fn svc_enters_guest_el1_and_returns_after_the_call() {
    for (mode, vector, immediate) in [
        (0, 0x2400, 0u32),
        (0, 0x2400, 0xabcd),
        (4, 0x2000, 1),
        (5, 0x2200, 0xffff),
    ] {
        let cpu = cpu();
        let sys = |r| Register::Arm64System(arm::SystemRegister::from_encoding(r));
        let set = |r, v: u64| cpu.write_register(r, &v.to_le_bytes()).unwrap();
        set(sys(0xf088), 0x401);
        set(sys(0xe088), 1 << 31);
        set(sys(0xc600), 0x2000);
        set(sys(0xc300), 0x1234);
        set(Register::Pstate, 0x3c5);
        set(Register::Sp, 0x4800);
        let saved = 0xa000_0000 | mode;
        set(Register::Pstate, saved);
        let stack = if mode == 5 { 0x4800 } else { 0x3800 };
        set(Register::Sp, stack);
        // ADD x0,x0,#1; SVC #imm; ADD x0,x0,#1
        code(
            &cpu,
            &[0x91000400, 0xd4000001 | (immediate << 5), 0x91000400],
        );
        // The guest handler adds four and returns.
        cpu.write_memory(vector, &[0x00, 0x10, 0x00, 0x91, 0xe0, 0x03, 0x9f, 0xd6])
            .unwrap();
        assert!(matches!(run(&cpu, 0x1000, 6), Exit::Stopped));
        assert_eq!(cpu.instruction_progress(), Some(2));
        assert_eq!(value(&cpu, Register::Pc), vector);
        assert_eq!(value(&cpu, Register::Pstate) & 0xf00003ff, 0xa00003c5);
        assert_eq!(value(&cpu, Register::Sp), 0x4800);
        assert_eq!(value(&cpu, sys(0xc201)), 0x1008);
        assert_eq!(value(&cpu, sys(0xc200)), saved);
        assert_eq!(value(&cpu, sys(0xc290)), u64::from(0x5600_0000 | immediate));
        assert_eq!(value(&cpu, sys(0xc300)), 0x1234);
        assert_eq!(value(&cpu, Register::X(0)), 1);
        run(&cpu, vector, 2);
        assert_eq!(value(&cpu, Register::Pc), 0x1008);
        assert_eq!(value(&cpu, Register::Pstate), saved);
        assert_eq!(value(&cpu, Register::Sp), stack);
        run(&cpu, 0x1008, 1);
        assert_eq!(value(&cpu, Register::X(0)), 6);
    }
}

#[test]
fn svc_refuses_redirected_and_unsupported_entries_before_writing_el1() {
    let cpu = cpu();
    let sys = |r| Register::Arm64System(arm::SystemRegister::from_encoding(r));
    let set = |r, v: u64| cpu.write_register(r, &v.to_le_bytes()).unwrap();
    set(sys(0xc201), 0x3300);
    set(sys(0xf088), 0x401);
    set(sys(0xe088), (1 << 31) | (1 << 27));
    for (mode, pc) in [(0, 0x1004), (9, 0x1004), (5, 0x1002)] {
        set(Register::Pstate, mode);
        assert!(arm64::enter_svc(&cpu, pc, 1).is_err());
        assert_eq!(value(&cpu, sys(0xc201)), 0x3300);
        assert_eq!(value(&cpu, Register::Pstate), mode);
    }
}

#[test]
fn vector_list_translation_fault_keeps_the_post_index_base() {
    // X-E5 1.12 Linux userspace reached LD1 {v1.16b,v2.16b},[x2],#32.
    // Exercise its load and store forms against an absent translation.
    for (word, start, syndrome) in [
        (0x4cdfa041, 0x4000_0000, 0x96000005),
        (0x4c9fa041, 0x4000_0000, 0x96000045),
        // The load starts on a valid page and crosses into an absent one.
        (0x4cdfa041, 0x3fff_fff8, 0x96000005),
    ] {
        let cpu = cpu();
        let sys = |n| Register::Arm64System(arm::SystemRegister::from_encoding(n));
        let set = |reg, n: u64| cpu.write_register(reg, &n.to_le_bytes()).unwrap();
        code(&cpu, &[word, 0xd503207f]);
        cpu.map_zeroed(0x3fff_f000, 4096, 7).unwrap();
        cpu.write_memory(0x3000, &0x609u64.to_le_bytes()).unwrap();
        set(Register::Pstate, 0x3c5);
        set(sys(0xc600), 0x2000);
        set(sys(0xc100), 0x3000);
        set(sys(0xc102), 0x1a59c251c);
        set(sys(0xc510), 0xff4404);
        set(sys(0xc082), 3 << 20);
        set(sys(0xc080), 0x30d00801);
        set(Register::X(2), start);
        run(&cpu, 0x1000, 2);
        assert_eq!(value(&cpu, Register::Pc), 0x2200);
        assert_eq!(value(&cpu, sys(0xc201)), 0x1000);
        assert_eq!(value(&cpu, sys(0xc300)), 0x4000_0000);
        assert_eq!(value(&cpu, sys(0xc290)), syndrome);
        assert_eq!(value(&cpu, Register::X(2)), start);
    }
}

#[test]
fn dc_zva_fault_is_a_restartable_write_from_user_mode() {
    // X-E5 1.12 userspace zeroes a new page with DC ZVA, X3.
    let cpu = cpu();
    let sys = |n| Register::Arm64System(arm::SystemRegister::from_encoding(n));
    let set = |reg, n: u64| cpu.write_register(reg, &n.to_le_bytes()).unwrap();
    code(&cpu, &[0xd50b7423, 0xd503207f]);
    cpu.write_memory(0x3000, &0x649u64.to_le_bytes()).unwrap();
    set(Register::Pstate, 0x3c5);
    set(sys(0xc600), 0x2000);
    set(sys(0xc100), 0x3000);
    set(sys(0xc102), 0x1a59c251c);
    set(sys(0xc510), 0xff4404);
    set(sys(0xc080), 0x30d04801); // DZE and MMU enabled
    set(Register::X(3), 0x4000_0000);
    set(Register::Pstate, 0);
    run(&cpu, 0x1000, 2);
    assert_eq!(value(&cpu, Register::Pc), 0x2400);
    assert_eq!(value(&cpu, sys(0xc201)), 0x1000);
    assert_eq!(value(&cpu, sys(0xc300)), 0x4000_0000);
    assert_eq!(value(&cpu, sys(0xc290)), 0x92000045);
    assert_eq!(value(&cpu, Register::X(3)), 0x4000_0000);

    // No page fault on the mapped code page. Never zero memory in the
    // diagnostic walk or fabricate a syndrome for a translated access.
    set(Register::Pstate, 0);
    set(Register::Pc, 0x1000);
    set(Register::X(3), 0x1000);
    assert!(
        arm64::enter_abort(&cpu, false)
            .unwrap_err()
            .contains("that translates")
    );
    let mut bytes = [0; 4];
    cpu.read_memory(0x1000, &mut bytes).unwrap();
    assert_eq!(u32::from_le_bytes(bytes), 0xd50b7423);
}
#[test]
fn abort_recorder_latches_the_first_fetch_fault_with_the_block_ring() {
    let raw = crate::test_support::library()
        .open(Model::CortexA7, 1 << 20)
        .unwrap();
    let cpu = Core::new(raw, Memory::default()).unwrap();
    cpu.map_zeroed(0, 0x8000, 7).unwrap();
    cpu.write_register(arm::CPSR, &0xd2u64.to_le_bytes())
        .unwrap();
    // Identity-map the first 4 MiB (Normal, manager domain) and turn the
    // MMU on, like `alignment_tests::translation_on`.
    let cp = |crn: u32, crm: u32| arm::Coprocessor {
        cp: 15,
        crn,
        crm,
        opc1: 0,
        opc2: 0,
        secure: 1,
        wide: false,
    };
    for index in 0..4u32 {
        let section = index << 20 | 0x0c0e;
        cpu.write_memory(0x4000 + u64::from(index) * 4, &section.to_le_bytes())
            .unwrap();
    }
    cpu.coprocessor(cp(2, 0), Some(0x4000)).unwrap(); // TTBR0.
    cpu.coprocessor(cp(3, 0), Some(0xffff_ffff)).unwrap(); // DACR: manager.
    let sctlr = cpu.coprocessor(cp(1, 0), None).unwrap();
    cpu.coprocessor(cp(1, 0), Some(sctlr | 1)).unwrap(); // MMU on.
    // mov r0, #1; ldr pc, [pc, #-4]; .word 0x00f0_0000 (no translation:
    // an architectural prefetch abort at 15 MiB, outside the identity map).
    code(&cpu, &[0xe3a00001, 0xe51ff004, 0x00f0_0000]);
    super::abort_recorder::begin();
    let result = cpu.run(Run {
        begin: 0x1000,
        until: None,
        instructions: Some(16),
        watchdog_us: 0,
    });
    assert!(
        matches!(result, Ok(Exit::Stopped) | Err(_)),
        "the abort must end the run: {result:?}"
    );
    let report = super::abort_recorder::report();
    let capture: serde_json::Value = serde_json::from_str(&report).unwrap();
    let faults = capture["faults"].as_array().unwrap();
    assert_eq!(faults.len(), 1, "{report}");
    assert_eq!(faults[0]["kind"], "prefetch");
    assert_eq!(faults[0]["failed_pc"], "0xf00000");
    assert_eq!(faults[0]["cpsr_at_entry"], "0xd2");
    assert_eq!(faults[0]["lr_at_entry"], "0x0");
    let gprs = faults[0]["r_at_entry"].as_array().unwrap();
    assert_eq!(gprs.first().unwrap(), "0x1", "mov r0, #1 ran: {report}");
    // The admitted span that reached the bad fetch comes from the
    // instruction-accounting ring; the observer block ring only fills when
    // the engine installs block observers.
    let spans = faults[0]["spans"].as_array().unwrap();
    assert!(
        spans.iter().any(|s| s["address"] == "0x1000"),
        "{report}"
    );
    let blocks = faults[0]["blocks"].as_array().unwrap();
    assert!(
        blocks.is_empty() || blocks.contains(&serde_json::json!("0x1000")),
        "{report}"
    );
    super::abort_recorder::stop();
    // Disarmed: the same fault again latches nothing and the report stays.
    let _ = cpu.run(Run {
        begin: 0x1000,
        until: None,
        instructions: Some(16),
        watchdog_us: 0,
    });
    let after: serde_json::Value =
        serde_json::from_str(&super::abort_recorder::report()).unwrap();
    assert_eq!(after["armed"], false);
    assert_eq!(after["faults"].as_array().unwrap().len(), 1);
}
