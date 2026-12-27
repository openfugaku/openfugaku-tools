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
    unsafe { &mut *data.cast::<Log>() }
        .device
        .push((false, offset, size, value));
    value
}

unsafe fn device_write(offset: u64, size: u32, value: u64, data: *mut c_void) {
    unsafe { &mut *data.cast::<Log>() }
        .device
        .push((true, offset, size, value));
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
    let code: Vec<u8> = program.iter().flat_map(|half| half.to_le_bytes()).collect();
    for (cpu, log) in cpus.iter().zip(log.iter_mut()) {
        log.cpu = Some(&raw const **cpu);
        cpu.map_zeroed(0, 0x4000, 7).unwrap();
        cpu.write_memory(CODE.into(), &code).unwrap();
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
        put(&**cpu, arm::CPSR, 0x1d3);
        put(&**cpu, arm::CORE[2], RAM);
    }
    cpus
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
    put(&cpu, Register::Pc, CODE);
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
