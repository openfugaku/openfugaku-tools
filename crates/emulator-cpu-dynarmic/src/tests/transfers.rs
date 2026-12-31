//! ARM transfers as seen from inside a device or memory watch.
use super::*;
use fujimod_emulator_cpu_unicorn::{Library, aprofile};

#[derive(Clone, Copy, Debug)]
enum Target {
    Device,
    ChangedDevice,
    ReadOnly,
    Limit(usize),
    Ram,
    // true puts the fault on the second word, false on the first.
    Refused(bool),
    Abort(bool),
    Retry { device: bool },
    // RAM up to the end of the translated section, so the second word of
    // a doubleword aborts.
    RamAbort { watched: bool },
}

#[derive(Debug, PartialEq, Eq)]
struct Sample {
    regs: [u64; 16],
    cpsr: u64,
    entered: u64,
}

fn sample(cpu: &dyn TransferCpu) -> Sample {
    let mut regs = [0; 16];
    cpu.read_scalars(&arm::CORE, &mut regs).unwrap();
    let mut status = [0];
    cpu.read_scalars(&[arm::CPSR], &mut status).unwrap();
    Sample {
        regs,
        cpsr: status[0],
        entered: cpu.entered(),
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Abort {
    spsr: u64,
    dfsr: u64,
    dfar: u64,
    doubles: [u64; 32],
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

trait TransferCpu: Cpu {
    fn entered(&self) -> u64 {
        self.instruction_progress().unwrap()
    }
    fn doubles(&self) -> [u64; 32] {
        let mut values = [0; 32];
        let regs: [Register; 32] =
            std::array::from_fn(|n| Register::Arm32(arm::Register::D(n as u8)));
        self.read_scalars(&regs, &mut values).unwrap();
        values
    }
}
impl TransferCpu for aprofile::Core {}
impl TransferCpu for fujimod_emulator_cpu_unicorn::Core {
    // The raw R5 has no progress counter. These probes execute exactly
    // one instruction and every callback belongs to that entry.
    fn entered(&self) -> u64 {
        1
    }
}
impl TransferCpu for Core {
    fn doubles(&self) -> [u64; 32] {
        // The JIT exposes the vector file as 64 consecutive 32-bit lanes.
        let lane = |n| u64::from(unsafe { ffi::dynarmic_get_s(self.inst, n) });
        std::array::from_fn(|n| lane(2 * n as u32) | lane(2 * n as u32 + 1) << 32)
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Trace {
    abort: Option<Abort>,
    retry: Option<(Sample, [u64; 32])>,
    calls: Vec<(u64, u32, Option<u64>, Sample)>,
    end: Sample,
    fault: Option<Fault>,
    exceptions: armv7a::Entries,
    ram: [u8; 16],
}

struct Probe<'a> {
    cpu: &'a dyn TransferCpu,
    target: Target,
    calls: Vec<(u64, u32, Option<u64>, Sample)>,
}

const PAGE: u64 = 0xff000;

unsafe fn record(data: *mut c_void, offset: u64, size: u32, value: Option<u64>) {
    let probe = unsafe { &mut *data.cast::<Probe>() };
    let state = sample(probe.cpu);
    if let Target::Limit(call) = probe.target
        && probe.calls.len() + 1 == call
    {
        probe.cpu.tighten_instruction_limit(state.entered).unwrap();
    }
    probe.calls.push((PAGE + offset, size, value, state));
}

unsafe fn read(offset: u64, size: u32, data: *mut c_void) -> u64 {
    unsafe { record(data, offset, size, None) };
    let probe = unsafe { &*data.cast::<Probe>() };
    if matches!(probe.target, Target::ChangedDevice) && probe.calls.len() > 1 {
        return 0x7654_3210;
    }
    if offset & 4 == 0 {
        0x1234_abcd
    } else {
        0x8765_4321
    }
}
unsafe fn write(offset: u64, size: u32, value: u64, data: *mut c_void) {
    unsafe { record(data, offset, size, Some(value)) };
}
unsafe fn watch(access: Access, address: u64, size: i32, value: i64, data: *mut c_void) {
    unsafe {
        record(
            data,
            address - PAGE,
            size as u32,
            (access == Access::Write).then_some(value as u64),
        )
    };
}

fn run(cpu: &dyn TransferCpu, thumb: bool, code: &[u32], target: Target) -> Trace {
    cpu.set_execution_policy(ExecutionPolicy::Exact).unwrap();
    cpu.map_zeroed(0, 0x8000, 7).unwrap();
    let set = |reg, value: u32| cpu.write_register(reg, &value.to_le_bytes()).unwrap();
    set(arm::CPSR, if thumb { 0xf3 } else { 0xd3 });
    cpu.coprocessor(
        arm::Coprocessor {
            cp: 15,
            crn: 1,
            crm: 0,
            opc1: 0,
            opc2: 2,
            secure: 0,
            wide: false,
        },
        Some(0xf00000),
    )
    .unwrap();
    set(Register::Arm32(arm::Register::Fpexc), 1 << 30);
    let base = match target {
        Target::Abort(second) | Target::Refused(second) => 0x100000 - 4 * u32::from(second),
        Target::Retry { .. } => 0x1ff010,
        Target::RamAbort { .. } => 0x100000 - 4,
        _ => PAGE as u32,
    };
    set(arm::CORE[0], base);
    set(arm::CORE[2], 0x1234_5678);
    set(arm::CORE[3], 0x7654_3210);
    set(Register::Sp, base + 8);
    cpu.write_memory(
        0,
        &code
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let mut probe = Probe {
        cpu,
        target,
        calls: vec![],
    };
    let data = (&raw mut probe).cast();
    let ram = matches!(
        target,
        Target::Ram | Target::ReadOnly | Target::Retry { device: false } | Target::RamAbort { .. }
    );
    // Both registrations are synchronous and removed before the probe moves.
    let hook = if ram {
        cpu.map_zeroed(PAGE, 4096, 7).unwrap();
        cpu.write_memory(PAGE, &0x8765_4321_1234_abcdu64.to_le_bytes())
            .unwrap();
        if matches!(target, Target::RamAbort { .. }) {
            cpu.write_memory(PAGE + 0xffc, &0x8765_4321u32.to_le_bytes())
                .unwrap();
        }
        if matches!(target, Target::RamAbort { watched: false }) {
            None
        } else if matches!(target, Target::Retry { .. }) {
            cpu.write_memory(PAGE + 16, &0x8765_4321_1234_abcdu64.to_le_bytes())
                .unwrap();
            None
        } else {
            Some(
                unsafe {
                    cpu.install_hook(Hook::Memory {
                        callback: watch,
                        data,
                        read: true,
                        write: true,
                        range: HookRange::All,
                    })
                }
                .unwrap(),
            )
        }
    } else {
        unsafe { cpu.map_mmio(PAGE, 4096, Mmio { read, write, data }) }.unwrap();
        None
    };
    if matches!(
        target,
        Target::Abort(_) | Target::ReadOnly | Target::Retry { .. } | Target::RamAbort { .. }
    ) {
        // Only section zero is translated. The fault can precede or follow
        // the last device word in that section.
        let section = if matches!(target, Target::ReadOnly) {
            set(arm::CORE[1], 0x55);
            0x8c02u32 // AP[2:0] = 111, read only
        } else {
            0xc02
        };
        cpu.write_memory(0x4000, &section.to_le_bytes()).unwrap();
        if let Target::Retry { device } = target {
            // The RAM section is absent. For MMIO the section points at
            // the device but denies access before the first bus cycle.
            if device {
                cpu.write_memory(0x4004, &2u32.to_le_bytes()).unwrap();
            }
            set(arm::CORE[4], 0xc02);
            set(arm::CORE[5], 0x4004);
            // Map section one onto zero, invalidate the TLB and retry.
            for (pc, word) in [(16, 0xe585_4000u32), (20, 0xee08_4f17), (24, 0xe25e_f008)] {
                cpu.write_memory(pc, &word.to_le_bytes()).unwrap();
            }
        }
        cpu.coprocessor(cp(2), Some(0x4000)).unwrap();
        cpu.coprocessor(cp(3), Some(1)).unwrap();
        cpu.coprocessor(cp(1), Some(0x0080_0001)).unwrap();
    }
    cpu.set_loop_window(true).unwrap();
    let result = cpu.run(Run {
        begin: u64::from(thumb),
        until: None,
        watchdog_us: 0,
        instructions: Some(code.len()),
    });
    let fault = match result {
        Ok(Exit::Stopped) => None,
        Err(ExecutionError::Memory { fault, .. }) => Some(fault),
        other => panic!("{code:x?} {other:?}"),
    };
    let end = sample(cpu);
    let exceptions = if cpu.model() == Model::CortexR5F {
        cpu.exception_entries().unwrap_or_default()
    } else {
        cpu.exception_entries().unwrap()
    };
    let abort = (exceptions.data_abort != 0).then(|| {
        let mut spsr = [0];
        cpu.read_scalars(&[arm::SPSR], &mut spsr).unwrap();
        Abort {
            spsr: spsr[0],
            dfsr: cpu.coprocessor(cp(5), None).unwrap(),
            dfar: cpu.coprocessor(cp(6), None).unwrap(),
            doubles: cpu.doubles(),
        }
    });
    let retry = matches!(target, Target::Retry { .. }).then(|| {
        assert_eq!(end.regs[15], 16);
        for _ in 0..4 {
            let state = sample(cpu);
            cpu.run(Run {
                begin: state.regs[15] | (state.cpsr >> 5 & 1),
                until: None,
                watchdog_us: 0,
                instructions: Some(1),
            })
            .unwrap();
        }
        (sample(cpu), cpu.doubles())
    });
    let mut bytes = [0; 16];
    if let Some(hook) = hook {
        cpu.remove_hook(hook).unwrap();
    }
    if ram {
        cpu.read_memory(
            if matches!(target, Target::Retry { .. }) {
                PAGE + 16
            } else {
                PAGE
            },
            &mut bytes,
        )
        .unwrap();
    }
    cpu.unmap(PAGE, 4096).unwrap();
    Trace {
        calls: probe.calls,
        end,
        abort,
        retry,
        fault,
        exceptions,
        ram: bytes,
    }
}

fn compare(pairs: &[[u32; 2]], targets: &[Target]) {
    for &target in targets {
        for thumb in [false, true] {
            let code: Vec<_> = pairs.iter().map(|p| p[usize::from(thumb)]).collect();
            let cpu = aprofile::Core::new(
                Library::linked()
                    .unwrap()
                    .open(Model::CortexA7, 1 << 20)
                    .unwrap(),
                Default::default(),
            )
            .unwrap();
            let expected = run(&cpu, thumb, &code, target);
            let actual = run(&Core::new(Model::CortexA7).unwrap(), thumb, &code, target);
            if matches!(target, Target::ReadOnly) {
                assert_eq!(expected.exceptions.data_abort, 1);
                assert_eq!(expected.end.regs[14], 12);
                assert_eq!(expected.abort.as_ref().unwrap().dfar, PAGE);
                assert_eq!(expected.abort.as_ref().unwrap().dfsr, 0x80d);
            }
            if let Target::Retry { device } = target {
                assert_eq!(expected.end.regs[0], 0x1ff010);
                assert_eq!(expected.end.regs[14], 8);
                assert_eq!(
                    expected.abort.as_ref().unwrap().dfsr & 15,
                    if device { 13 } else { 5 }
                );
                assert_eq!(expected.retry.as_ref().unwrap().0.regs[15], 4);
                assert_eq!(!expected.calls.is_empty(), device);
            }
            assert_eq!(actual, expected, "{code:x?} {target:?}");
        }
    }
}

// ARM first, wide Thumb second. Both pairs post-index r0 by eight.
const LOAD: [u32; 2] = [0xe0c0_20d8, 0x2302_e8f0];
const STORE: [u32; 2] = [0xe0c0_20f8, 0x2302_e8e0];
const ADD: [u32; 2] = [0xe281_1001, 0x0101_f101];

#[test]
fn post_indexed_device_and_watched_ram() {
    compare(&[LOAD, STORE], &[Target::Device, Target::Ram]);
}
#[test]
fn ldrd_first_and_second_word_faults() {
    compare(
        &[LOAD],
        &[
            Target::Refused(false),
            Target::Refused(true),
            Target::Abort(false),
            Target::Abort(true),
        ],
    );
}
#[test]
fn strd_first_and_second_word_faults() {
    compare(
        &[STORE],
        &[
            Target::Refused(false),
            Target::Refused(true),
            Target::Abort(false),
            Target::Abort(true),
        ],
    );
}
#[test]
fn lowered_budget() {
    compare(&[LOAD, ADD], &[Target::Limit(1), Target::Limit(2)]);
}
#[test]
fn load_base() {
    compare(&[[0xe1c0_00d0, 0x0100_e9d0]], &[Target::Device]);
}
#[test]
fn pre_indexed() {
    compare(
        &[[0xe1e0_20d8, 0x2302_e9f0], [0xe1e0_20f8, 0x2302_e9e0], ADD],
        &[Target::Device],
    );
}

#[test]
fn ldm_stm() {
    compare(
        &[[0xe8b0_000c, 0x000c_e8b0], [0xe8a0_000c, 0x000c_e8a0]],
        &[Target::Device],
    );
}
#[test]
fn push_pop() {
    compare(
        &[[0xe92d_000c, 0x000c_e92d], [0xe8bd_000c, 0x000c_e8bd]],
        &[Target::Device],
    );
}
#[test]
fn vldr_vstr() {
    compare(
        &[[0xed90_0b00, 0x0b00_ed90], [0xed80_0b02, 0x0b02_ed80]],
        &[Target::Device],
    );
}
#[test]
fn vldm_vstm_writeback() {
    compare(
        &[[0xecb0_0b04, 0x0b04_ecb0], [0xeca0_0b04, 0x0b04_eca0]],
        &[Target::Device],
    );
}
#[test]
fn ldrexd_strexd_device() {
    compare(
        &[[0xe1b0_2f9f, 0x237f_e8d0], [0xe1a0_1f92, 0x2371_e8c0]],
        &[Target::Device],
    );
}

#[test]
fn overlapping_destinations() {
    compare(&[[0xe1c0_20d0, 0x2200_e9d0]], &[Target::Device]);
}
#[test]
fn second_destination_base() {
    compare(&[[0xe1c0_20d0, 0x2000_e9d0]], &[Target::Device]);
}
// LDRD r0, r1, [r0]. When the second word aborts, the first has been read
// but the base keeps its value, so the handler can map the page and retry.
// The reference engine cannot diagnose this abort and stops with an error,
// so the expected state is the architecture's and not a second run.
#[test]
fn first_destination_base_survives_a_second_word_abort() {
    for target in [
        Target::Abort(true),
        Target::RamAbort { watched: false },
        Target::RamAbort { watched: true },
    ] {
        for thumb in [false, true] {
            let code = [[0xe1c0_00d0u32, 0x0100_e9d0][usize::from(thumb)]];
            let trace = run(&Core::new(Model::CortexA7).unwrap(), thumb, &code, target);
            let context = format!("{target:?} thumb={thumb}");
            assert_eq!(trace.end.regs[0], 0xffffc, "{context}");
            assert_eq!(trace.end.regs[1], 0, "{context}");
            assert_eq!(trace.end.regs[14], 8, "{context}");
            assert_eq!(trace.exceptions.data_abort, 1, "{context}");
            let abort = trace.abort.unwrap();
            assert_eq!((abort.dfar, abort.dfsr & 15), (0x100000, 5), "{context}");
        }
    }
}
#[test]
fn first_destination_base_with_ram_and_a_refused_second_word() {
    compare(
        &[[0xe1c0_00d0, 0x0100_e9d0]],
        &[Target::Ram, Target::Refused(true)],
    );
}
// LDM r0, {r0, r1}, as ARM, as 32-bit Thumb and as 16-bit Thumb LDMIA with
// a NOP behind it. The second word aborts after the first has been read.
// The base keeps its value, as for the doubleword above; the reference
// engine stops here too.
#[test]
fn listed_base_survives_a_later_word_abort() {
    for target in [
        Target::Abort(true),
        Target::RamAbort { watched: false },
        Target::RamAbort { watched: true },
    ] {
        for (thumb, word) in [
            (false, 0xe890_0003u32),
            (true, 0x0003_e890),
            (true, 0xbf00_c803),
        ] {
            let trace = run(&Core::new(Model::CortexA7).unwrap(), thumb, &[word], target);
            let context = format!("{target:?} thumb={thumb} {word:#010x}");
            assert_eq!(trace.end.regs[0], 0xffffc, "{context}");
            assert_eq!(trace.end.regs[14], 8, "{context}");
            assert_eq!(trace.exceptions.data_abort, 1, "{context}");
            let abort = trace.abort.unwrap();
            assert_eq!((abort.dfar, abort.dfsr & 15), (0x100000, 5), "{context}");
        }
    }
}
#[test]
fn watches_exclusive() {
    compare(
        &[[0xe1b0_2f9f, 0x237f_e8d0], [0xe1a0_1f92, 0x2371_e8c0]],
        &[Target::Ram],
    );
}
#[test]
fn writeback_base() {
    compare(&[[0xe0c0_00d8, 0x0102_e8f0], ADD], &[Target::Device]);
}

// Matched A32 and T32 encodings. Use r0! for every transfer so the
// handler and the retried instruction both expose premature writeback.
fn writeback_abort(pairs: &[[u32; 2]]) {
    for pair in pairs {
        compare(
            &[*pair],
            &[
                Target::Retry { device: false },
                Target::Retry { device: true },
            ],
        );
    }
}

#[test]
fn indexed_writeback_abort() {
    for (arm, thumb, offset) in [
        (0xe490_2000, 0x2b00_f850, 4), // ldr
        (0xe480_2000, 0x2b00_f840, 4), // str
        (0xe4d0_2000, 0x2b00_f810, 1), // ldrb
        (0xe4c0_2000, 0x2b00_f800, 1), // strb
        (0xe0d0_20d0, 0x2b00_f910, 1), // ldrsb
        (0xe0d0_20b0, 0x2b00_f830, 2), // ldrh
        (0xe0c0_20b0, 0x2b00_f820, 2), // strh
        (0xe0d0_20f0, 0x2b00_f930, 2), // ldrsh
    ] {
        let post = [arm | offset, thumb | (offset << 16)];
        // Thumb P:U:W = 011 post, 111 pre.
        writeback_abort(&[post, [post[0] | 0x0120_0000, post[1] | 0x0400_0000]]);
    }
}

#[test]
fn multiple_writeback_abort() {
    writeback_abort(&[
        [0xe8b0_000c, 0x000c_e8b0], // ldmia
        [0xe8a0_000c, 0x000c_e8a0], // stmia
        [0xe930_000c, 0x000c_e930], // ldmdb
        [0xe920_000c, 0x000c_e920], // stmdb
    ]);
}

#[test]
fn double_writeback_abort() {
    writeback_abort(&[
        LOAD,
        STORE,
        [0xe1e0_20d8, 0x2302_e9f0],
        [0xe1e0_20f8, 0x2302_e9e0],
    ]);
}

#[test]
fn vfp_writeback_abort() {
    writeback_abort(&[
        [0xecb0_0b04, 0x0b04_ecb0], // vldmia
        [0xeca0_0b04, 0x0b04_eca0], // vstmia
        [0xed30_0b04, 0x0b04_ed30], // vldmdb
        [0xed20_0b04, 0x0b04_ed20], // vstmdb
    ]);
}

#[test]
fn device_word_before_writeback_abort() {
    // The device has already accepted a word when the next section
    // faults. Compare that side effect as well as the exception state.
    for pair in [
        [0xe8b0_000c, 0x000c_e8b0],
        [0xe8a0_000c, 0x000c_e8a0],
        [0xecb0_0a02, 0x0a02_ecb0], // vldmia r0!,{s0-s1}
        [0xeca0_0a02, 0x0a02_eca0],
    ] {
        compare(&[pair], &[Target::Abort(true)]);
    }
}

fn r5_device(pair: [u32; 2]) {
    // The counted R-profile wrapper rejects nonword exclusives. Run
    // the same Cortex-R5F directly on Unicorn to include LDREXD.
    for (thumb, word) in [false, true].into_iter().zip(pair) {
        let cpu = Library::linked()
            .unwrap()
            .open(Model::CortexR5F, 1 << 20)
            .unwrap();
        let expected = run(&cpu, thumb, &[word], Target::Device);
        let actual = run(
            &Core::new(Model::CortexR5F).unwrap(),
            thumb,
            &[word],
            Target::Device,
        );
        assert_eq!(actual, expected, "{word:x}");
        assert_eq!(actual.calls.len(), 2);
        for (index, call) in actual.calls.iter().enumerate() {
            assert_eq!((call.0, call.1), (PAGE + index as u64 * 4, 4));
        }
        if actual.calls[0].2.is_none() {
            assert_eq!(actual.end.regs[2..4], [0x1234_abcd, 0x8765_4321]);
        }
    }
}
#[test]
fn r5_device_ldrd() {
    r5_device([0xe1c0_20d0, 0x2300_e9d0]);
}
#[test]
fn r5_device_strd() {
    r5_device([0xe1c0_20f0, 0x2300_e9c0]);
}
#[test]
fn r5_device_ldrexd() {
    r5_device([0xe1b0_2f9f, 0x237f_e8d0]);
}

// No owner or cluster monitor. A changed r2 makes the store visible
// independently of the status register and the callback trace.
const CHANGE: [u32; 2] = [0xe282_2001, 0x0201_f102];
const LDREX: [u32; 2] = [0xe190_2f9f, 0x2f00_e850];
const STREX: [u32; 2] = [0xe180_1f92, 0x2100_e840];
#[test]
fn standalone_strex_ram() {
    compare(&[LDREX, CHANGE, STREX], &[Target::Ram]);
}
#[test]
fn standalone_strex_device() {
    compare(&[LDREX, CHANGE, STREX], &[Target::Device]);
}
#[test]
fn standalone_strexb() {
    compare(
        &[
            [0xe1d0_2f9f, 0x2f4f_e8d0],
            CHANGE,
            [0xe1c0_1f92, 0x2f41_e8c0],
        ],
        &[Target::Ram, Target::Device],
    );
}
#[test]
fn standalone_strexh() {
    compare(
        &[
            [0xe1f0_2f9f, 0x2f5f_e8d0],
            CHANGE,
            [0xe1e0_1f92, 0x2f51_e8c0],
        ],
        &[Target::Ram, Target::Device],
    );
}
#[test]
fn standalone_strexd_abort() {
    compare(
        &[[0xe1b0_2f9f, 0x237f_e8d0], [0xe1a0_1f92, 0x2371_e8c0]],
        &[Target::ReadOnly],
    );
}
#[test]
fn standalone_strex_abort() {
    compare(&[LDREX, STREX], &[Target::ReadOnly]);
}

#[test]
fn standalone_strex_needs_a_live_reservation() {
    let clear = [0xf57f_f01f, 0x8f2f_f3bf];
    compare(&[LDREX, clear, STREX], &[Target::Ram, Target::Device]);
    // An intervening ordinary store changes the value saved by LDREX.
    let store = [0xe580_3000, 0x3000_f8c0]; // str r3,[r0]
    compare(&[LDREX, store, STREX], &[Target::Ram]);
}

#[test]
fn standalone_strex_changed_device() {
    compare(&[LDREX, CHANGE, STREX], &[Target::ChangedDevice]);
}
