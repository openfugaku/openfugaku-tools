//! Cortex-A7 stores to a watched range leave native code, and only those.
use super::*;

const LOOP: u32 = 0x1000;
const THUMB: u32 = 0x1100;
const DATA: u32 = 0x3000;
const END: u32 = DATA + 0x80;
const OTHER: u32 = 0x5000;
const STORES: u64 = 32;
const ENTRIES: u64 = STORES * 5 + 1;

/// One observed store: address, size, value, PC and entries of the run so far.
type Row = (u64, i32, i64, u64, u64);

struct Log {
    cpu: *const Core,
    rows: Vec<Row>,
}

unsafe fn log_store(access: Access, address: u64, size: i32, value: i64, data: *mut c_void) {
    let log = unsafe { &mut *data.cast::<Log>() };
    let cpu = unsafe { &*log.cpu };
    assert_eq!(access, Access::Write);
    log.rows.push((
        address,
        size,
        value,
        u64::from(cpu.reg(15)),
        cpu.instruction_progress().unwrap(),
    ));
}

unsafe fn step_only(_: u64, _: u32, _: *mut c_void) {}

/// ```text
/// loop:  str   r1, [r2], #4
///        add   r1, r1, #3
///        strb  r1, [r6]
///        cmp   r2, r3
///        bne   loop
///        stmia r2!, {r4, r5, r7, r8}
///        b     .
/// ```
fn core() -> Core {
    let cpu = Core::new(Model::CortexA7).unwrap();
    cpu.set_execution_policy(ExecutionPolicy::Exact).unwrap();
    cpu.map_zeroed(0, 0x10000, 7).unwrap();
    for (index, word) in [
        0xe482_1004u32,
        0xe281_1003,
        0xe5c6_1000,
        0xe152_0003,
        0x1aff_fffa,
        0xe8a2_01b0,
        0xeaff_fffe,
    ]
    .into_iter()
    .enumerate()
    {
        cpu.write_memory(u64::from(LOOP) + index as u64 * 4, &word.to_le_bytes())
            .unwrap();
    }
    cpu
}

/// Run the loop from its start: final registers, RAM and natively run entries.
fn run_loop(cpu: &Core) -> (Vec<u32>, Vec<u8>, u64) {
    cpu.write_memory(DATA.into(), &[0; 0x100]).unwrap();
    for (register, value) in [
        (1, 7),
        (2, DATA),
        (3, END),
        (4, 0x44),
        (5, 0x55),
        (6, OTHER),
        (7, 0x77),
        (8, 0x88),
    ] {
        cpu.set_reg(register, value);
    }
    let before = cpu.shared.native_entries.get();
    cpu.set_loop_window(true).unwrap();
    let exit = cpu
        .run(Run {
            begin: LOOP.into(),
            until: None,
            watchdog_us: 0,
            instructions: Some(ENTRIES as usize),
        })
        .unwrap();
    assert!(matches!(exit, Exit::Stopped), "{exit:?}");
    assert_eq!(cpu.instruction_progress(), Some(ENTRIES));
    let mut ram = vec![0; 0x100];
    cpu.read_memory(DATA.into(), &mut ram).unwrap();
    (
        (0..16).map(|register| cpu.reg(register)).collect(),
        ram,
        cpu.shared.native_entries.get() - before,
    )
}

fn watch(cpu: &Core, log: &mut Log, begin: u32, end: u32) -> HookId {
    unsafe {
        cpu.install_hook(Hook::Memory {
            callback: log_store,
            data: std::ptr::from_mut(log).cast(),
            read: false,
            write: true,
            range: HookRange::Inclusive {
                begin: begin.into(),
                end: end.into(),
            },
        })
    }
    .unwrap()
}

#[test]
fn a_store_watch_sees_what_single_steps_show_and_keeps_other_stores_native() {
    let run = |stepped: bool| {
        let cpu = core();
        // Leave inline writes to every page the loop stores to behind.
        let (_, _, native) = run_loop(&cpu);
        assert!(native > ENTRIES * 9 / 10, "{native} of {ENTRIES}");
        let mut log = Log {
            cpu: &cpu,
            rows: vec![],
        };
        let hooks = [
            watch(&cpu, &mut log, DATA + 0x40, DATA + 0x47),
            watch(&cpu, &mut log, END + 8, END + 11),
        ];
        let all = stepped.then(|| {
            unsafe {
                cpu.install_hook(Hook::Instruction {
                    callback: step_only,
                    data: std::ptr::null_mut(),
                    range: HookRange::All,
                })
            }
            .unwrap()
        });
        let watched = run_loop(&cpu);
        let rows = std::mem::take(&mut log.rows);
        for hook in hooks.into_iter().chain(all) {
            cpu.remove_hook(hook).unwrap();
        }
        let after = run_loop(&cpu);
        assert!(log.rows.is_empty(), "a removed watch still observes");
        assert_eq!((&after.0, &after.1), (&watched.0, &watched.1));
        assert!(after.2 > ENTRIES * 9 / 10, "{} of {ENTRIES}", after.2);
        (rows, watched)
    };
    let (stepped, reference) = run(true);
    let (rows, native) = run(false);
    assert_eq!(reference.2, 0, "the reference steps every instruction");
    assert_eq!(rows, stepped);
    assert_eq!(
        rows.iter().map(|row| (row.0, row.1)).collect::<Vec<_>>(),
        [
            (u64::from(DATA) + 0x40, 4),
            (u64::from(DATA) + 0x44, 4),
            (u64::from(END) + 8, 4)
        ]
    );
    assert_eq!(rows[0].3, u64::from(LOOP));
    assert_eq!((&native.0, &native.1), (&reference.0, &reference.1));
    // Three stores step. Everything else, stores to the same page included,
    // runs in blocks.
    assert!(native.2 >= ENTRIES * 3 / 4, "{} of {ENTRIES}", native.2);
}

#[test]
fn a_store_watch_sees_stores_of_translated_thumb_code() {
    let run = |stepped: bool| {
        let cpu = core();
        // str r1, [r2, #4]; str r1, [r2, #8]; adds r1, #1; b THUMB
        for (index, half) in [0x6051u16, 0x6091, 0x3101, 0xe7fb].into_iter().enumerate() {
            cpu.write_memory(u64::from(THUMB) + index as u64 * 2, &half.to_le_bytes())
                .unwrap();
        }
        cpu.write_register(arm::CPSR, &0xf3u32.to_le_bytes())
            .unwrap();
        cpu.set_reg(1, 1);
        cpu.set_reg(2, DATA);
        let mut log = Log {
            cpu: &cpu,
            rows: vec![],
        };
        watch(&cpu, &mut log, DATA + 8, DATA + 11);
        if stepped {
            unsafe {
                cpu.install_hook(Hook::Instruction {
                    callback: step_only,
                    data: std::ptr::null_mut(),
                    range: HookRange::All,
                })
            }
            .unwrap();
        }
        cpu.set_loop_window(true).unwrap();
        cpu.run(Run {
            begin: u64::from(THUMB) | 1,
            until: None,
            watchdog_us: 0,
            instructions: Some(40),
        })
        .unwrap();
        let native = cpu.shared.native_entries.get();
        (log.rows, cpu.reg(1), cpu.reg(15), native)
    };
    let stepped = run(true);
    let native = run(false);
    assert_eq!(native.0.len(), 10);
    assert_eq!(
        (&native.0, native.1, native.2),
        (&stepped.0, stepped.1, stepped.2)
    );
    assert_eq!(stepped.3, 0);
    assert!(native.3 >= 20, "{} native entries", native.3);
}

#[test]
fn watched_ranges_join_and_match_by_every_byte_of_a_store() {
    let cpu = core();
    let mut log = Log {
        cpu: &cpu,
        rows: vec![],
    };
    for (begin, end) in [(0x3100, 0x310f), (0x3010, 0x3013), (0x3014, 0x3017)] {
        watch(&cpu, &mut log, begin, end);
    }
    assert!(cpu.shared.prepare_watches());
    assert_eq!(
        *cpu.shared.observed_writes.borrow(),
        [(0x3010, 0x3017), (0x3100, 0x310f)]
    );
    for (address, size, observed) in [
        (0x300c, 4, false),
        (0x300c, 5, true),
        (0x3017, 1, true),
        (0x3018, 4, false),
        (0x30fc, 8, true),
        (0x3110, 4, false),
        (0x3000, 0x1000, true),
        (0x4000, 0x1000, false),
    ] {
        assert_eq!(
            cpu.shared.write_observed(address, size),
            observed,
            "{size} bytes at {address:#x}"
        );
    }
    // A hook that also reads needs every access.
    unsafe {
        cpu.install_hook(Hook::Memory {
            callback: log_store,
            data: std::ptr::from_mut(&mut log).cast(),
            read: true,
            write: true,
            range: HookRange::Inclusive {
                begin: 0x3010,
                end: 0x3013,
            },
        })
    }
    .unwrap();
    assert!(!cpu.shared.prepare_watches());
    assert!(cpu.shared.observed_writes.borrow().is_empty());
}
