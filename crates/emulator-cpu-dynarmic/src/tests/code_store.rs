//! Cortex-A7 runs that fill the translated code store and clear it mid-run.
use super::*;

const LOOP: u64 = 0x1000;
const DATA: u64 = 0x800;
const TARGETS: u64 = 0x10000;
const TARGET_BYTES: u64 = 64;
const CALLS: u64 = 40000;
const INSTRUCTIONS_PER_CALL: u64 = 22;

#[derive(Debug, PartialEq, Eq)]
struct State {
    regs: [u64; 16],
    cpsr: u64,
    instructions: u64,
}

/// A call loop in which every call reaches a target that has not been
/// translated yet, executed in one run:
///
/// ```text
/// loop:   bl   f
///         add  r4, r4, #1
///         b    loop
/// f:      add  r5, r5, #1
///         add  r6, r6, #64
///         bx   r6
/// target: (ldr r2, [r1]; add r7, r7, r2) * 7
///         add  r7, r7, r5
///         bx   lr
/// ```
///
/// The return of each call is predicted from the call that entered it, so a
/// store that fills while a target is translated is cleared with that
/// prediction outstanding.
fn run_calls(cpu: &dyn Cpu) -> State {
    cpu.set_execution_policy(ExecutionPolicy::Exact).unwrap();
    cpu.map_zeroed(0, (TARGETS + CALLS * TARGET_BYTES) as usize, 7)
        .unwrap();
    cpu.write_register(arm::CPSR, &0xd3u32.to_le_bytes())
        .unwrap();
    let words = |words: &[u32]| words.iter().flat_map(|word| word.to_le_bytes()).collect();
    let caller: Vec<u8> = words(&[
        0xeb00_0001, // bl f
        0xe284_4001, // add r4, r4, #1
        0xeaff_fffc, // b loop
        0xe285_5001, // f: add r5, r5, #1
        0xe286_6040, // add r6, r6, #64
        0xe12f_ff16, // bx r6
    ]);
    cpu.write_memory(LOOP, &caller).unwrap();
    cpu.write_memory(DATA, &3u32.to_le_bytes()).unwrap();
    let mut target = [0xe591_2000u32, 0xe087_7002].repeat(7); // ldr r2, [r1]; add r7, r7, r2
    target.extend([0xe087_7005, 0xe12f_ff1e]); // add r7, r7, r5; bx lr
    let target: Vec<u8> = words(&target);
    assert_eq!(target.len() as u64, TARGET_BYTES);
    cpu.write_memory(TARGETS, &target.repeat(CALLS as usize))
        .unwrap();
    cpu.write_register(arm::CORE[1], &(DATA as u32).to_le_bytes())
        .unwrap();
    cpu.write_register(
        arm::CORE[6],
        &((TARGETS - TARGET_BYTES) as u32).to_le_bytes(),
    )
    .unwrap();
    cpu.set_loop_window(true).unwrap();
    let instructions = CALLS * INSTRUCTIONS_PER_CALL;
    let exit = cpu
        .run(Run {
            begin: LOOP,
            until: None,
            watchdog_us: 0,
            instructions: Some(instructions as usize),
        })
        .unwrap();
    assert!(matches!(exit, Exit::Stopped), "{exit:?}");
    let mut regs = [0; 16];
    cpu.read_scalars(&arm::CORE, &mut regs).unwrap();
    let mut cpsr = [0];
    cpu.read_scalars(&[arm::CPSR], &mut cpsr).unwrap();
    State {
        regs,
        cpsr: cpsr[0],
        instructions: cpu.instruction_progress().unwrap(),
    }
}

#[test]
fn returns_after_a_code_store_clear_within_a_run_match_a_large_store() {
    use fujimod_emulator_cpu_unicorn::{Library, aprofile};

    let translated = |megabytes| {
        let size = TranslatedCodeMegabytes::new(megabytes).unwrap();
        let cpu = Core::new_a7(CodeTracker::default(), Some(size)).unwrap();
        let state = run_calls(&cpu);
        (state, cpu.exit_counters().unwrap()["block_translations"])
    };
    let (large, large_translations) = translated(TranslatedCodeMegabytes::MAX);
    assert_eq!(large.regs[4], CALLS);
    assert_eq!(large.regs[5], CALLS);
    assert_eq!(large.regs[7], CALLS * 21 + CALLS * (CALLS + 1) / 2);
    assert_eq!(large.regs[15], LOOP);
    assert_eq!(large.instructions, CALLS * INSTRUCTIONS_PER_CALL);
    // Every block is translated once: the call, its return, `f` and the targets.
    assert_eq!(large_translations, CALLS + 3);

    let raw = Library::linked()
        .unwrap()
        .open(Model::CortexA7, 1 << 20)
        .unwrap();
    let reference = run_calls(&aprofile::Core::new(raw, Default::default()).unwrap());
    assert_eq!(large, reference, "128 MiB store versus Unicorn");

    let (small, small_translations) = translated(TranslatedCodeMegabytes::MIN);
    // Only a clear makes the loop's own blocks be translated again.
    assert!(
        small_translations > large_translations,
        "the small store was never cleared: {small_translations} translations"
    );
    assert_eq!(small, large, "8 MiB store versus 128 MiB store");
}
