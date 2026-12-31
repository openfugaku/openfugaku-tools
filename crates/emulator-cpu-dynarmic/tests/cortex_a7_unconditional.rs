//! Condition field 0b1111 on Cortex-A7: ARM words of the unconditional
//! instruction space and Thumb instructions under an ITSTATE that holds the
//! condition, on Dynarmic against Unicorn. The JIT asserts, which ends the
//! process, where a translation goes wrong, so every comparison runs in a
//! child process and a failure names the word it stopped on. A BLX of that
//! space may leave the memory, so runs that end on such a branch are here too.
#![cfg(all(
    feature = "jit",
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "linux", target_os = "macos")
))]

use fujimod_emulator_cpu::{Cpu, ExecutionPolicy, Hook, HookRange, Model, Register, Run, arm};
use fujimod_emulator_cpu_dynarmic::Core;
use fujimod_emulator_cpu_unicorn::Library;
use std::{ffi::c_void, io::Write, process::Command};

const CODE: u32 = 0x1000;
const SIZE: usize = 0x10000;
const ARM: u32 = 0x1d3;
const THUMB: u32 = 0x1f3;
/// ITSTATE for one instruction left in its block, under conditions 0b1111,
/// 0b1110 (always) and 0b0000 (EQ, which fails as Z is clear).
const IT_1111: u32 = 0xf800;
const IT_ALWAYS: u32 = 0xe800;
const IT_EQ: u32 = 0x0800;

#[derive(Debug, PartialEq)]
struct Outcome {
    result: String,
    entries: u64,
    registers: [u32; 16],
    cpsr: u32,
    memory: Vec<u8>,
}

impl Outcome {
    /// Everything but the memory, for a failure message.
    fn summary(&self) -> String {
        format!(
            "{} after {} entries, cpsr {:#x}, registers {:x?}",
            self.result, self.entries, self.cpsr, self.registers
        )
    }
}

fn get(cpu: &dyn Cpu, register: Register) -> u32 {
    let mut bytes = [0; 4];
    assert_eq!(cpu.read_register(register, &mut bytes).unwrap(), 4);
    u32::from_le_bytes(bytes)
}

fn put(cpu: &dyn Cpu, register: Register, value: u32) {
    cpu.write_register(register, &value.to_le_bytes()).unwrap();
}

/// How a run of several instructions is asked for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    /// The exact policy outside a stable window: every instruction is stepped.
    Step,
    /// The exact policy inside a window its owner calls stable: the engine
    /// may run translated blocks, and still stops on its budget.
    Window,
    /// The interactive policy: a translated block may run past the budget.
    Interactive,
}

unsafe fn entered(_: u64, _: u32, data: *mut c_void) {
    unsafe { *data.cast::<u64>() += 1 }
}

/// One engine, used for many programs.
struct Engine {
    cpu: Box<dyn Cpu>,
    /// Instructions entered, for the engine that does not report them.
    entries: Option<Box<u64>>,
    /// What each run finds in memory: varied, and small enough that words
    /// loaded from it stay apart from the addresses in the registers.
    memory: Vec<u8>,
}

impl Engine {
    fn unicorn() -> Self {
        let cpu = Library::linked()
            .unwrap()
            .open(Model::CortexA7, 1 << 20)
            .unwrap();
        let mut entries = Box::new(0u64);
        unsafe {
            cpu.install_hook(Hook::Instruction {
                callback: entered,
                data: (&raw mut *entries).cast(),
                range: HookRange::All,
            })
        }
        .unwrap();
        Self::new(Box::new(cpu), Some(entries))
    }

    fn dynarmic() -> Self {
        Self::new(Box::new(Core::new(Model::CortexA7).unwrap()), None)
    }

    fn new(cpu: Box<dyn Cpu>, entries: Option<Box<u64>>) -> Self {
        cpu.map_zeroed(0, SIZE, 7).unwrap();
        Self {
            cpu,
            entries,
            memory: (0..SIZE).map(|at| ((at * 37) >> 3) as u8 & 0x7f).collect(),
        }
    }

    /// Run `count` instructions of `code` from `cpsr`.
    fn run(&mut self, code: &[u8], cpsr: u32, count: usize, mode: Mode) -> Outcome {
        let cpu = &*self.cpu;
        cpu.set_execution_policy(if mode == Mode::Interactive {
            ExecutionPolicy::Interactive
        } else {
            ExecutionPolicy::Exact
        })
        .unwrap();
        // The window ends with the run it is set for.
        cpu.set_loop_window(mode == Mode::Window).unwrap();
        let mut memory = self.memory.clone();
        memory[CODE as usize..][..code.len()].copy_from_slice(code);
        cpu.write_memory(0, &memory).unwrap();
        cpu.invalidate_code(None).unwrap();
        put(cpu, arm::CPSR, cpsr);
        for r in 0..13 {
            put(cpu, arm::CORE[r], 0x8000 + 0x104 * r as u32);
        }
        put(cpu, arm::CORE[13], 0xa000);
        put(cpu, arm::CORE[14], 0x1800);
        put(cpu, arm::SPSR, ARM);
        if let Some(entries) = &mut self.entries {
            **entries = 0;
        }
        let result = cpu.run(Run {
            begin: (CODE | cpsr >> 5 & 1).into(),
            until: None,
            watchdog_us: 0,
            instructions: Some(count),
        });
        let result = match result {
            Ok(exit) => format!("{exit:?}"),
            Err(error) => error.kind().to_string(),
        };
        cpu.read_memory(0, &mut memory).unwrap();
        Outcome {
            result,
            entries: match &self.entries {
                Some(entries) => **entries,
                None => cpu.instruction_progress().unwrap(),
            },
            registers: std::array::from_fn(|r| {
                get(cpu, if r == 15 { Register::Pc } else { arm::CORE[r] })
            }),
            cpsr: get(cpu, arm::CPSR),
            memory,
        }
    }
}

/// Name what runs next: the last line a stopped child printed is the cause.
fn announce(what: &str) {
    println!("{what}");
    std::io::stdout().flush().unwrap();
}

fn assert_same(what: &str, left: &Outcome, right: &Outcome) {
    assert!(
        left == right,
        "{what}:\n {}\n {}\n memory {}",
        left.summary(),
        right.summary(),
        if left.memory == right.memory {
            "alike"
        } else {
            "differs"
        }
    );
}

/// One run on Unicorn and on Dynarmic, in that order. The exact policy stops
/// both on the budget. The interactive policy lets Dynarmic pass it up to the
/// end of a translated block, and promises what an exact run of the length it
/// reached gives: Unicorn runs that length.
fn on_both(
    engines: &mut [Engine; 2],
    code: &[u8],
    cpsr: u32,
    count: usize,
    mode: Mode,
) -> [Outcome; 2] {
    let [unicorn, dynarmic] = engines;
    let dynarmic = dynarmic.run(code, cpsr, count, mode);
    let reached = match mode {
        Mode::Interactive => count.max(dynarmic.entries as usize),
        Mode::Step | Mode::Window => count,
    };
    [unicorn.run(code, cpsr, reached, Mode::Step), dynarmic]
}

/// Run an ignored test of this file in a child process.
fn in_child(test: &str) {
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--ignored", "--nocapture"])
        .output()
        .unwrap();
    let printed = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && printed.contains("1 passed"),
        "{test}: {}\nlast case: {}\n{}",
        output.status,
        printed.lines().last().unwrap_or_default(),
        String::from_utf8_lossy(&output.stderr)
            .lines()
            .filter(|line| !line.starts_with("Dynarmic UndefinedInstruction"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

const NOP: u32 = 0xe320_f000;
/// B to the next word.
const NEXT: u32 = 0xeaff_ffff;
const THUMB_NOP: u16 = 0xbf00;

fn arm_code(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

/// `word` holds one halfword, or two with the first in its high bits.
fn thumb_code(word: u32) -> Vec<u8> {
    let first = (word >> 16) as u16;
    let mut halfwords = vec![word as u16];
    if first != 0 {
        halfwords.insert(0, first);
    }
    halfwords.extend([THUMB_NOP; 8]);
    halfwords.into_iter().flat_map(u16::to_le_bytes).collect()
}

/// SplitMix64 from seed 0.
fn sample() -> impl Iterator<Item = u32> {
    let mut state = 0u64;
    std::iter::repeat_with(move || {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ z >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ z >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ z >> 31) as u32
    })
}

/// `word` alone, first in a run, and between other instructions. The branch
/// closes the block a translation builds around a word it accepts, which the
/// run of eight has the budget to execute whole. A BLX is left out of that
/// run: it leads into the memory's filler, read as Thumb instructions, which
/// are not the subject here and soon store to an unmapped address off a word
/// boundary, an error the engines name differently.
fn compare_arm(engines: &mut [Engine; 2], what: &str, word: u32) -> Outcome {
    announce(&format!("{what} ({word:#010x})"));
    let alone = arm_code(&[word, NOP, NOP, NOP, NOP, NOP]);
    let inside = arm_code(&[NOP, NOP, word, NOP, NOP, NEXT, NOP, NOP, NOP]);
    let mut step = None;
    for (code, count, mode) in [
        (&alone, 1, Mode::Step),
        (&alone, 4, Mode::Window),
        (&alone, 4, Mode::Interactive),
        (&inside, 5, Mode::Step),
        (&inside, 5, Mode::Window),
        (&inside, 8, Mode::Window),
        (&inside, 5, Mode::Interactive),
    ] {
        if count == 8 && word >> 25 == 0x7d {
            continue;
        }
        let [unicorn, dynarmic] = on_both(engines, code, ARM, count, mode);
        assert_same(
            &format!("{what} ({word:#010x}), {count} instructions, {mode:?}"),
            &unicorn,
            &dynarmic,
        );
        step.get_or_insert(dynarmic);
    }
    step.unwrap()
}

#[test]
fn each_class_of_arm_word_runs_as_on_unicorn() {
    in_child("arm_classes");
}

#[test]
#[ignore = "run in a child process by each_class_of_arm_word_runs_as_on_unicorn"]
fn arm_classes() {
    let mut engines = [Engine::unicorn(), Engine::dynarmic()];
    for (what, word) in [
        ("undefined, over AND", 0xf000_0000),
        ("undefined, over MUL", 0xf000_0090),
        ("undefined, over LDM", 0xf890_0001),
        ("undefined, over UDF", 0xf7f0_00f0),
        ("undefined, over SVC", 0xff00_0000),
        ("VSEL of ARMv8", 0xfe00_0a00),
        ("undefined under AL", 0xe7f0_00f0),
    ] {
        let step = compare_arm(&mut engines, what, word);
        assert_eq!(step.result, "invalid-instruction", "{what}");
        assert_eq!((step.entries, step.registers[15]), (1, CODE), "{what}");
    }
    for (what, word) in [
        ("PLD (immediate)", 0xf5d0_f000),
        ("PLDW (immediate)", 0xf590_f000),
        ("PLD (register)", 0xf7d0_f001),
        ("PLI (immediate)", 0xf4d0_f000),
        ("PLI (register)", 0xf6d0_f001),
        ("unallocated memory hint", 0xf490_0000),
        ("unallocated memory hint, register", 0xf690_0001),
        ("CPSID i", 0xf10c_0080),
        ("CPSIE i", 0xf108_0080),
        ("CLREX", 0xf57f_f01f),
        ("DMB", 0xf57f_f05f),
        ("SETEND BE", 0xf101_0200),
        ("ADDEQ, failed", 0x0280_0001),
        ("LDREQ, failed", 0x0590_0000),
        ("LDMEQ of user registers, failed", 0x08d0_0002),
        ("undefined under EQ, failed", 0x07f0_00f0),
        ("VMOVEQ unallocated, failed", 0x0ea0_0b10),
        ("ADDNE, passed", 0x1280_0001),
    ] {
        let step = compare_arm(&mut engines, what, word);
        assert_eq!(step.result, "Stopped", "{what}");
        assert_eq!((step.entries, step.registers[15]), (1, CODE + 4), "{what}");
    }
}

#[test]
fn unallocated_vfp_words_run_as_on_unicorn() {
    in_child("vfp_unallocated");
}

/// Words in the encoding space of VFP that it does not allocate, with VFP on.
/// The first three are the same instruction in ARM and Thumb state.
#[test]
#[ignore = "run in a child process by unallocated_vfp_words_run_as_on_unicorn"]
fn vfp_unallocated() {
    let mut engines = [Engine::unicorn(), Engine::dynarmic()];
    let enable = arm_code(&[
        0xe3a0_060f, // mov r0, #0xf00000
        0xee01_0f50, // mcr p15, 0, r0, c1, c0, 2 (CPACR)
        0xf57f_f06f, // isb
        0xe3a0_1101, // mov r1, #0x40000000
        0xeee8_1a10, // vmsr fpexc, r1
    ]);
    for engine in &mut engines {
        assert_eq!(engine.run(&enable, ARM, 5, Mode::Step).result, "Stopped");
    }
    for word in [0xee41_db13, 0xee67_5a10, 0xeef1_3bd6, 0xfe41_db13] {
        for (cpsr, code) in [(ARM, arm_code(&[word, NOP])), (THUMB, thumb_code(word))] {
            for mode in [Mode::Step, Mode::Window, Mode::Interactive] {
                let what = format!("{word:#010x}, cpsr {cpsr:#x}, {mode:?}");
                announce(&what);
                let [unicorn, dynarmic] = on_both(&mut engines, &code, cpsr, 2, mode);
                assert_same(&what, &unicorn, &dynarmic);
                assert_eq!(dynarmic.result, "invalid-instruction", "{what}");
                assert_eq!(
                    (dynarmic.entries, dynarmic.registers[15]),
                    (1, CODE),
                    "{what}"
                );
            }
        }
    }
}

#[test]
fn sampled_unconditional_arm_words_run_as_on_unicorn() {
    in_child("arm_sample");
}

/// The first 2,048 of the sample with their condition set to 0b1111.
#[test]
#[ignore = "run in a child process by sampled_unconditional_arm_words_run_as_on_unicorn"]
fn arm_sample() {
    let mut engines = [Engine::unicorn(), Engine::dynarmic()];
    for word in sample().take(2048) {
        compare_arm(&mut engines, "sampled word", word | 0xf000_0000);
    }
}

#[test]
fn a_run_ends_on_the_fetch_its_last_instruction_leaves_for() {
    in_child("leaving");
}

/// A run whose last instruction leaves the memory reports the fetch as it
/// ends, not as the next run begins. The last program enters a 32-bit Thumb
/// instruction of which only the first half is inside the memory.
#[test]
#[ignore = "run in a child process by a_run_ends_on_the_fetch_its_last_instruction_leaves_for"]
fn leaving() {
    let mut engines = [Engine::unicorn(), Engine::dynarmic()];
    let end = SIZE as u32;
    for (what, last, target, cpsr) in [
        ("B", 0xea00_fffc, 0x4_1014, ARM),
        ("BL", 0xeb00_fffc, 0x4_1014, ARM),
        ("BLX", 0xfa00_fffc, 0x4_1014, THUMB),
        ("BLX to a halfword", 0xfb00_fffc, 0x4_1016, THUMB),
        ("MOV pc", 0xe3a0_f601, 0x10_0000, ARM),
        ("BX to Thumb", 0xe12f_ff11, 0x10_0000, THUMB),
        ("BX to half an instruction", 0xe12f_ff12, end - 2, THUMB),
    ] {
        let code = arm_code(&[
            0xe3a0_1601, // mov r1, #0x100000
            0xe381_1001, // orr r1, r1, #1
            0xe3a0_2801, // mov r2, #0x10000
            0xe242_2001, // sub r2, r2, #1
            0xe3a0_3a0f, // mov r3, #0xf000
            0xe383_304f, // orr r3, r3, #0x4f
            0xe142_30b1, // strh r3, [r2, #-1]
            last,
        ]);
        for mode in [Mode::Step, Mode::Window, Mode::Interactive] {
            for count in [8, 9] {
                let what = format!("{what}, {count} instructions, {mode:?}");
                announce(&what);
                let [unicorn, dynarmic] = on_both(&mut engines, &code, ARM, count, mode);
                assert_same(&what, &unicorn, &dynarmic);
                assert_eq!(dynarmic.result, "fetch-unmapped", "{what}");
                assert_eq!(
                    (dynarmic.entries, dynarmic.registers[15], dynarmic.cpsr),
                    (8, target, cpsr),
                    "{what}"
                );
            }
        }
    }
}

#[test]
fn a_run_that_ends_on_enabling_the_mmu_fetches_through_the_new_tables() {
    in_child("enabling_translation");
}

/// The last instruction of a run turns the MMU on, and the tables send the
/// address of the next instruction outside the memory. The run ends on that
/// fetch, made through the new tables and not through a page the engine kept
/// from before.
#[test]
#[ignore = "run in a child process by a_run_that_ends_on_enabling_the_mmu_fetches_through_the_new_tables"]
fn enabling_translation() {
    // One section entry at 0x4000: the first megabyte onto the second.
    let mut code = arm_code(&[
        0xe3a0_1901, // mov r1, #0x4000
        0xee02_1f10, // mcr p15, 0, r1, c2, c0, 0 (TTBR0)
        0xe3a0_2003, // mov r2, #3
        0xee03_2f10, // mcr p15, 0, r2, c3, c0, 0 (DACR: domain 0 unchecked)
        0xee11_0f10, // mrc p15, 0, r0, c1, c0, 0
        0xe380_0001, // orr r0, r0, #1
        NOP,
        NOP,
        0xee01_0f10, // mcr p15, 0, r0, c1, c0, 0 (SCTLR)
    ]);
    code.resize(0x3000, 0);
    code.extend(0x0010_0c02u32.to_le_bytes());
    for mode in [Mode::Step, Mode::Window] {
        for count in [9, 10] {
            let what = format!("{count} instructions, {mode:?}");
            announce(&what);
            // The MMU stays on in an engine that has run this.
            let mut engines = [Engine::unicorn(), Engine::dynarmic()];
            let [unicorn, dynarmic] = on_both(&mut engines, &code, ARM, count, mode);
            assert_eq!(
                (
                    unicorn.result.as_str(),
                    unicorn.entries,
                    unicorn.registers[15]
                ),
                ("fetch-unmapped", 9, CODE + 36),
                "{what}"
            );
            assert_eq!(
                (
                    dynarmic.result.as_str(),
                    dynarmic.entries,
                    dynarmic.registers[15],
                    dynarmic.cpsr
                ),
                (
                    unicorn.result.as_str(),
                    unicorn.entries,
                    unicorn.registers[15],
                    unicorn.cpsr
                ),
                "{what}"
            );
        }
    }
}

#[test]
fn each_class_of_thumb_instruction_runs_as_on_unicorn() {
    in_child("thumb_classes");
}

#[test]
#[ignore = "run in a child process by each_class_of_thumb_instruction_runs_as_on_unicorn"]
fn thumb_classes() {
    let mut engines = [Engine::unicorn(), Engine::dynarmic()];
    for (what, word, refused) in [
        ("ADDS r0, #1", 0x3001, false),
        ("LDR r1, [r0]", 0x6801, false),
        ("NOP", 0xbf00, false),
        ("UDF", 0xde00, true),
        ("MOV.W r2, #7", 0xf04f_0207, false),
        ("PLD [r0]", 0xf890_f000, false),
        ("UDF.W", 0xf7f0_a000, true),
    ] {
        for (itstate, executes) in [(IT_1111, true), (IT_ALWAYS, true), (IT_EQ, false)] {
            for (count, mode) in [
                (1, Mode::Step),
                (4, Mode::Step),
                (4, Mode::Window),
                (4, Mode::Interactive),
            ] {
                let what = format!("{what}, ITSTATE {itstate:#x}, {count}, {mode:?}");
                announce(&what);
                let [unicorn, dynarmic] = on_both(
                    &mut engines,
                    &thumb_code(word),
                    THUMB | itstate,
                    count,
                    mode,
                );
                assert_same(&what, &unicorn, &dynarmic);
                let refused = refused && executes;
                assert_eq!(dynarmic.result == "invalid-instruction", refused, "{what}");
                assert_eq!(dynarmic.registers[15] == CODE, refused, "{what}");
            }
        }
    }
}

#[test]
fn an_itstate_of_1111_always_executes() {
    in_child("thumb_sample");
}

/// 1,024 sampled instructions of each width act under ITSTATE condition
/// 0b1111 as they do under 0b1110, on both engines. IT is left out: it is
/// unpredictable inside a block, and leaves an ITSTATE of its own.
#[test]
#[ignore = "run in a child process by an_itstate_of_1111_always_executes"]
fn thumb_sample() {
    let mut engines = [Engine::unicorn(), Engine::dynarmic()];
    let wide = |word: u32| word >> 27 >= 0x1d;
    let words = sample().filter(|word| wide(*word)).take(1024).chain(
        sample()
            .map(|word| word >> 16)
            .filter(|half| half >> 11 < 0x1d && (half >> 8 != 0xbf || half & 15 == 0))
            .take(1024),
    );
    for word in words {
        for (count, mode) in [(1, Mode::Step), (4, Mode::Window), (4, Mode::Interactive)] {
            for (engine, name) in engines.iter_mut().zip(["Unicorn", "Dynarmic"]) {
                let what = format!("{word:#x} on {name}, {count}, {mode:?}");
                announce(&what);
                let [unconditional, always] = [IT_1111, IT_ALWAYS].map(|itstate| {
                    let mut outcome = engine.run(&thumb_code(word), THUMB | itstate, count, mode);
                    // A refused instruction leaves its own ITSTATE behind.
                    if outcome.cpsr & 0xfc00 == itstate {
                        outcome.cpsr &= !0xfc00;
                    }
                    outcome
                });
                assert_same(&what, &unconditional, &always);
            }
        }
    }
}
