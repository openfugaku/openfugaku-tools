//! Cortex-A7 Thumb on Dynarmic against Unicorn: each sequence starts in ARM
//! state, enters Thumb with BX and runs to an ARM `until` address. RFE and SRS
//! run one at a time, in both instruction sets.
#![cfg(all(
    feature = "jit",
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "linux", target_os = "macos")
))]

use fujimod_emulator_cpu::{Cpu, Hook, HookRange, Mmio, Model, Register, Run, arm, exclusive};
use fujimod_emulator_cpu_dynarmic::Core;
use fujimod_emulator_cpu_unicorn::Library;
use std::ffi::c_void;

const CODE: u32 = 0x1000;
const RAM: u32 = 0x2000;
const DEVICE: u32 = 0x8000_0000;

/// ARM prologue, then Thumb: 16- and 32-bit instructions, IT blocks (both
/// outcomes), device loads and stores (one inside an IT block), multiple
/// transfers, BLX to an ARM function that returns with BX LR, CBZ and a
/// loop, and a BX back to ARM.
const SEQUENCE: &[u16] = &[
    0x6000, 0xe300, // movw r6, #0
    0x6000, 0xe348, // movt r6, #0x8000
    0x7000, 0xe302, // movw r7, #0x2000
    0x0001, 0xe28f, // add r0, pc, #1
    0xff10, 0xe12f, // bx r0
    0x2105, // 0x1014: movs r1, #5
    0xf04f, 0x0207, // mov.w r2, #7
    0x1888, // adds r0, r1, r2
    0x2a07, // cmp r2, #7
    0xbf0c, // ite eq
    0x2311, // moveq r3, #0x11
    0x2322, // movne r3, #0x22
    0xbf1c, // itt ne
    0x3301, // addne r3, #1
    0x3302, // addne r3, #2
    0xfb01, 0xf402, // mul r4, r1, r2
    0x6835, // ldr r5, [r6]
    0x6074, // str r4, [r6, #4]
    0xf8a6, 0x300a, // strh.w r3, [r6, #10]
    0xf896, 0xc003, // ldrb.w r12, [r6, #3]
    0xe8a7, 0x001e, // stmia.w r7!, {r1-r4}
    0xe917, 0x0f00, // ldmdb r7, {r8-r11}
    0x2c23, // cmp r4, #35
    0xbf14, // ite ne
    0x60f4, // strne r4, [r6, #12]
    0xf8d6, 0xb010, // ldreq.w r11, [r6, #16]
    0xf000, 0xe80a, // blx arm_fn (0x1064)
    0xf108, 0x0803, // add.w r8, r8, #3
    0x3901, // subs r1, #1
    0xd1ff, // bne 0x1058
    0xb109, // 0x1058: cbz r1, 0x105e
    0x3901, // subs r1, #1
    0xe7fc, // b 0x1058
    0xa003, // 0x105e: adr r0, end_arm (0x106c)
    0x4700, // bx r0
    0x0000, // padding
    0x9001, 0xe289, // 0x1064 arm_fn: add r9, r9, #1
    0xff1e, 0xe12f, // bx lr
    0xa001, 0xe28a, // 0x106c end_arm: add r10, r10, #1
    0xf000, 0xe320, // 0x1070: nop
];
const SEQUENCE_END: u32 = 0x1070;
/// Instructions of SEQUENCE up to SEQUENCE_END.
const SEQUENCE_ENTRIES: usize = 48;
/// The CBZ that the loop enters five times.
const LOOP_HEAD: u32 = 0x1058;

/// CPS, MRS and MSR of CPSR and SPSR, MRS in a passing and a failing IT
/// block, then SUBS PC, LR, #0 returning to Thumb through the SPSR.
const SYSTEM: &[u16] = &[
    0x0001, 0xe28f, // add r0, pc, #1
    0xff10, 0xe12f, // bx r0
    0xb662, // cpsie i
    0xf3ef, 0x8100, // mrs r1, cpsr
    0xb673, // cpsid if
    0xf3ef, 0x8200, // mrs r2, cpsr
    0xf240, 0x13f3, // movw r3, #0x1f3
    0xf393, 0x8f00, // msr spsr_fsxc, r3
    0xf3ff, 0x8400, // mrs r4, spsr
    0x4289, // cmp r1, r1
    0xbf08, // it eq
    0xf3ef, 0x8500, // mrseq r5, cpsr
    0xbf18, // it ne
    0xf3ef, 0x8600, // mrsne r6, cpsr
    0xa003, // adr r0, back (0x103c)
    0x4686, // mov lr, r0
    0x2000, // movs r0, #0
    0xf3de, 0x8f00, // subs pc, lr, #0
    0xbf00, 0xbf00, // nop; nop
    0x2701, // 0x103c back: movs r7, #1
    0xf3ef, 0x8800, // mrs r8, cpsr
    0xbf00, // 0x1042: nop
];
const SYSTEM_END: u32 = 0x1042;
const SYSTEM_ENTRIES: usize = 20;

/// Exclusives of every width, CLREX between a load and a store.
const EXCLUSIVE: &[u16] = &[
    0x0001, 0xe28f, // add r0, pc, #1
    0xff10, 0xe12f, // bx r0
    0xe852, 0x1f01, // ldrex r1, [r2, #4]
    0x3101, // adds r1, #1
    0xe842, 0x1301, // strex r3, r1, [r2, #4]
    0xe8d2, 0x4f4f, // ldrexb r4, [r2]
    0xf3bf, 0x8f2f, // clrex
    0xe8c2, 0x4f45, // strexb r5, r4, [r2]
    0xe8d2, 0x677f, // ldrexd r6, r7, [r2]
    0xe8c2, 0x6778, // strexd r8, r6, r7, [r2]
    0xe8d2, 0x9f5f, // ldrexh r9, [r2]
    0xf119, 0x0901, // adds.w r9, r9, #1
    0xe8c2, 0x9f5a, // strexh r10, r9, [r2]
    0xbf00, // 0x1032: nop
];
const EXCLUSIVE_END: u32 = 0x1032;

/// Instruction entries and device accesses a run made.
#[derive(Default)]
struct Log {
    cpu: Option<*const dyn Cpu>,
    entries: Vec<(u32, u32, [u32; 16], u32)>,
    device: Vec<(bool, u64, u32, u64)>,
    /// The run's instruction count at each device access.
    progress: Vec<Option<u64>>,
    /// A device store asserts the IRQ line.
    store_interrupts: bool,
}

fn get(cpu: &dyn Cpu, register: Register) -> u32 {
    let mut bytes = [0; 4];
    assert_eq!(cpu.read_register(register, &mut bytes).unwrap(), 4);
    u32::from_le_bytes(bytes)
}

fn put(cpu: &dyn Cpu, register: Register, value: u32) {
    cpu.write_register(register, &value.to_le_bytes()).unwrap();
}

fn registers(cpu: &dyn Cpu) -> [u32; 16] {
    std::array::from_fn(|r| get(cpu, if r == 15 { Register::Pc } else { arm::CORE[r] }))
}

unsafe fn entered(pc: u64, bytes: u32, data: *mut c_void) {
    let log = unsafe { &mut *data.cast::<Log>() };
    let cpu = unsafe { &*log.cpu.unwrap() };
    log.entries
        .push((pc as u32, bytes, registers(cpu), get(cpu, arm::CPSR)));
}

unsafe fn device_read(offset: u64, size: u32, data: *mut c_void) -> u64 {
    let value =
        0x8877_6655_4433_2211u64.rotate_left(offset as u32 * 8) & (u64::MAX >> (64 - size * 8));
    let log = unsafe { &mut *data.cast::<Log>() };
    log.device.push((false, offset, size, value));
    log.progress
        .push(unsafe { &*log.cpu.unwrap() }.instruction_progress());
    value
}

unsafe fn device_write(offset: u64, size: u32, value: u64, data: *mut c_void) {
    let log = unsafe { &mut *data.cast::<Log>() };
    let cpu = unsafe { &*log.cpu.unwrap() };
    log.device.push((true, offset, size, value));
    log.progress.push(cpu.instruction_progress());
    if log.store_interrupts {
        cpu.set_interrupt(fujimod_emulator_cpu::Interrupt::Irq, true)
            .unwrap();
    }
}

/// Unicorn, then Dynarmic, with `program` at CODE in Supervisor mode, RAM
/// at RAM and a logging device at DEVICE.
fn backends(program: &[u16], log: &mut [Box<Log>; 2]) -> [Box<dyn Cpu>; 2] {
    let cpus: [Box<dyn Cpu>; 2] = [
        Box::new(
            Library::linked()
                .unwrap()
                .open(Model::CortexA7, 1 << 20)
                .unwrap(),
        ),
        Box::new(Core::new(Model::CortexA7).unwrap()),
    ];
    for (cpu, log) in cpus.iter().zip(log.iter_mut()) {
        prepare(&**cpu, program, CODE, log);
    }
    cpus
}

/// `program` at `base` in Supervisor mode, RAM at RAM and a logging device
/// at DEVICE.
fn prepare(cpu: &(dyn Cpu + 'static), program: &[u16], base: u32, log: &mut Box<Log>) {
    let code: Vec<u8> = program.iter().flat_map(|half| half.to_le_bytes()).collect();
    log.cpu = Some(&raw const *cpu);
    cpu.map_zeroed(0, 0x4000, 7).unwrap();
    if base >= 0x4000 {
        cpu.map_zeroed(u64::from(base) & !0xfff, 0x1000, 7).unwrap();
    }
    cpu.write_memory(base.into(), &code).unwrap();
    cpu.write_memory(RAM.into(), &0x0807_0605_0403_0201u64.to_le_bytes())
        .unwrap();
    unsafe {
        cpu.map_mmio(
            DEVICE.into(),
            0x1000,
            Mmio {
                read: device_read,
                write: device_write,
                data: (&raw mut **log).cast(),
            },
        )
    }
    .unwrap();
    put(cpu, arm::CPSR, 0x1d3);
    put(cpu, arm::CORE[2], RAM);
}

/// Run `entries` instructions from CODE, which end before `end`. Without
/// an `until` address, Dynarmic may batch between observed entries.
fn run(cpu: &dyn Cpu, entries: usize, end: u32) {
    cpu.run(Run {
        begin: CODE.into(),
        until: None,
        watchdog_us: 0,
        instructions: Some(entries),
    })
    .unwrap();
    assert_eq!(get(cpu, Register::Pc), end);
}

fn assert_same_state(unicorn: &dyn Cpu, dynarmic: &dyn Cpu) {
    assert_eq!(registers(dynarmic), registers(unicorn));
    assert_eq!(get(dynarmic, arm::CPSR), get(unicorn, arm::CPSR));
    assert_eq!(get(dynarmic, arm::SPSR), get(unicorn, arm::SPSR));
    let memory = |cpu: &dyn Cpu| {
        let mut bytes = vec![0; 0x40];
        cpu.read_memory(RAM.into(), &mut bytes).unwrap();
        bytes
    };
    assert_eq!(memory(dynarmic), memory(unicorn));
}

/// Run `program` on both backends with `range` observed; returns the logs.
fn compare(program: &[u16], entries: usize, end: u32, range: HookRange) -> [Box<Log>; 2] {
    let mut logs = [Box::default(), Box::default()];
    let cpus = backends(program, &mut logs);
    for (cpu, log) in cpus.iter().zip(logs.iter_mut()) {
        // Native batches run between the observed entries.
        cpu.set_loop_window(true).unwrap();
        unsafe {
            cpu.install_hook(Hook::Instruction {
                callback: entered,
                data: (&raw mut **log).cast(),
                range,
            })
        }
        .unwrap();
        run(&**cpu, entries, end);
    }
    assert_same_state(&*cpus[0], &*cpus[1]);
    let [unicorn, dynarmic] = &logs;
    assert_eq!(dynarmic.entries, unicorn.entries);
    assert_eq!(dynarmic.device, unicorn.device);
    logs
}

#[test]
fn thumb_matches_unicorn_instruction_for_instruction() {
    let [unicorn, _] = compare(SEQUENCE, SEQUENCE_ENTRIES, SEQUENCE_END, HookRange::All);
    assert_eq!(unicorn.entries.len(), SEQUENCE_ENTRIES);
    // Both Thumb widths and both instruction sets ran.
    let lengths: Vec<_> = unicorn.entries.iter().map(|entry| entry.1).collect();
    assert!(lengths.contains(&2) && lengths.contains(&4));
    assert_eq!(unicorn.entries[5].3 & 0x20, 0x20);
    assert_eq!(unicorn.entries[SEQUENCE_ENTRIES - 1].3 & 0x20, 0);
    // ldr, str, strh, ldrb, then the IT block's passing load.
    assert_eq!(
        unicorn
            .device
            .iter()
            .map(|access| (access.0, access.1))
            .collect::<Vec<_>>(),
        [(false, 0), (true, 4), (true, 10), (false, 3), (false, 16)]
    );
}

#[test]
fn changing_watches_between_native_turns_matches_unicorn() {
    let mut logs = [Box::default(), Box::default()];
    let cpus = backends(&[0x0001, 0xe280].repeat(4), &mut logs); // add r0,r0,#1
    for (cpu, log) in cpus.iter().zip(logs.iter_mut()) {
        let turn = || {
            cpu.set_loop_window(true).unwrap();
            run(&**cpu, 4, CODE + 16);
        };
        turn();
        for offset in [4, 8] {
            let pc = u64::from(CODE) + offset;
            // The log lives through removal of each observer.
            let hook = unsafe {
                cpu.install_hook(Hook::Instruction {
                    callback: entered,
                    data: (&raw mut **log).cast(),
                    range: HookRange::Inclusive { begin: pc, end: pc },
                })
            }
            .unwrap();
            turn();
            turn();
            cpu.remove_hook(hook).unwrap();
            turn();
        }
    }
    assert_same_state(&*cpus[0], &*cpus[1]);
    assert_eq!(logs[0].entries.len(), 4);
    assert_eq!(logs[1].entries, logs[0].entries);
}

#[test]
fn watched_thumb_entries_match_unicorn_between_native_batches() {
    let [unicorn, _] = compare(
        SEQUENCE,
        SEQUENCE_ENTRIES,
        SEQUENCE_END,
        HookRange::Inclusive {
            begin: (LOOP_HEAD - 2).into(),
            end: LOOP_HEAD.into(),
        },
    );
    // Five CBZ entries at the loop head and the BNE before it.
    assert_eq!(
        unicorn
            .entries
            .iter()
            .map(|entry| entry.0)
            .collect::<Vec<_>>(),
        [
            LOOP_HEAD - 2,
            LOOP_HEAD,
            LOOP_HEAD,
            LOOP_HEAD,
            LOOP_HEAD,
            LOOP_HEAD
        ]
    );
}

#[test]
fn thumb_system_operations_match_unicorn() {
    let [unicorn, _] = compare(SYSTEM, SYSTEM_ENTRIES, SYSTEM_END, HookRange::All);
    let at = |entry: usize, r: usize| unicorn.entries[entry].2[r];
    // MRS after CPSIE i and CPSID if (T reads as zero), then of the SPSR.
    assert_eq!([at(4, 1), at(6, 2), at(9, 4)], [0x153, 0x1d3, 0x1f3]);
    // The exception return landed in Thumb with the saved status.
    assert_eq!(unicorn.entries.last().unwrap().3, 0x1f3);
}

#[test]
fn thumb_exclusives_use_the_cores_own_monitor_like_unicorn() {
    let mut logs = [Box::default(), Box::default()];
    let cpus = backends(EXCLUSIVE, &mut logs);
    let monitors = exclusive::Shared::default();
    let owner = monitors.lock().unwrap().register(64).unwrap();
    cpus[1].set_armv7a_owner_exclusives(true).unwrap();
    cpus[1].set_armv7a_exclusive_context(monitors.clone(), owner);
    for cpu in &cpus {
        // Through the first LDREX.
        cpu.run(Run {
            begin: CODE.into(),
            until: None,
            watchdog_us: 0,
            instructions: Some(3),
        })
        .unwrap();
    }
    // The reservation is the core's own: the cluster monitor, which holds
    // the ARM-state ones, has none.
    assert_eq!(monitors.lock().unwrap().reservation(owner), None);
    for cpu in &cpus {
        cpu.run(Run {
            begin: (get(&**cpu, Register::Pc) | 1).into(),
            until: Some(EXCLUSIVE_END.into()),
            watchdog_us: 0,
            instructions: Some(100),
        })
        .unwrap();
    }
    assert_same_state(&*cpus[0], &*cpus[1]);
    // STREX succeeded, STREXB after CLREX failed, STREXD and STREXH succeeded.
    let status = |r: usize| get(&*cpus[1], arm::CORE[r]);
    assert_eq!([status(3), status(5), status(8), status(10)], [0, 1, 0, 0]);
    assert_eq!(monitors.lock().unwrap().reservation(owner), None);
}

#[test]
fn a_snapshot_keeps_a_thumb_reservation() {
    let mut logs = [Box::default(), Box::default()];
    let [_, dynarmic] = backends(EXCLUSIVE, &mut logs);
    let monitors = exclusive::Shared::default();
    let owner = monitors.lock().unwrap().register(64).unwrap();
    dynarmic.set_armv7a_owner_exclusives(true).unwrap();
    dynarmic.set_armv7a_exclusive_context(monitors, owner);
    let steps = |begin: u32, instructions| {
        dynarmic
            .run(Run {
                begin: begin.into(),
                until: None,
                watchdog_us: 0,
                instructions: Some(instructions),
            })
            .unwrap();
    };
    // Through the first LDREX, then its ADDS and STREX.
    steps(CODE, 3);
    let saved = dynarmic.snapshot(None).unwrap();
    let pc = get(&*dynarmic, Register::Pc) | 1;
    let word = u64::from(get(&*dynarmic, arm::CORE[2])) + 4;
    let mut loaded = [0; 4];
    dynarmic.read_memory(word, &mut loaded).unwrap();
    steps(pc, 2);
    assert_eq!(get(&*dynarmic, arm::CORE[3]), 0);
    // Without a reservation the STREX fails.
    dynarmic.write_memory(word, &loaded).unwrap();
    steps(pc, 2);
    assert_eq!(get(&*dynarmic, arm::CORE[3]), 1);
    // The snapshot brings the reservation back with the registers.
    dynarmic.restore(&*saved).unwrap();
    dynarmic.write_memory(word, &loaded).unwrap();
    steps(pc, 2);
    assert_eq!(get(&*dynarmic, arm::CORE[3]), 0);
}

#[test]
fn thumb_snapshot_inside_an_it_block_round_trips() {
    let mut logs = [Box::default(), Box::default()];
    let cpus = backends(SEQUENCE, &mut logs);
    let [unicorn, dynarmic] = &cpus;
    dynarmic.set_armv7a_owner_exclusives(true).unwrap();
    run(&**unicorn, SEQUENCE_ENTRIES, SEQUENCE_END);
    // Stop after the ITT at 0x1024: both of its instructions are pending.
    dynarmic
        .run(Run {
            begin: CODE.into(),
            until: None,
            watchdog_us: 0,
            instructions: Some(13),
        })
        .unwrap();
    let cpsr = get(&**dynarmic, arm::CPSR);
    assert_eq!(
        (get(&**dynarmic, Register::Pc), cpsr & 0x0600_fc20),
        (0x1026, 0x1c20)
    );
    let bytes = dynarmic.snapshot(None).unwrap().export().unwrap();
    let finish = || {
        dynarmic
            .run(Run {
                begin: 0x1027,
                until: None,
                watchdog_us: 0,
                instructions: Some(SEQUENCE_ENTRIES - 13),
            })
            .unwrap();
        assert_same_state(&**unicorn, &**dynarmic);
    };
    finish();
    // Restore into the same core and finish the sequence again.
    let saved = dynarmic.import_snapshot(&bytes).unwrap();
    dynarmic.restore(&*saved).unwrap();
    assert_eq!(
        (get(&**dynarmic, Register::Pc), get(&**dynarmic, arm::CPSR)),
        (0x1026, cpsr)
    );
    // The first pass stored r1-r4 here; the second stores them again.
    dynarmic.write_memory(RAM.into(), &[0; 16]).unwrap();
    finish();
    assert_eq!(logs[1].device[5..], logs[0].device[..]);
}

#[test]
fn irq_entry_from_an_it_block_saves_and_restores_thumb_state() {
    const PROGRAM: &[u16] = &[
        0x0001, 0xe28f, // add r0, pc, #1
        0xff10, 0xe12f, // bx r0
        0x2101, // 0x1008: movs r1, #1
        0x2901, // cmp r1, #1
        0xbf04, // itt eq
        0x3101, // 0x100e: addeq r1, #1
        0x3102, // addeq r1, #2
        0xe7fe, // 0x1012: b .
    ];
    const ARM_HANDLER: [u32; 3] = [
        0xe14f_4000, // mrs r4, spsr
        0xe1a0_500e, // mov r5, lr
        0xe25e_f004, // subs pc, lr, #4
    ];
    const THUMB_HANDLER: [u16; 5] = [
        0xf3ff, 0x8400, // mrs r4, spsr
        0x4675, // mov r5, lr
        0xf3de, 0x8f04, // subs pc, lr, #4
    ];
    for thumb_handler in [false, true] {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0, 0x4000, 7).unwrap();
        let code: Vec<u8> = PROGRAM.iter().flat_map(|half| half.to_le_bytes()).collect();
        cpu.write_memory(CODE.into(), &code).unwrap();
        let handler: Vec<u8> = if thumb_handler {
            THUMB_HANDLER
                .iter()
                .flat_map(|half| half.to_le_bytes())
                .collect()
        } else {
            ARM_HANDLER
                .iter()
                .flat_map(|word| word.to_le_bytes())
                .collect()
        };
        cpu.write_memory(0x18, &handler).unwrap();
        let sctlr = arm::Coprocessor {
            cp: 15,
            opc1: 0,
            crn: 1,
            crm: 0,
            opc2: 0,
            secure: 0,
            wide: false,
        };
        let value = cpu.coprocessor(sctlr, None).unwrap();
        cpu.coprocessor(sctlr, Some(value | u64::from(thumb_handler) << 30))
            .unwrap();
        put(&cpu, arm::CPSR, 0x153); // Supervisor, IRQs unmasked.
        let run = |begin: u32, instructions| {
            cpu.run(Run {
                begin: begin.into(),
                until: None,
                watchdog_us: 0,
                instructions: Some(instructions),
            })
            .unwrap();
        };
        // Up to the ITT's first conditional instruction.
        run(CODE, 5);
        let interrupted = get(&cpu, arm::CPSR);
        assert_eq!(
            (get(&cpu, Register::Pc), interrupted),
            (0x100e, 0x6000_0573)
        );
        cpu.set_interrupt(fujimod_emulator_cpu::Interrupt::Irq, true)
            .unwrap();
        // The entry ends the run; then MRS and MOV in the handler.
        run(0x100f, 2);
        assert_eq!(get(&cpu, Register::Pc), 0x18);
        run(0x18 | u32::from(thumb_handler), 2);
        assert_eq!(
            get(&cpu, Register::Pc),
            0x18 + if thumb_handler { 6 } else { 8 }
        );
        assert_eq!(
            get(&cpu, arm::CPSR) & 0x3f,
            0x12 | u32::from(thumb_handler) << 5
        );
        assert_eq!(
            (get(&cpu, arm::CORE[4]), get(&cpu, arm::CORE[5])),
            (interrupted, 0x1012)
        );
        cpu.set_interrupt(fujimod_emulator_cpu::Interrupt::Irq, false)
            .unwrap();
        // The return resumes the IT block: both additions execute.
        run(get(&cpu, Register::Pc) | u32::from(thumb_handler), 3);
        assert_eq!(get(&cpu, Register::Pc), 0x1012);
        assert_eq!(
            (get(&cpu, arm::CORE[1]), get(&cpu, arm::CPSR)),
            (4, 0x6000_0173)
        );
    }
}

/// Every RFE and SRS form as (increment, before, writeback). Thumb has
/// decrement-before and increment-after only.
fn frame_forms(thumb: bool) -> Vec<(bool, bool, bool)> {
    let mut forms = Vec::new();
    for increment in [false, true] {
        for before in [false, true] {
            if !thumb || increment != before {
                forms.extend([false, true].map(|writeback| (increment, before, writeback)));
            }
        }
    }
    forms
}

/// The two halfwords of an RFE (`load`, base r4) or an SRS to the Supervisor
/// stack.
fn frame_instruction(
    thumb: bool,
    load: bool,
    (increment, before, writeback): (bool, bool, bool),
) -> [u16; 2] {
    let w = u32::from(writeback);
    if thumb {
        let first = if increment { 0xe980 } else { 0xe800 } | w << 5;
        return if load {
            [(first | 0x14) as u16, 0xc000]
        } else {
            [(first | 0x0d) as u16, 0xc013]
        };
    }
    let word = u32::from(before) << 24
        | u32::from(increment) << 23
        | w << 21
        | if load { 0xf814_0a00 } else { 0xf84d_0513 };
    [word as u16, (word >> 16) as u16]
}

const FRAME_BASE: u32 = RAM + 0x10;

fn frame_address((increment, before, _): (bool, bool, bool)) -> u32 {
    match (increment, before) {
        (true, false) => FRAME_BASE,
        (true, true) => FRAME_BASE + 4,
        (false, false) => FRAME_BASE - 4,
        (false, true) => FRAME_BASE - 8,
    }
}

fn step_frame(cpu: &dyn Cpu, thumb: bool) {
    cpu.run(Run {
        begin: (CODE | u32::from(thumb)).into(),
        until: None,
        watchdog_us: 0,
        instructions: Some(1),
    })
    .unwrap();
}

#[test]
fn srs_stores_the_return_state_like_unicorn() {
    for thumb in [false, true] {
        for form in frame_forms(thumb) {
            // From IRQ mode to another mode's stack, then to its own.
            for mode in [0x1d2, 0x1d3] {
                let mut logs = [Box::default(), Box::default()];
                let cpus = backends(&frame_instruction(thumb, false, form), &mut logs);
                for cpu in &cpus {
                    put(&**cpu, arm::CORE[13], FRAME_BASE);
                    put(&**cpu, arm::CPSR, mode | u32::from(thumb) << 5);
                    put(&**cpu, arm::CORE[14], 0x1234_5678);
                    put(&**cpu, arm::SPSR, 0x6000_0030);
                    step_frame(&**cpu, thumb);
                }
                assert_same_state(&*cpus[0], &*cpus[1]);
                let mut frame = [0; 8];
                cpus[1]
                    .read_memory(frame_address(form).into(), &mut frame)
                    .unwrap();
                assert_eq!(
                    u64::from_le_bytes(frame),
                    0x6000_0030_1234_5678,
                    "thumb {thumb} {form:?} mode {mode:#x}"
                );
                for cpu in &cpus {
                    put(&**cpu, arm::CPSR, 0x1d3);
                }
                assert_same_state(&*cpus[0], &*cpus[1]);
                let expected = match form {
                    (_, _, false) => FRAME_BASE,
                    (true, _, true) => FRAME_BASE + 8,
                    (false, _, true) => FRAME_BASE - 8,
                };
                assert_eq!(get(&*cpus[1], arm::CORE[13]), expected);
            }
        }
    }
}

/// Run an RFE at CODE, base r4, from IRQ mode with `status` and `pc` in its
/// frame, then `more` instructions.
fn return_from(cpu: &dyn Cpu, thumb: bool, address: u32, [pc, status]: [u32; 2], more: usize) {
    let frame = u64::from(status) << 32 | u64::from(pc);
    cpu.write_memory(address.into(), &frame.to_le_bytes())
        .unwrap();
    put(cpu, arm::CPSR, 0x1d2 | u32::from(thumb) << 5);
    put(cpu, arm::CORE[4], FRAME_BASE);
    cpu.run(Run {
        begin: (CODE | u32::from(thumb)).into(),
        until: None,
        watchdog_us: 0,
        instructions: Some(1 + more),
    })
    .unwrap();
}

#[test]
fn rfe_restores_the_whole_status_like_unicorn() {
    for thumb in [false, true] {
        for form in frame_forms(thumb) {
            // ARM Supervisor with interrupts masked, ARM User with them
            // unmasked, and Thumb Supervisor.
            for frame in [
                [0x1100, 0x6000_01d3],
                [0x1100, 0x8000_0010],
                [0x1102, 0x4000_0033],
            ] {
                let mut logs = [Box::default(), Box::default()];
                let cpus = backends(&frame_instruction(thumb, true, form), &mut logs);
                for cpu in &cpus {
                    return_from(&**cpu, thumb, frame_address(form), frame, 0);
                }
                let [unicorn, dynarmic] = &cpus;
                assert_eq!(registers(&**dynarmic), registers(&**unicorn));
                let status = get(&**dynarmic, arm::CPSR);
                assert_eq!(status, get(&**unicorn, arm::CPSR));
                assert_eq!([get(&**dynarmic, Register::Pc), status], frame);
            }
        }
    }
}

/// Unicorn loses ITSTATE when the RFE itself is a Thumb instruction and then
/// executes what the block skips, so only the ARM form is compared with it.
#[test]
fn rfe_returns_into_the_middle_of_an_it_block() {
    // T, Z and a pending NE with the IRQ mask clear and the FIQ mask set.
    const STATUS: u32 = 0x4000_1873;
    for thumb in [false, true] {
        for more in [0, 1] {
            let mut logs = [Box::default(), Box::default()];
            let cpus = backends(
                &frame_instruction(thumb, true, (true, false, true)),
                &mut logs,
            );
            for cpu in &cpus {
                // addne r1, #1
                cpu.write_memory(0x1102, &0x3101u16.to_le_bytes()).unwrap();
                return_from(&**cpu, thumb, FRAME_BASE, [0x1102, STATUS], more);
            }
            let [unicorn, dynarmic] = &cpus;
            let status = get(&**dynarmic, arm::CPSR);
            assert_eq!(status, if more == 0 { STATUS } else { 0x4000_0073 });
            assert_eq!(get(&**dynarmic, arm::CORE[1]), 0);
            assert_eq!(get(&**dynarmic, Register::Pc), 0x1102 + 2 * more as u32);
            if !thumb {
                assert_eq!(registers(&**dynarmic), registers(&**unicorn));
                assert_eq!(status, get(&**unicorn, arm::CPSR));
            }
        }
    }
}

#[test]
fn an_interrupt_pending_at_rfe_is_taken_before_the_next_instruction() {
    for thumb in [false, true] {
        for frame in [[0x1100, 0x6000_0153], [0x1102, 0x4000_1873]] {
            let cpu = Core::new(Model::CortexA7).unwrap();
            cpu.map_zeroed(0, 0x4000, 7).unwrap();
            for (index, half) in frame_instruction(thumb, true, (true, false, true))
                .into_iter()
                .enumerate()
            {
                cpu.write_memory(u64::from(CODE) + index as u64 * 2, &half.to_le_bytes())
                    .unwrap();
            }
            cpu.set_interrupt(fujimod_emulator_cpu::Interrupt::Irq, true)
                .unwrap();
            return_from(&cpu, thumb, FRAME_BASE, frame, 1);
            assert_eq!(get(&cpu, Register::Pc), 0x18);
            assert_eq!(get(&cpu, arm::CPSR) & 0xff, 0xd2 | frame[1] & 0x40);
            assert_eq!(get(&cpu, arm::SPSR), frame[1]);
            assert_eq!(get(&cpu, arm::CORE[14]), frame[0] + 4);
        }
    }
}

#[test]
fn undefined_return_state_forms_refuse_without_a_register_change() {
    let up = (true, false, true);
    for thumb in [false, true] {
        for (load, mode, base, status, reason) in [
            (true, 0x10, FRAME_BASE, 0x1d3, "User mode"),
            (false, 0x10, FRAME_BASE, 0x1d3, "User mode"),
            (false, 0x1f, FRAME_BASE, 0x1d3, "do not have an SPSR"),
            (true, 0x12, FRAME_BASE, 0x1d5, "ARM mode 0x15"),
            (true, 0x12, FRAME_BASE + 2, 0x1d3, "aligned"),
        ] {
            refuses(
                frame_instruction(thumb, load, up),
                [mode, base, status],
                thumb,
                reason,
            );
        }
        // SRS to the stack of a mode that does not exist, and RFE from PC.
        let mut srs = frame_instruction(thumb, false, up);
        srs[usize::from(thumb)] += 2;
        refuses(srs, [0x12, FRAME_BASE, 0], thumb, "ARM mode 0x15");
        let mut rfe = frame_instruction(thumb, true, up);
        rfe[usize::from(!thumb)] |= 0xf;
        refuses(rfe, [0x12, FRAME_BASE, 0], thumb, "RFE base");
    }
}

fn refuses(instruction: [u16; 2], [mode, base, status]: [u32; 3], thumb: bool, reason: &str) {
    let cpu = Core::new(Model::CortexA7).unwrap();
    cpu.map_zeroed(0, 0x4000, 7).unwrap();
    for (index, half) in instruction.into_iter().enumerate() {
        cpu.write_memory(u64::from(CODE) + index as u64 * 2, &half.to_le_bytes())
            .unwrap();
    }
    let frame = u64::from(status) << 32 | 0x1100;
    cpu.write_memory(FRAME_BASE.into(), &frame.to_le_bytes())
        .unwrap();
    put(&cpu, arm::CPSR, 0x1c0 | mode | u32::from(thumb) << 5);
    put(&cpu, arm::CORE[4], base);
    // A PC write selects the state from bit 0.
    put(&cpu, Register::Pc, CODE | u32::from(thumb));
    let before = (registers(&cpu), get(&cpu, arm::CPSR));
    let error = cpu
        .run(Run {
            begin: (CODE | u32::from(thumb)).into(),
            until: None,
            watchdog_us: 0,
            instructions: Some(1),
        })
        .unwrap_err()
        .to_string();
    assert!(error.contains(reason), "{error}");
    assert_eq!((registers(&cpu), get(&cpu, arm::CPSR)), before);
    let mut memory = [0; 8];
    cpu.read_memory(FRAME_BASE.into(), &mut memory).unwrap();
    assert_eq!(u64::from_le_bytes(memory), frame);
}

#[test]
fn a_missing_translation_of_the_frame_enters_the_data_abort() {
    for thumb in [false, true] {
        for load in [false, true] {
            // Only the second word of the frame is outside the first section.
            for base in [0x10_0000, 0xf_fffc] {
                let mut logs = [Box::default(), Box::default()];
                let instruction = frame_instruction(thumb, load, (true, false, true));
                let [_, cpu] = backends(&instruction, &mut logs);
                cpu.map_zeroed(0x4000, 0x4000, 7).unwrap();
                cpu.write_memory(0x4000, &0x0c02u32.to_le_bytes()).unwrap();
                let cp15 = |crn, crm, opc2| arm::Coprocessor {
                    cp: 15,
                    opc1: 0,
                    crn,
                    crm,
                    opc2,
                    secure: 0,
                    wide: false,
                };
                for (register, value) in [
                    (cp15(2, 0, 0), 0x4000),
                    (cp15(2, 0, 2), 0),
                    (cp15(3, 0, 0), 1),
                    (cp15(1, 0, 0), 1 << 23 | 1),
                ] {
                    cpu.coprocessor(register, Some(value)).unwrap();
                }
                put(&*cpu, arm::CPSR, 0x1d3 | u32::from(thumb) << 5);
                put(&*cpu, arm::CORE[4], base);
                put(&*cpu, arm::CORE[13], base);
                step_frame(&*cpu, thumb);
                assert_eq!(get(&*cpu, Register::Pc), 0x10);
                assert_eq!(get(&*cpu, arm::CORE[14]), CODE + 8);
                assert_eq!(get(&*cpu, arm::CPSR) & 0x3f, 0x17);
                assert_eq!(cpu.coprocessor(cp15(6, 0, 0), None).unwrap(), 0x10_0000);
                assert_eq!(
                    cpu.coprocessor(cp15(5, 0, 0), None).unwrap(),
                    if load { 5 } else { 0x805 }
                );
                assert_eq!(get(&*cpu, arm::CORE[4]), base);
                put(&*cpu, arm::CPSR, 0x1d3);
                assert_eq!(get(&*cpu, arm::CORE[13]), base);
            }
        }
    }
}

/// Push and pop in both widths and as single transfers with writeback, a
/// literal load, LDRD and STRD, STMIA and LDMIA, a call that returns with
/// LDR PC, a table branch, device accesses in the middle of straight-line
/// code and in an IT block, a wide instruction at an odd halfword, and a
/// POP that returns to ARM state.
const BLOCKS: &[u16] = &[
    0xd000, 0xe303, // 0x1000: movw sp, #0x3000
    0x6000, 0xe300, // 0x1004: movw r6, #0
    0x6000, 0xe348, // 0x1008: movt r6, #0x8000
    0xe074, 0xe28f, // 0x100c: add lr, pc, #116 (end_arm)
    0x0001, 0xe28f, // 0x1010: add r0, pc, #1
    0xff10, 0xe12f, // 0x1014: bx r0
    0xb530, // 0x1018: push {r4, r5, lr}
    0x2403, // 0x101a: movs r4, #3
    0x4914, // 0x101c: ldr r1, [pc, #0x50] (lit)
    0x6091, // 0x101e: str r1, [r2, #8]
    0x6893, // 0x1020: ldr r3, [r2, #8]
    0x191b, // 0x1022: adds r3, r3, r4
    0xe9c2, 0x3404, // 0x1024: strd r3, r4, [r2, #16]
    0xe9d2, 0x7804, // 0x1028: ldrd r7, r8, [r2, #16]
    0xf84d, 0x4d04, // 0x102c: str r4, [sp, #-4]!
    0xf85d, 0x9b04, // 0x1030: ldr r9, [sp], #4
    0xe92d, 0x0380, // 0x1034: push.w {r7, r8, r9}
    0xe8bd, 0x1c00, // 0x1038: pop.w {r10, r11, r12}
    0xc218, // 0x103c: stmia r2!, {r3, r4}
    0x3a08, // 0x103e: subs r2, #8
    0xca24, // 0x1040: ldmia r2, {r2, r5}
    0xf242, 0x0200, // 0x1042: movw r2, #0x2000
    0xf000, 0xf815, // 0x1046: bl func
    0x2001, // 0x104a: movs r0, #1
    0xe8df, 0xf000, // 0x104c: tbb [pc, r0]
    0x0201, // 0x1050: table: case0, case1
    0x3464, // 0x1052 case0: adds r4, #100
    0x3401, // 0x1054 case1: adds r4, #1
    0x8871, // 0x1056: ldrh r1, [r6, #2]
    0x2c04, // 0x1058: cmp r4, #4
    0xbf0c, // 0x105a: ite eq
    0x60b4, // 0x105c: streq r4, [r6, #8]
    0x60f4, // 0x105e: strne r4, [r6, #12]
    0x6870, // 0x1060: ldr r0, [r6, #4]
    0xea6f, 0x0100, // 0x1062: mvn.w r1, r0
    0x5d10, // 0x1066: ldrb r0, [r2, r4]
    0xf9b2, 0x1002, // 0x1068: ldrsh.w r1, [r2, #2]
    0xbf00, // 0x106c: nop
    0xbd30, // 0x106e: pop {r4, r5, pc}
    0x5678, 0x1234, // 0x1070 lit: .word 0x12345678
    0xb500, // 0x1074 func: push {lr}
    0x6810, // 0x1076: ldr r0, [r2]
    0x3001, // 0x1078: adds r0, #1
    0x6010, // 0x107a: str r0, [r2]
    0xb108, // 0x107c: cbz r0, skip
    0x466d, // 0x107e: mov r5, sp
    0x682d, // 0x1080: ldr r5, [r5]
    0xf85d, 0xfb04, // 0x1082 skip: ldr pc, [sp], #4
    0xbf00, // 0x1086: nop
    0xa001, 0xe28a, // 0x1088 end_arm: add r10, r10, #1
    0xf000, 0xe320, // 0x108c: nop
];
const BLOCKS_END: u32 = 0x108c;

/// How a test drives a processor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Drive {
    Unicorn,
    /// Dynarmic with an observer of every instruction, which steps them all.
    Stepped,
    /// Dynarmic free to run translated blocks.
    Blocks,
}

unsafe fn ignore_entry(_: u64, _: u32, _: *mut c_void) {}

fn drive(kind: Drive) -> Box<dyn Cpu> {
    if kind == Drive::Unicorn {
        return Box::new(
            Library::linked()
                .unwrap()
                .open(Model::CortexA7, 1 << 20)
                .unwrap(),
        );
    }
    let cpu = Box::new(Core::new(Model::CortexA7).unwrap());
    if kind == Drive::Stepped {
        unsafe {
            cpu.install_hook(Hook::Instruction {
                callback: ignore_entry,
                data: std::ptr::null_mut(),
                range: HookRange::All,
            })
        }
        .unwrap();
    }
    cpu
}

const DRIVES: [Drive; 3] = [Drive::Unicorn, Drive::Stepped, Drive::Blocks];
const DYNARMIC: [Drive; 2] = [Drive::Stepped, Drive::Blocks];

/// Run up to `instructions` more from where `cpu` stands. Each run of a
/// Dynarmic processor without observers may use translated blocks.
fn advance(cpu: &dyn Cpu, instructions: usize) -> Result<fujimod_emulator_cpu::Exit, String> {
    cpu.set_loop_window(true).unwrap();
    let thumb = (get(cpu, arm::CPSR) >> 5) & 1;
    cpu.run(Run {
        begin: (get(cpu, Register::Pc) | thumb).into(),
        until: None,
        watchdog_us: 0,
        instructions: Some(instructions),
    })
    .map_err(|error| error.to_string())
}

/// Everything a test compares after a run: registers, CPSR, SPSR, the
/// run's instruction count, RAM with the stack, and the device accesses
/// with the count each one saw.
#[derive(Debug, PartialEq, Eq)]
struct State {
    registers: [u32; 16],
    status: [u32; 2],
    progress: Option<u64>,
    memory: Vec<u8>,
    device: Vec<(bool, u64, u32, u64)>,
    device_progress: Vec<Option<u64>>,
}

fn state(cpu: &dyn Cpu, log: &Log) -> State {
    let mut memory = vec![0; 0x1000];
    cpu.read_memory(RAM.into(), &mut memory).unwrap();
    State {
        registers: registers(cpu),
        status: [get(cpu, arm::CPSR), get(cpu, arm::SPSR)],
        progress: cpu.instruction_progress(),
        memory,
        device: log.device.clone(),
        device_progress: log.progress.clone(),
    }
}

/// The instructions `program` enters from CODE before it reaches `end`.
fn entries_to(program: &[u16], end: u32) -> usize {
    let mut log = Box::<Log>::default();
    let cpu = drive(Drive::Unicorn);
    prepare(&*cpu, program, CODE, &mut log);
    unsafe {
        cpu.install_hook(Hook::Instruction {
            callback: entered,
            data: (&raw mut *log).cast(),
            range: HookRange::All,
        })
    }
    .unwrap();
    cpu.run(Run {
        begin: CODE.into(),
        until: Some(end.into()),
        watchdog_us: 0,
        instructions: Some(10_000),
    })
    .unwrap();
    assert_eq!(get(&*cpu, Register::Pc), end);
    log.entries.len()
}

/// Run `program` to `end` in two runs, split after every possible number
/// of instructions, on each of `drives`; `setup` prepares a processor.
/// After either run every drive is in the same state: a budget that ends
/// inside a translated block, inside an IT block or on an instruction the
/// step path owns leaves exactly what stepping leaves, and the second run
/// resumes from it.
fn every_budget(program: &[u16], end: u32, drives: &[Drive], setup: impl Fn(&dyn Cpu, Drive)) {
    let entries = entries_to(program, end);
    for first in 1..=entries {
        let mut states = Vec::new();
        for &kind in drives {
            let mut log = Box::<Log>::default();
            let cpu = drive(kind);
            prepare(&*cpu, program, CODE, &mut log);
            setup(&*cpu, kind);
            put(&*cpu, Register::Pc, CODE);
            advance(&*cpu, first).unwrap();
            let middle = state(&*cpu, &log);
            if first < entries {
                advance(&*cpu, entries - first).unwrap();
            }
            assert_eq!(get(&*cpu, Register::Pc), end, "{kind:?} split {first}");
            states.push((middle, state(&*cpu, &log)));
        }
        for (kind, other) in drives.iter().zip(&states).skip(1) {
            let reference = &states[0];
            // Counts are per run, and Unicorn keeps none here.
            let comparable = |state: &State| {
                let mut state = State {
                    registers: state.registers,
                    status: state.status,
                    progress: state.progress,
                    memory: state.memory.clone(),
                    device: state.device.clone(),
                    device_progress: state.device_progress.clone(),
                };
                if drives[0] == Drive::Unicorn {
                    state.progress = None;
                    state.device_progress.clear();
                }
                state
            };
            assert_eq!(
                comparable(&other.0),
                comparable(&reference.0),
                "{kind:?} after {first} of {entries}"
            );
            assert_eq!(
                comparable(&other.1),
                comparable(&reference.1),
                "{kind:?} after {first} and the rest of {entries}"
            );
        }
        // The two Dynarmic drives agree on the counts as well.
        if let [.., stepped, blocks] = &states[..]
            && drives.ends_with(&DYNARMIC)
        {
            assert_eq!(blocks, stepped, "counts after {first} of {entries}");
        }
    }
}

#[test]
fn thumb_blocks_match_stepping_and_unicorn_at_every_budget() {
    every_budget(SEQUENCE, SEQUENCE_END, &DRIVES, |_, _| ());
    every_budget(BLOCKS, BLOCKS_END, &DRIVES, |_, _| ());
}

#[test]
fn status_operations_between_thumb_blocks_match_at_every_budget() {
    every_budget(SYSTEM, SYSTEM_END, &DRIVES, |_, _| ());
}

#[test]
fn exclusives_between_thumb_blocks_match_at_every_budget() {
    every_budget(EXCLUSIVE, EXCLUSIVE_END, &DRIVES, |cpu, kind| {
        if kind != Drive::Unicorn {
            let monitors = exclusive::Shared::default();
            let owner = monitors.lock().unwrap().register(64).unwrap();
            cpu.set_armv7a_owner_exclusives(true).unwrap();
            cpu.set_armv7a_exclusive_context(monitors, owner);
        }
    });
}

/// The stepped and the translated Dynarmic processor with `program` at
/// `base`, after `setup`, run for `instructions` from `base`; each one's
/// result and state. Both end in the same state.
fn dynarmic_pair(
    program: &[u16],
    base: u32,
    instructions: usize,
    setup: impl Fn(&dyn Cpu, &mut Log),
    extra: impl Fn(&dyn Cpu) -> Vec<u64>,
) -> (Result<fujimod_emulator_cpu::Exit, String>, State, Vec<u64>) {
    let mut results = DYNARMIC.map(|kind| {
        let mut log = Box::<Log>::default();
        let cpu = drive(kind);
        prepare(&*cpu, program, base, &mut log);
        setup(&*cpu, &mut log);
        put(&*cpu, Register::Pc, base);
        let exit = advance(&*cpu, instructions);
        let entries = cpu.exception_entries().unwrap();
        let mut more = extra(&*cpu);
        more.extend([
            entries.irq,
            entries.undefined,
            entries.data_abort,
            entries.prefetch_abort,
        ]);
        (
            exit.map_err(|error| error.to_string()),
            state(&*cpu, &log),
            more,
        )
    });
    let [stepped, blocks] = &mut results;
    let same_exit = match (&stepped.0, &blocks.0) {
        (Ok(a), Ok(b)) => std::mem::discriminant(a) == std::mem::discriminant(b),
        (Err(a), Err(b)) => a == b,
        _ => false,
    };
    assert!(same_exit, "exits differ");
    assert_eq!(blocks.1, stepped.1);
    assert_eq!(blocks.2, stepped.2);
    let [_, blocks] = results;
    blocks
}

/// RAM under the end of the first megabyte.
fn high_ram(cpu: &dyn Cpu) {
    cpu.map_zeroed(0xf_f000, 0x1000, 7).unwrap();
    cpu.write_memory(0xf_ffe0, &[0x5a; 0x20]).unwrap();
}

/// One section of flat translation at address zero, so that 0x10_0000 and
/// above have none.
fn one_section(cpu: &dyn Cpu) {
    cpu.map_zeroed(0x4000, 0x4000, 7).unwrap();
    cpu.write_memory(0x4000, &0x0c02u32.to_le_bytes()).unwrap();
    for (register, value) in [
        (cp15(2, 0, 0), 0x4000),
        (cp15(2, 0, 2), 0),
        (cp15(3, 0, 0), 1),
        (cp15(1, 0, 0), 1 << 23 | 1),
    ] {
        cpu.coprocessor(register, Some(value)).unwrap();
    }
}

fn cp15(crn: u32, crm: u32, opc2: u32) -> arm::Coprocessor {
    arm::Coprocessor {
        cp: 15,
        opc1: 0,
        crn,
        crm,
        opc2,
        secure: 0,
        wide: false,
    }
}

/// The fault registers, the Supervisor stack pointer and the RAM under the
/// end of the translated section, read in Supervisor mode.
fn abort_state(cpu: &dyn Cpu) -> Vec<u64> {
    let status = get(cpu, arm::CPSR);
    let mut values: Vec<u64> = [cp15(5, 0, 0), cp15(6, 0, 0), cp15(5, 0, 1), cp15(6, 0, 2)]
        .into_iter()
        .map(|register| cpu.coprocessor(register, None).unwrap())
        .collect();
    put(cpu, arm::CPSR, 0x1d3);
    values.push(get(cpu, arm::CORE[13]).into());
    put(cpu, arm::CPSR, status);
    let mut memory = [0; 0x20];
    cpu.read_memory(0xf_ffe0, &mut memory).unwrap();
    values.extend(memory.map(u64::from));
    values
}

#[test]
fn a_data_abort_inside_a_thumb_block_leaves_what_a_stepped_run_leaves() {
    // (instruction, r4, sp): the access, or part of it, has no translation.
    let cases: &[(&[u16], u32, u32)] = &[
        (&[0x6820], 0x10_0000, 0x3000),         // ldr r0, [r4]
        (&[0x6820], 0xf_fffe, 0x3000),          // the same across the boundary
        (&[0x6061], 0xf_fffc, 0x3000),          // str r1, [r4, #4]
        (&[0xf854, 0x0f04], 0xf_fffc, 0x3000),  // ldr r0, [r4, #4]!
        (&[0xf844, 0x1b04], 0x10_0000, 0x3000), // str r1, [r4], #4
        (&[0xf854, 0x0c04], 0x10_0004, 0x3000), // ldr r0, [r4, #-4]
        (&[0xf804, 0x1f01], 0xf_ffff, 0x3000),  // strb r1, [r4, #1]!
        (&[0x5c60], 0xf_fffe, 0x3000),          // ldrb r0, [r4, r1]
        (&[0xb40f], 0, 0x10_0008),              // push {r0-r3}
        (&[0xbc0f], 0, 0xf_fff8),               // pop {r0-r3}
        (&[0xc40b], 0xf_fffc, 0x3000),          // stmia r4!, {r0, r1, r3}
        (&[0xcc0b], 0xf_fffc, 0x3000),          // ldmia r4!, {r0, r1, r3}
        (&[0xe914, 0x0003], 0x10_0004, 0x3000), // ldmdb r4, {r0, r1}
        (&[0xe924, 0x0003], 0x10_0004, 0x3000), // stmdb r4!, {r0, r1}
        (&[0xe9d4, 0x0100], 0xf_fffc, 0x3000),  // ldrd r0, r1, [r4]
        (&[0xe8d4, 0xf001], 0xf_fffe, 0x3000),  // tbb [r4, r1]
    ];
    for &(instruction, base, stack) in cases {
        // The access starts a block, or follows two instructions of one
        // that leave Z and C set.
        for lead in [0, 2] {
            let mut program = vec![
                0x0001, 0xe28f, // add r0, pc, #1
                0xff10, 0xe12f, // bx r0
            ];
            program.extend(std::iter::repeat_n(0x3501, lead)); // adds r5, #1
            let at = CODE + 2 * program.len() as u32;
            program.extend(instruction);
            program.extend([0x3101, 0xe7fe]); // adds r1, #1; b .
            let (exit, state, more) = dynarmic_pair(
                &program,
                CODE,
                10,
                |cpu, _| {
                    high_ram(cpu);
                    one_section(cpu);
                    put(cpu, arm::CORE[1], 2);
                    put(cpu, arm::CORE[5], 0xffff_fffe);
                    put(cpu, arm::CORE[3], 0x3333_3333);
                    put(cpu, arm::CORE[4], base);
                    put(cpu, arm::CORE[13], stack);
                },
                abort_state,
            );
            let case = format!("{instruction:04x?} with {lead} before it");
            assert!(exit.is_ok(), "{case}");
            // The abort replaced the instruction: nothing after it ran.
            assert_eq!(state.registers[15], 0x10, "{case}");
            assert_eq!(state.registers[14], at + 8, "{case}");
            assert_eq!(state.status[0] & 0x3f, 0x17, "{case}");
            let flags = if lead == 2 { 0x6000_0000 } else { 0 };
            assert_eq!(state.status[1], 0x1f3 | flags, "{case}");
            assert_eq!(
                state.registers[5],
                0xffff_fffeu32.wrapping_add(lead as u32),
                "{case}"
            );
            // The faulting data access has an entry even though it does not retire.
            assert_eq!(state.progress, Some(3 + lead as u64), "{case}");
            assert_eq!(more[1], 0x10_0000, "DFAR of {case}");
            // One data abort, and the Supervisor stack pointer as it was.
            assert_eq!(more[more.len() - 2..], [1, 0], "{case}");
            assert_eq!(more[4], u64::from(stack), "{case}");
            if !matches!(instruction[0], 0xbc0f | 0xcc0b) {
                // A load of several registers may have loaded some.
                assert_eq!(state.registers[1], 2, "{case}");
                assert_eq!(state.registers[4], base, "{case}");
            }
        }
    }
}

/// Three additions, then MOV.W whose halfwords are on two pages, a wide
/// load at an odd halfword and an addition.
const STRADDLE: &[u16] = &[
    0x0001, 0xe28f, // 0x...f0: add r0, pc, #1
    0xff10, 0xe12f, // 0x...f4: bx r0
    0x3101, // 0x...f8: adds r1, #1
    0x3101, // 0x...fa: adds r1, #1
    0x3101, // 0x...fc: adds r1, #1
    0xf04f, 0x0307, // 0x...fe: mov.w r3, #7
    0xf8d2, 0x4004, // 0x...02: ldr.w r4, [r2, #4]
    0x3101, // 0x...06: adds r1, #1
    0xe7fe, // 0x...08: b .
];

#[test]
fn a_wide_thumb_instruction_across_a_page_boundary_runs_in_a_block() {
    // Unicorn, stepping and blocks agree after every number of instructions.
    for instructions in 1..=8 {
        let states = DRIVES.map(|kind| {
            let mut log = Box::<Log>::default();
            let cpu = drive(kind);
            prepare(&*cpu, STRADDLE, 0x2ff0, &mut log);
            put(&*cpu, Register::Pc, 0x2ff0);
            advance(&*cpu, instructions).unwrap();
            (registers(&*cpu), get(&*cpu, arm::CPSR))
        });
        assert_eq!(states[1], states[0], "stepped, {instructions}");
        assert_eq!(states[2], states[0], "blocks, {instructions}");
        if instructions == 8 {
            assert_eq!(states[2].0[1..5], [4, RAM, 7, 0x0807_0605]);
        }
    }
}

#[test]
fn a_wide_thumb_instruction_without_its_second_page_aborts_as_when_stepped() {
    // The second halfword of the MOV.W has no translation.
    let (exit, state, more) = dynarmic_pair(
        &STRADDLE[..8],
        0xf_fff0,
        10,
        |cpu, _| one_section(cpu),
        abort_state,
    );
    assert!(exit.is_ok());
    // A prefetch abort at the instruction, after the three additions.
    assert_eq!(state.registers[15], 0x0c);
    assert_eq!(state.registers[14], 0xf_fffe + 4);
    assert_eq!(state.registers[1], 3);
    assert_eq!(state.registers[3], 0);
    assert_eq!(state.status, [0x1d7, 0x1f3]);
    assert_eq!(state.progress, Some(5));
    assert_eq!(more[3], 0x10_0000, "IFAR");
    // One prefetch abort entered, and counted.
    assert_eq!(more[more.len() - 4..], [0, 0, 0, 1]);
}

#[test]
fn a_wide_thumb_instruction_without_its_second_page_is_refused_as_when_stepped() {
    // No translation tables, and nothing mapped where the second halfword is.
    let results = DYNARMIC.map(|kind| {
        let cpu = drive(kind);
        cpu.map_zeroed(0x1000, 0x1000, 7).unwrap();
        let code: Vec<u8> = STRADDLE
            .iter()
            .flat_map(|half| half.to_le_bytes())
            .collect();
        cpu.write_memory(0x1ff0, &code[..16]).unwrap();
        put(&*cpu, arm::CPSR, 0x1d3);
        put(&*cpu, Register::Pc, 0x1ff0);
        let error = advance(&*cpu, 10).unwrap_err();
        (
            error,
            registers(&*cpu),
            get(&*cpu, arm::CPSR),
            cpu.instruction_progress(),
        )
    });
    assert_eq!(results[1], results[0]);
    let (_, registers, status, progress) = &results[1];
    assert_eq!((registers[15], registers[1], registers[3]), (0x1ffe, 3, 0));
    assert_eq!((*status, *progress), (0x1f3, Some(5)));
}

/// Two passes over an instruction; the first stores another one over it.
/// A branch separates the store from the rewritten instruction.
const REWRITE_AFTER_A_BRANCH: &[u16] = &[
    0xe020, 0xe28f, // 0x1000: add lr, pc, #32 (end_arm)
    0x0001, 0xe28f, // 0x1004: add r0, pc, #1
    0xff10, 0xe12f, // 0x1008: bx r0
    0xf242, 0x1301, // 0x100c: movw r3, #0x2101 (movs r1, #1)
    0xa501, // 0x1010: adr r5, patch
    0x3401, // 0x1012 again: adds r4, #1
    0x802b, // 0x1014: strh r3, [r5]
    0xe7ff, // 0x1016: b patch
    0x2101, // 0x1018 patch: movs r1, #1
    0x187f, // 0x101a: adds r7, r7, r1
    0xf242, 0x1307, // 0x101c: movw r3, #0x2107 (movs r1, #7)
    0x2c02, // 0x1020: cmp r4, #2
    0xd1f6, // 0x1022: bne again
    0x4770, // 0x1024: bx lr
    0xbf00, // 0x1026: nop
    0xf000, 0xe320, // 0x1028 end_arm: nop
];

/// The same, with the store at the entry of the block that holds the
/// rewritten instruction.
const REWRITE_IN_ONE_BLOCK: &[u16] = &[
    0xe024, 0xe28f, // 0x1000: add lr, pc, #36 (end_arm)
    0x0001, 0xe28f, // 0x1004: add r0, pc, #1
    0xff10, 0xe12f, // 0x1008: bx r0
    0xf242, 0x1301, // 0x100c: movw r3, #0x2101 (movs r1, #1)
    0xa502, // 0x1010: adr r5, patch
    0x3401, // 0x1012 again: adds r4, #1
    0xe7ff, // 0x1014: b store
    0x802b, // 0x1016 store: strh r3, [r5]
    0xbf00, // 0x1018: nop
    0xbf00, // 0x101a: nop
    0x2101, // 0x101c patch: movs r1, #1
    0x187f, // 0x101e: adds r7, r7, r1
    0xf242, 0x1307, // 0x1020: movw r3, #0x2107 (movs r1, #7)
    0x2c02, // 0x1024: cmp r4, #2
    0xd1f4, // 0x1026: bne again
    0x4770, // 0x1028: bx lr
    0xbf00, // 0x102a: nop
    0xf000, 0xe320, // 0x102c end_arm: nop
];

#[test]
fn thumb_code_rewritten_at_run_time_is_translated_again() {
    every_budget(REWRITE_AFTER_A_BRANCH, 0x1028, &DRIVES, |_, _| ());
    // Unicorn finishes the translation it is in with the old instruction;
    // Dynarmic runs the stored one, stepped or not.
    every_budget(REWRITE_IN_ONE_BLOCK, 0x102c, &DYNARMIC, |_, _| ());
    for (program, end) in [
        (REWRITE_AFTER_A_BRANCH, 0x1028),
        (REWRITE_IN_ONE_BLOCK, 0x102c),
    ] {
        let mut log = Box::<Log>::default();
        let cpu = drive(Drive::Blocks);
        prepare(&*cpu, program, CODE, &mut log);
        put(&*cpu, Register::Pc, CODE);
        advance(&*cpu, entries_to(program, end)).unwrap();
        assert_eq!(get(&*cpu, Register::Pc), end);
        // The first pass added 1, the second the stored 7.
        assert_eq!(get(&*cpu, arm::CORE[7]), 8);
    }
}

#[test]
fn an_interrupt_unmasked_between_thumb_blocks_is_taken_there() {
    const PROGRAM: &[u16] = &[
        0x0001, 0xe28f, // 0x1000: add r0, pc, #1
        0xff10, 0xe12f, // 0x1004: bx r0
        0x3101, // 0x1008: adds r1, #1
        0x3101, // 0x100a: adds r1, #1
        0xb662, // 0x100c: cpsie i
        0x3101, // 0x100e: adds r1, #1
        0x3101, // 0x1010: adds r1, #1
        0xe7fe, // 0x1012: b .
    ];
    let (exit, state, more) = dynarmic_pair(
        PROGRAM,
        CODE,
        20,
        |cpu, _| {
            cpu.set_interrupt(fujimod_emulator_cpu::Interrupt::Irq, true)
                .unwrap()
        },
        |_| Vec::new(),
    );
    assert!(exit.is_ok());
    // Taken after CPSIE and before the addition that follows it.
    assert_eq!(state.registers[15], 0x18);
    assert_eq!(state.registers[14], 0x100e + 4);
    assert_eq!(state.registers[1], 2);
    assert_eq!(state.status, [0x1d2, 0x173]);
    assert_eq!(state.progress, Some(5));
    assert_eq!(more, [1, 0, 0, 0]);
}

#[test]
fn an_interrupt_a_device_store_raises_inside_a_thumb_block_waits_as_when_stepped() {
    const PROGRAM: &[u16] = &[
        0x6000, 0xe300, // 0x1000: movw r6, #0
        0x6000, 0xe348, // 0x1004: movt r6, #0x8000
        0x0001, 0xe28f, // 0x1008: add r0, pc, #1
        0xff10, 0xe12f, // 0x100c: bx r0
        0x3101, // 0x1010: adds r1, #1
        0x6031, // 0x1012: str r1, [r6]
        0x3101, // 0x1014: adds r1, #1
        0x3101, // 0x1016: adds r1, #1
        0x3101, // 0x1018: adds r1, #1
        0xe7fe, // 0x101a: b .
    ];
    // The run ends on the store, after it, and long after it.
    for instructions in [6, 7, 8, 40] {
        let (exit, state, more) = dynarmic_pair(
            PROGRAM,
            CODE,
            instructions,
            |cpu, log| {
                log.store_interrupts = true;
                put(cpu, arm::CPSR, 0x153);
            },
            |_| Vec::new(),
        );
        assert!(exit.is_ok());
        // Without a board to recheck the line, the entry waits for the end
        // of the run; the store saw the count of its own entry.
        assert_eq!(state.registers[15], 0x18, "{instructions}");
        assert_eq!(state.progress, Some(instructions as u64));
        assert_eq!(state.device_progress, [Some(6)]);
        assert_eq!(more, [1, 0, 0, 0]);
    }
}

#[test]
fn encodings_the_translator_refuses_end_a_thumb_block_as_when_stepped() {
    for refused in [
        [0xeaa0, 0x0000], // data processing, shifted register, with no such operation
        [0xfb70, 0x0000], // multiply, with no such operation
        [0xfa00, 0x0000], // a register shift without its fixed bits
        [0xf04f, 0x0f07], // mov.w pc, #7
    ] {
        let mut program = vec![
            0x0001, 0xe28f, // add r0, pc, #1
            0xff10, 0xe12f, // bx r0
            0x3101, // adds r1, #1
            0x3101, // adds r1, #1
        ];
        program.extend(refused);
        program.extend([0x3101, 0xe7fe]); // adds r1, #1; b .
        // The pair agrees on how the run ends, the state and the entries.
        let (_, state, _) = dynarmic_pair(&program, CODE, 10, |_, _| (), |_| Vec::new());
        assert!(state.registers[1] >= 2, "{refused:04x?}");
    }
}

/// Accesses under conditions that pass and that fail: two device accesses
/// in one IT block, RAM accesses in both halves of an ITTEE, and PUSH,
/// POP, LDMIA and STMIA taken and skipped.
const IT_BLOCKS: &[u16] = &[
    0xd000, 0xe303, // 0x1000: movw sp, #0x3000
    0x6000, 0xe300, // 0x1004: movw r6, #0
    0x6000, 0xe348, // 0x1008: movt r6, #0x8000
    0xe044, 0xe28f, // 0x100c: add lr, pc, #68 (end_arm)
    0x0001, 0xe28f, // 0x1010: add r0, pc, #1
    0xff10, 0xe12f, // 0x1014: bx r0
    0x2101, // 0x1018: movs r1, #1
    0x2901, // 0x101a: cmp r1, #1
    0xbf04, // 0x101c: itt eq
    0x6833, // 0x101e: ldreq r3, [r6]
    0x6073, // 0x1020: streq r3, [r6, #4]
    0xbf1c, // 0x1022: itt ne
    0x68b4, // 0x1024: ldrne r4, [r6, #8]
    0x60f4, // 0x1026: strne r4, [r6, #12]
    0xbf07, // 0x1028: ittee eq
    0x6815, // 0x102a: ldreq r5, [r2]
    0x6095, // 0x102c: streq r5, [r2, #8]
    0x6857, // 0x102e: ldrne r7, [r2, #4]
    0x60d7, // 0x1030: strne r7, [r2, #12]
    0xbf08, // 0x1032: it eq
    0xb42a, // 0x1034: pusheq {r1, r3, r5}
    0xbf18, // 0x1036: it ne
    0xb414, // 0x1038: pushne {r2, r4}
    0x3101, // 0x103a: adds r1, #1
    0xbf18, // 0x103c: it ne
    0xbcb0, // 0x103e: popne {r4, r5, r7}
    0xbf08, // 0x1040: it eq
    0xbc03, // 0x1042: popeq {r0, r1}
    0xbf14, // 0x1044: ite ne
    0xca09, // 0x1046: ldmne r2!, {r0, r3}
    0xc209, // 0x1048: stmeq r2!, {r0, r3}
    0x2907, // 0x104a: cmp r1, #7
    0xbf1c, // 0x104c: itt ne
    0xf8d6, 0x8010, // 0x104e: ldrne.w r8, [r6, #16]
    0xf842, 0x8b04, // 0x1052: strne r8, [r2], #4
    0x4770, // 0x1056: bx lr
    0xf000, 0xe320, // 0x1058 end_arm: nop
];

#[test]
fn accesses_inside_it_blocks_match_at_every_budget() {
    every_budget(IT_BLOCKS, 0x1058, &DRIVES, |_, _| ());
}

/// `status` with `itstate` in the two fields the CPSR keeps it in.
fn with_itstate(status: u32, itstate: u8) -> u32 {
    let itstate = u32::from(itstate);
    status | (itstate & 3) << 25 | (itstate >> 2) << 10
}

/// What one drive leaves after a run: how the run ended, the state and
/// the exception entries.
type Outcome = (Result<String, String>, State, [u64; 4]);

/// Run `instructions` of `program` at `base` on `kind`, entered in the
/// state `setup` leaves.
fn outcome(
    kind: Drive,
    program: &[u16],
    base: u32,
    instructions: usize,
    setup: &dyn Fn(&dyn Cpu, Drive),
) -> Outcome {
    let mut log = Box::<Log>::default();
    let cpu = drive(kind);
    prepare(&*cpu, program, base, &mut log);
    put(&*cpu, Register::Pc, base);
    setup(&*cpu, kind);
    use fujimod_emulator_cpu::Exit;
    let exit = advance(&*cpu, instructions).map(|exit| match exit {
        Exit::BeforeInstruction(word) => format!("BeforeInstruction({word:#010x})"),
        Exit::Stopped => "Stopped".into(),
        Exit::Hint(_) => "Hint".into(),
        Exit::Trap(_) => "Trap".into(),
        Exit::Timer => "Timer".into(),
        Exit::MProfileExceptionReturn(_) => "MProfileExceptionReturn".into(),
    });
    let entries = cpu.exception_entries().map_or([0; 4], |entries| {
        [
            entries.irq,
            entries.undefined,
            entries.data_abort,
            entries.prefetch_abort,
        ]
    });
    (exit, state(&*cpu, &log), entries)
}

/// The stepped and the translated Dynarmic processor leave the same.
fn same_stepped_and_translated(
    program: &[u16],
    base: u32,
    instructions: usize,
    setup: &dyn Fn(&dyn Cpu, Drive),
    case: &str,
) -> Outcome {
    let stepped = outcome(Drive::Stepped, program, base, instructions, setup);
    let blocks = outcome(Drive::Blocks, program, base, instructions, setup);
    assert_eq!(blocks, stepped, "{case}");
    blocks
}

/// Supervisor mode in Thumb state with the masks set.
const THUMB: u32 = 0x1f3;
const Z: u32 = 0x4000_0000;

#[test]
fn every_itstate_an_exception_return_can_load_runs_as_when_stepped() {
    // An exception return loads any byte into ITSTATE: also a condition
    // with no instructions left, which no IT instruction leaves behind.
    // The first instruction is a multiple transfer, a load, an addition
    // or a wide instruction.
    for first in [&[0xb401][..], &[0x6813], &[0x3101], &[0xf101, 0x0102]] {
        let mut program = first.to_vec();
        program.extend([
            0x3101, // adds r1, #1
            0x6813, // ldr r3, [r2]
            0xb402, // push {r1}
            0x3101, // adds r1, #1
            0xe7fe, // b .
        ]);
        for itstate in 0..=u8::MAX {
            for flags in [0, Z] {
                let status = with_itstate(THUMB | flags, itstate);
                let setup = |cpu: &dyn Cpu, _| {
                    put(cpu, arm::CPSR, status);
                    put(cpu, arm::CORE[13], RAM + 0x800);
                };
                let case = format!("{first:04x?} under ITSTATE {itstate:#04x}, flags {flags:#x}");
                let (exit, state, _) =
                    same_stepped_and_translated(&program, CODE, 5, &setup, &case);
                assert_eq!(exit, Ok("Stopped".into()), "{case}");
                assert_eq!(state.progress, Some(5), "{case}");
                // Unicorn agrees wherever an IT instruction could have
                // left the state.
                if itstate == 0 || (itstate & 15 != 0 && itstate >> 5 != 7) {
                    let unicorn = outcome(Drive::Unicorn, &program, CODE, 5, &setup).1;
                    assert_eq!(
                        (unicorn.registers, unicorn.status, unicorn.memory),
                        (state.registers, state.status, state.memory),
                        "{case}"
                    );
                }
            }
        }
    }
}

/// Every ITSTATE an IT instruction with first condition EQ or NE leaves
/// while instructions of its block remain.
fn it_blocks() -> impl Iterator<Item = u8> {
    (1..32).filter(|itstate| itstate & 15 != 0)
}

#[test]
fn an_instruction_the_translator_refuses_inside_an_it_block_is_stepped() {
    for refused in [
        &[0xeaa0, 0x0000][..], // data processing with no such operation
        &[0xde00],             // udf #0
        &[0xf04f, 0x0f07],     // mov.w pc, #7
        &[0xb658],             // a CPS that changes nothing
        &[0xbf30],             // wfi
        &[0xf3af, 0x8002],     // wfe.w
    ] {
        for itstate in it_blocks() {
            // The instruction is the block's first, or follows up to three
            // of it.
            for lead in 0..4 {
                for flags in [0, Z] {
                    let mut program = vec![0x3101; lead]; // add r1, #1
                    program.extend(refused);
                    program.extend([0x3101, 0x3101, 0x3101, 0x3101, 0xe7fe]);
                    let setup = |cpu: &dyn Cpu, _| {
                        put(cpu, arm::CPSR, with_itstate(THUMB | flags, itstate));
                    };
                    let case = format!(
                        "{refused:04x?} after {lead} under ITSTATE {itstate:#04x}, flags {flags:#x}"
                    );
                    let _ = same_stepped_and_translated(&program, CODE, 7, &setup, &case);
                }
            }
        }
    }
}

#[test]
fn an_access_that_fails_inside_an_it_block_leaves_what_a_stepped_run_leaves() {
    // (instruction, r4, sp)
    let cases: &[(&[u16], u32, u32)] = &[
        (&[0x6820], 0x10_0000, 0x3000),         // ldr r0, [r4]
        (&[0x6061], 0xf_fffc, 0x3000),          // str r1, [r4, #4]
        (&[0xf854, 0x0f04], 0xf_fffc, 0x3000),  // ldr r0, [r4, #4]!
        (&[0xb40f], 0, 0x10_0008),              // push {r0-r3}
        (&[0xbc0f], 0, 0xf_fff8),               // pop {r0-r3}
        (&[0xe9d4, 0x0100], 0xf_fffc, 0x3000),  // ldrd r0, r1, [r4]
        (&[0xe924, 0x0003], 0x10_0004, 0x3000), // stmdb r4!, {r0, r1}
    ];
    for &(instruction, base, stack) in cases {
        for itstate in it_blocks() {
            for lead in 0..4 {
                for flags in [0, Z] {
                    // With a translation table the access aborts; without
                    // one the run refuses it.
                    for translated in [true, false] {
                        let mut program = vec![0x3501; lead]; // add r5, #1
                        program.extend(instruction);
                        program.extend([0x3101, 0x3101, 0x3101, 0xe7fe]);
                        let setup = |cpu: &dyn Cpu, _| {
                            high_ram(cpu);
                            if translated {
                                one_section(cpu);
                            }
                            put(cpu, arm::CORE[1], 2);
                            put(cpu, arm::CORE[4], base);
                            put(cpu, arm::CORE[13], stack);
                            put(cpu, arm::CPSR, with_itstate(THUMB | flags, itstate));
                        };
                        let case = format!(
                            "{instruction:04x?} after {lead} under ITSTATE {itstate:#04x}, \
                             flags {flags:#x}, translated {translated}"
                        );
                        let _ = same_stepped_and_translated(&program, CODE, 6, &setup, &case);
                    }
                }
            }
        }
    }
}

/// Code that runs on from the last addresses to address zero, where a
/// store of an earlier pass has replaced an instruction: Thumb, then ARM.
#[test]
fn code_that_runs_across_the_top_of_the_address_space_is_translated_again() {
    let thumb: (&[u16], &[u16]) = (
        &[
            0x3501, // 0xffffffd0: adds r5, #1
            0x2d02, // cmp r5, #2
            0xbf08, // it eq
            0x803e, // strheq r6, [r7]
            0xe00e, // b 0xfffffff8
            0xbf00, 0xbf00, 0xbf00, 0xbf00, 0xbf00, 0xbf00, 0xbf00, 0xbf00, 0xbf00, 0xbf00, 0xbf00,
            0xbf00, 0xbf00, 0xbf00, 0xbf00, //
            0x3101, // 0xfffffff8: adds r1, #1
            0x3101, 0x3101, 0x3101,
        ],
        &[
            0x3101, // 0: adds r1, #1
            0x3101, // 2: adds r1, #1, which the store makes adds r1, #3
            0x2d03, // cmp r5, #3
            0xd1e3, // bne 0xffffffd0
            0xe7fe, // b .
        ],
    );
    let arm: (&[u16], &[u16]) = (
        &[
            0x5001, 0xe285, // 0xffffffc0: add r5, r5, #1
            0x0002, 0xe355, // cmp r5, #2
            0x6000, 0x0587, // streq r6, [r7]
            0x0007, 0xea00, // b 0xfffffff0
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, //
            0x1001, 0xe281, // 0xfffffff0: add r1, r1, #1
            0x1001, 0xe281, 0x1001, 0xe281, 0x1001, 0xe281,
        ],
        &[
            0x1001, 0xe281, // 0: add r1, r1, #1
            0x1001, 0xe281, // 4: add r1, r1, #1, which the store makes add r1, r1, #3
            0x0003, 0xe355, // cmp r5, #3
            0xffeb, 0x1aff, // bne 0xffffffc0
            0xfffe, 0xeaff, // b .
        ],
    );
    for (status, (high, low), store, replacement) in
        [(THUMB, thumb, 2, 0x3103), (0x1d3, arm, 4, 0xe281_1003)]
    {
        let base = 0u32.wrapping_sub(2 * high.len() as u32);
        let low: Vec<u8> = low.iter().flat_map(|half| half.to_le_bytes()).collect();
        let setup = |cpu: &dyn Cpu, _| {
            cpu.write_memory(0, &low).unwrap();
            put(cpu, arm::CORE[6], replacement);
            put(cpu, arm::CORE[7], store);
            put(cpu, arm::CPSR, status);
        };
        let case = format!("status {status:#x}");
        let (exit, state, _) = same_stepped_and_translated(high, base, 60, &setup, &case);
        assert_eq!(exit, Ok("Stopped".into()), "{case}");
        // Three passes of six additions; the last two add two more each.
        assert_eq!(state.registers[1], 6 + 8 + 8, "{case}");
        let unicorn = outcome(Drive::Unicorn, high, base, 60, &setup).1;
        assert_eq!(unicorn.registers, state.registers, "{case}");
    }
}

#[test]
fn code_in_a_backing_that_is_not_page_aligned_is_translated_again_when_stored_over() {
    // A loop of three passes: store a word at 0x10800, call the function
    // there, then take the word of the next store from r8. The function
    // adds 1 in the first pass and 3 in the others.
    let thumb: (&[u16], [u32; 2]) = (
        &[
            0x603e, // 0x1000: str r6, [r7]
            0x47a0, // blx r4
            0x4646, // mov r6, r8
            0x3501, // adds r5, #1
            0x2d03, // cmp r5, #3
            0xd1f9, // bne 0x1000
            0xe7fe, // b .
        ],
        // adds r1, #1 or #3; bx lr
        [0x4770_3101, 0x4770_3103],
    );
    let arm: (&[u16], [u32; 2]) = (
        &[
            0x6000, 0xe587, // 0x1000: str r6, [r7]
            0xff34, 0xe12f, // blx r4
            0x6008, 0xe1a0, // mov r6, r8
            0x5001, 0xe285, // add r5, r5, #1
            0x0003, 0xe355, // cmp r5, #3
            0xfff9, 0x1aff, // bne 0x1000
            0xfffe, 0xeaff, // b .
        ],
        // add r1, r1, #1 or #3
        [0xe281_1001, 0xe281_1003],
    );
    for (status, (program, function)) in [(THUMB, thumb), (0x1d3, arm)] {
        // The function's host page is the one the guest page starts in,
        // or the next one.
        for offset in [0, 0x800, 0xffc] {
            let layout = std::alloc::Layout::from_size_align(0x3000, 0x1000).unwrap();
            let setup = |cpu: &dyn Cpu, _| {
                // Each processor keeps its backing for the test's lifetime.
                let backing = unsafe { std::alloc::alloc_zeroed(layout) };
                let pointer = std::ptr::NonNull::new(backing.wrapping_add(offset)).unwrap();
                unsafe { cpu.map_backing(0x1_0000, 0x2000, 7, pointer) }.unwrap();
                let mut code = function[0].to_le_bytes().to_vec();
                code.extend(0xe12f_ff1eu32.to_le_bytes()); // bx lr, for ARM
                cpu.write_memory(0x1_0800, &code).unwrap();
                put(cpu, arm::CORE[4], 0x1_0800 | (status >> 5 & 1));
                put(cpu, arm::CORE[6], function[0]);
                put(cpu, arm::CORE[7], 0x1_0800);
                put(cpu, arm::CORE[8], function[1]);
                put(cpu, arm::CPSR, status);
            };
            let case = format!("status {status:#x}, backing offset {offset:#x}");
            let (exit, state, _) = same_stepped_and_translated(program, CODE, 30, &setup, &case);
            assert_eq!(exit, Ok("Stopped".into()), "{case}");
            assert_eq!(state.registers[1], 1 + 3 + 3, "{case}");
        }
    }
}

#[test]
fn thumb_halfwords_that_read_as_a_framework_word_run_as_thumb() {
    // The halfwords of AND r3, r3, #0x20 read as the ARM word of WFIEQ, and
    // those of this BL as the ARM word of CLREX: with the board owning
    // framework instructions and exclusives, they are still what Thumb
    // says they are, on both engines.
    let program = [
        0xf003, 0x0320, // 0x1000: and r3, r3, #0x20
        0x3101, // adds r1, #1
        0xf01f, 0xf57f, // 0x1006: bl 0x420b08
        0x3101, // adds r1, #1
        0xe7fe, // b .
    ];
    for flags in [0, Z] {
        let setup = |cpu: &dyn Cpu, kind: Drive| {
            if kind != Drive::Unicorn {
                let monitors = exclusive::Shared::default();
                let owner = monitors.lock().unwrap().register(64).unwrap();
                cpu.set_armv7a_owner_exclusives(true).unwrap();
                cpu.set_armv7a_exclusive_context(monitors, owner);
            }
            cpu.map_zeroed(0x42_0000, 0x1000, 7).unwrap();
            // bx lr
            cpu.write_memory(0x42_0b08, &0x4770u16.to_le_bytes())
                .unwrap();
            put(cpu, arm::CORE[3], 0xff);
            put(cpu, arm::CPSR, THUMB | flags);
        };
        let case = format!("flags {flags:#x}");
        let (exit, state, _) = same_stepped_and_translated(&program, CODE, 6, &setup, &case);
        assert_eq!(exit, Ok("Stopped".into()), "{case}");
        assert_eq!(
            (state.registers[3], state.registers[1], state.registers[15]),
            (0x20, 2, 0x100c),
            "{case}"
        );
        assert_eq!(state.registers[14], 0x100b, "{case}");
        let unicorn = outcome(Drive::Unicorn, &program, CODE, 6, &setup).1;
        assert_eq!(
            (unicorn.registers, unicorn.status),
            (state.registers, state.status),
            "{case}"
        );
    }
}

#[test]
fn a_backing_that_is_not_word_aligned_is_refused() {
    // Compiled code is found again by the host word that holds it: a
    // guest word in two host words would be found by its first half only.
    let layout = std::alloc::Layout::from_size_align(0x2000, 0x1000).unwrap();
    let backing = unsafe { std::alloc::alloc_zeroed(layout) };
    let cpu = drive(Drive::Blocks);
    for offset in [1, 2, 3] {
        let pointer = std::ptr::NonNull::new(backing.wrapping_add(offset)).unwrap();
        let error = unsafe { cpu.map_backing(0x1_0000, 0x1000, 7, pointer) }.unwrap_err();
        assert!(error.contains("aligned to 4 bytes"), "{error}");
    }
    let pointer = std::ptr::NonNull::new(backing.wrapping_add(4)).unwrap();
    unsafe { cpu.map_backing(0x1_0000, 0x1000, 7, pointer) }.unwrap();
    drop(cpu);
    unsafe { std::alloc::dealloc(backing, layout) };
}

/// One processor that runs many short programs from the same start.
struct Bench {
    cpu: Box<dyn Cpu>,
    log: Box<Log>,
}

impl Bench {
    fn new(kind: Drive) -> Self {
        let mut log = Box::<Log>::default();
        let cpu = drive(kind);
        prepare(&*cpu, &[], CODE, &mut log);
        Self { cpu, log }
    }

    /// Run `instructions` of `program` from CODE under `status`, with
    /// registers that make most accesses reach RAM or the device.
    fn run(&mut self, program: &[u16], status: u32, instructions: usize) -> (String, State) {
        let cpu = &*self.cpu;
        let code: Vec<u8> = program.iter().flat_map(|half| half.to_le_bytes()).collect();
        cpu.write_memory(CODE.into(), &code).unwrap();
        let mut memory = vec![0u8; 0x1000];
        for (index, byte) in memory.iter_mut().enumerate() {
            *byte = index as u8;
        }
        cpu.write_memory(RAM.into(), &memory).unwrap();
        self.log.device.clear();
        self.log.progress.clear();
        // Leave whatever mode the last program reached.
        put(cpu, arm::CPSR, 0x1d3);
        put(cpu, arm::SPSR, 0);
        for (register, value) in [
            RAM + 0x100,
            4,
            RAM + 0x200,
            8,
            RAM + 0x300,
            0x8000_0001,
            DEVICE,
            RAM + 0x400,
            RAM + 0x500,
            3,
            0xffff_fff0,
            RAM + 0x600,
            16,
            RAM + 0x800,
            CODE + 0x41,
        ]
        .into_iter()
        .enumerate()
        {
            put(cpu, arm::CORE[register], value);
        }
        put(cpu, arm::CPSR, status);
        // A PC write selects the state from bit 0.
        put(cpu, Register::Pc, CODE | status >> 5 & 1);
        let exit = match advance(cpu, instructions) {
            Ok(_) => "ran".into(),
            Err(error) => error,
        };
        (exit, state(cpu, &self.log))
    }
}

/// Where each instruction under test stands: outside an IT block, inside
/// one whose condition passes with more to come, as the last of one, and
/// skipped by one. An addition comes before it.
const PLACES: [u32; 4] = [
    THUMB | 0x2000_0000,
    THUMB | Z | 0x0000_1800,           // ITSTATE 0x06 with Z: EQ, EQ, NE
    THUMB | 0x2000_0000 | 0x0000_3000, // ITSTATE 0x0c without Z: EQ, NE
    THUMB | Z | 0x0000_3000,           // ITSTATE 0x0c with Z
];

/// Run `instruction` on both processors in every place and compare what
/// it leaves. This asks nothing of the emulator's own decoder.
fn same_in_every_place(stepped: &mut Bench, blocks: &mut Bench, instruction: &[u16]) {
    let mut program = vec![0x3501]; // adds r5, #1
    program.extend(instruction);
    // adds r5, #1 twice; b .; and at 0x1040, where LR points: b .
    program.extend([0x3501, 0x3501, 0xe7fe]);
    program.resize(0x20, 0xbf00);
    program.push(0xe7fe);
    for status in PLACES {
        let expected = stepped.run(&program, status, 5);
        let found = blocks.run(&program, status, 5);
        assert_eq!(found, expected, "{instruction:04x?} under {status:#x}");
    }
}

#[test]
fn every_narrow_thumb_instruction_runs_in_a_block_as_when_stepped() {
    for page in 0..0xe8u16 {
        // New processors for each page of encodings: translations of
        // programs that are gone are of no use to the next ones.
        let (mut stepped, mut blocks) = (Bench::new(Drive::Stepped), Bench::new(Drive::Blocks));
        for low in 0..=0xff {
            same_in_every_place(&mut stepped, &mut blocks, &[page << 8 | low]);
        }
        // The processors did run what they were given: movs r1, #page.
        let (_, state) = blocks.run(&[0x2100 | page, 0xe7fe], THUMB, 2);
        assert_eq!(state.registers[1], u32::from(page));
    }
}

#[test]
fn a_sample_of_wide_thumb_instructions_runs_in_a_block_as_when_stepped() {
    // A fixed sequence (xorshift), so that a failure names its pair.
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    for _ in 0..120 {
        let (mut stepped, mut blocks) = (Bench::new(Drive::Stepped), Bench::new(Drive::Blocks));
        for _ in 0..256 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let first = 0xe800 | (seed >> 16) as u16 & 0x1fff;
            let second = (seed >> 40) as u16;
            // The coprocessor space is left out: the step path, which runs
            // all of it, has encodings there that end the process.
            if first & 0xec00 == 0xec00 {
                continue;
            }
            same_in_every_place(&mut stepped, &mut blocks, &[first, second]);
        }
    }
}
