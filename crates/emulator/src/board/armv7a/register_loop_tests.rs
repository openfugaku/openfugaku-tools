//! Cortex-A7 processors that all stand in counted register loops are held:
//! their turns are accounted instead of run. Held or run, on every CPU
//! engine and however the run is cut into calls, the board passes through
//! the same states.
use super::event_tests::{
    Drive, IRQS_ON, Layout, Program, QUANTUM, WFI, board, board_in, everything, run_to,
};
use super::*;
use crate::board::factory;
use serde_json::Value;

const IRQS_MASKED: u32 = 0xd3;
/// The counted loops: a nested count down that cleans a data cache by set
/// and way, as a cache flush does, and sums into r10.
const LOOP: [u32; 8] = [
    0xe1a0_1003, // mov r1, r3
    0xe187_2811, // orr r2, r7, r1, lsl r8
    0x0e07_2f5a, // mcreq p15, 0, r2, c7, c10, 2
    0xe251_1001, // subs r1, r1, #1
    0xaaff_fffb, // bge to the orr
    0xe082_a000, // add r10, r2, r0
    0xe250_0001, // subs r0, r0, #1
    0xaaff_fff7, // bge to the mov
];
/// Instructions before the loop.
const PREFIX: u64 = 4;

/// Count down from `rounds` around the loop, then wait for good.
fn counting(rounds: u32) -> Vec<u32> {
    let mut words = vec![
        0xe300_0000 | (rounds >> 12) << 16 | rounds & 0xfff, // movw r0, #rounds
        0xe3a0_3003,                                         // mov r3, #3
        0xe3a0_7007,                                         // mov r7, #7
        0xe3a0_8003,                                         // mov r8, #3
    ];
    words.extend(LOOP);
    words.extend([WFI, 0xeaff_fffd]); // and back to the WFI
    words
}

/// Holds need an engine that admits them, which is Dynarmic: where a build
/// has none, these tests are reported as ignored instead of passing without
/// holding anything.
macro_rules! hold_test {
    ($(#[$meta:meta])* fn $name:ident() $body:block) => {
        $(#[$meta])*
        #[test]
        #[cfg_attr(
            not(all(
                feature = "dynarmic",
                any(target_arch = "aarch64", target_arch = "x86_64"),
                any(target_os = "linux", target_os = "macos", target_os = "windows")
            )),
            ignore = "held loops need the Dynarmic engine, which this build does not have"
        )]
        fn $name() $body
    };
}

/// The engine that never holds, and the one that does.
const ENGINES: [&str; 2] = ["unicorn", "dynarmic"];

/// Instructions asked for in one call: all that are left to the next state
/// the test looks at, and two sizes that cut the way there elsewhere.
const CALLS: [u64; 3] = [u64::MAX, 211, 61];

type Seen = (Value, Vec<u64>, [u8; 8]);

/// Hold proven loops, or run every instruction: without holds the engines'
/// own loop acceleration is off too, so that what held loops are compared
/// with shares no proof with them.
fn set_holds(board: &Board, holds: bool) {
    board.set_register_loop_holds(holds);
    if !holds {
        for core in 0..board.instruction_counts().len() {
            board
                .cpu(core)
                .unwrap()
                .set_loop_mode(fujimod_emulator_cpu::loops::LoopMode::Disabled)
                .unwrap();
        }
    }
}

/// Entries the board accounted for held loops.
fn held(board: &Board) -> u64 {
    let statistics = board.loop_statistics().unwrap();
    statistics
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|core| core["loop_register_held_instructions"].as_u64())
        .sum()
}

/// Run the board `build` makes to `end` board instructions on each of
/// `engines`, with and without holds, in calls of each of `CALLS`
/// instructions. Every way must pass through the same states at every
/// multiple of `every` instructions and at the end; `at`, if any, then acts
/// on the stopped board. Without `at`, one more run goes to the end in a
/// single call and must end in the same state. Returns the entries each
/// engine accounted for held loops when holding.
fn compare(
    engines: &[&'static str],
    build: &dyn Fn(&str) -> Board,
    end: u64,
    every: u64,
    at: Option<&dyn Fn(&mut Board, u64)>,
) -> Vec<(&'static str, u64)> {
    assert!(factory::dynarmic_available());
    let totals: Vec<u64> = (every..end).step_by(every as usize).chain([end]).collect();
    let mut reference: Option<(String, Vec<Seen>)> = None;
    let mut accounted = vec![];
    for &engine in engines {
        for holds in [false, true] {
            for call in CALLS
                .into_iter()
                .map(Some)
                .chain(at.is_none().then_some(None))
            {
                let mut board = build(engine);
                set_holds(&board, holds);
                let mut states = vec![];
                let run = match call {
                    Some(call) => {
                        for &total in &totals {
                            run_to(&mut board, total, call);
                            states.push(everything(&board));
                            if let Some(at) = at {
                                at(&mut board, total);
                            }
                        }
                        format!("{engine}, holds {holds}, {call} a call")
                    }
                    None => {
                        run_to(&mut board, end, u64::MAX);
                        states.push(everything(&board));
                        format!("{engine}, holds {holds}, one call")
                    }
                };
                if !holds {
                    assert_eq!(held(&board), 0, "{run}");
                } else if call == Some(u64::MAX) {
                    accounted.push((engine, held(&board)));
                }
                match &reference {
                    None => reference = Some((run, states)),
                    Some((first, expected)) if call.is_none() => {
                        assert_eq!(states.last(), expected.last(), "{run} against {first}");
                    }
                    Some((first, expected)) => {
                        assert_eq!(states.len(), expected.len());
                        for (at, (state, expected)) in states.iter().zip(expected).enumerate() {
                            assert_eq!(state, expected, "{run} against {first}, state {at}");
                        }
                    }
                }
            }
        }
    }
    accounted
}

fn programs(programs: &[(u32, Vec<u32>)]) -> Vec<Program<'_>> {
    programs
        .iter()
        .map(|(cpsr, words)| Program {
            cpsr: *cpsr,
            r1: 0,
            words,
        })
        .collect()
}

/// `compare` for programs on the plain board, on both engines.
fn check(
    programs_: &[(u32, Vec<u32>)],
    line: &[(u64, Drive)],
    end: u64,
    every: u64,
) -> Vec<(&'static str, u64)> {
    let programs = programs(programs_);
    compare(
        &ENGINES,
        &|engine| board(engine, &programs, line),
        end,
        every,
        None,
    )
}

/// The engine that admits holds accounted at least this many of the loops'
/// entries.
fn assert_held(accounted: &[(&'static str, u64)], at_least: u64) {
    let entries: Vec<_> = accounted
        .iter()
        .filter(|(engine, _)| *engine == "dynarmic")
        .collect();
    assert_eq!(entries.len(), 1, "{accounted:?}");
    assert!(entries[0].1 >= at_least, "{accounted:?}");
}

hold_test! {
    /// Three processors count down different distances. Each leaves its loop at
    /// its own time and the rest are held again.
    fn held_loops_pass_through_the_states_of_running_them() {
        let programs: Vec<_> = [300, 420, 260]
            .into_iter()
            .map(|rounds| (IRQS_MASKED, counting(rounds)))
            .collect();
        let entries: u64 = [300u64, 420, 260]
            .iter()
            .map(|rounds| PREFIX + (rounds + 1) * 20)
            .sum();
        let accounted = check(&programs, &[], entries + 64, 997);
        assert_held(&accounted, entries / 2);
    }
}

hold_test! {
    /// An interrupt a held processor takes runs its handler at the same
    /// instruction as without holds; one it masks leaves it held.
    fn an_interrupt_reaches_a_held_processor_at_its_instruction() {
        let line = [(2001, Drive::Pulse), (5003, Drive::Pulse)];
        for first in [IRQS_ON, IRQS_MASKED] {
            let programs = [
                (first, counting(400)),
                (IRQS_ON, counting(400)),
                (IRQS_MASKED, counting(400)),
            ];
            let accounted = check(&programs, &line, 3 * 401 * 20 + 200, 499);
            assert_held(&accounted, 3 * 400 * 20 / 2);
        }
    }
}

hold_test! {
    /// A device writes an instruction of a held loop: its processor executes the
    /// new instruction from its next turn on. The loop it makes no longer
    /// proves, so no processor is held after the write.
    fn a_write_to_a_held_loops_code_takes_effect_at_its_tick() {
        // ADD r10, r10, r0 in the place of the second processor's ADD r10, r2, r0.
        let address = 0x2000 + 4 * (PREFIX + 5);
        let line = [(3001, Drive::Store(address, 0xe08a_a000))];
        let programs = [(IRQS_MASKED, counting(400)), (IRQS_MASKED, counting(400))];
        let accounted = check(&programs, &line, 2 * 401 * 20 + 200, 499);
        assert_held(&accounted, 4000);
    }
}

/// A count down of register arithmetic alone, with no cache operation. Each
/// round's results follow from the counter and registers the loop leaves alone.
const PLAIN: [u32; 4] = [
    0xe187_2810, // orr r2, r7, r0, lsl r8
    0xe082_a000, // add r10, r2, r0
    0xe250_0001, // subs r0, r0, #1
    0xaaff_fffb, // bge to the orr
];
/// A count down that sums into a register it also reads: a round's result
/// depends on the rounds before it, which the proof does not follow.
const SUMMING: [u32; 4] = [
    0xe08a_a000, // add r10, r10, r0
    0xe029_900a, // eor r9, r9, r10
    0xe250_0001, // subs r0, r0, #1
    0xaaff_fffb, // bge to the add
];
/// The same count down with a load in every round.
const LOADING: [u32; 4] = [
    0xe08a_a000, // add r10, r10, r0
    0xe59f_9000, // ldr r9, [pc]
    0xe250_0001, // subs r0, r0, #1
    0xaaff_fffb, // bge to the add
];
const NOP: u32 = 0xe1a0_0000;

/// Count down from `rounds` around `body` after `pad` more instructions,
/// then wait for good.
fn counting_around(rounds: u32, pad: usize, body: &[u32]) -> Vec<u32> {
    let mut words = vec![0xe300_0000 | (rounds >> 12) << 16 | rounds & 0xfff]; // movw r0, #rounds
    words.extend(std::iter::repeat_n(NOP, pad));
    words.extend(body);
    words.extend([WFI, 0xeaff_fffd]); // and back to the WFI
    words
}

hold_test! {
    /// The proof is of the instructions, not of a place or a known routine: a
    /// plain count down that does no cache maintenance is held wherever it lies
    /// in its program, and passes through the states of running it.
    fn any_register_count_down_is_held_wherever_it_lies() {
        let shapes = [(2000u32, 0usize), (2600, 3), (1800, 7)];
        let programs: Vec<_> = shapes
            .iter()
            .map(|&(rounds, pad)| (IRQS_MASKED, counting_around(rounds, pad, &PLAIN)))
            .collect();
        let entries: u64 = shapes
            .iter()
            .map(|&(rounds, pad)| 1 + pad as u64 + (u64::from(rounds) + 1) * 4)
            .sum();
        let accounted = check(&programs, &[], entries + 64, 997);
        assert_held(&accounted, entries / 2);
    }
}

hold_test! {
    /// Loops of the same shape that the proof does not cover are never held, and
    /// run as they always did: one that reads memory in every round, and one
    /// whose rounds depend on each other.
    fn a_count_down_the_proof_does_not_cover_is_never_held() {
        for body in [LOADING, SUMMING] {
            let programs: Vec<_> = [2000u32, 2600, 1800]
                .into_iter()
                .map(|rounds| (IRQS_MASKED, counting_around(rounds, 0, &body)))
                .collect();
            let accounted = check(&programs, &[], 3 * 2700 * 4, 997);
            for (engine, entries) in accounted {
                assert_eq!(entries, 0, "{engine} held a loop without a proof");
            }
        }
    }
}

/// The Dynarmic board's states at every `every` instructions up to `end`, or
/// the error that ended its run, with holds and without.
fn dynarmic_states(
    build: &dyn Fn() -> Board,
    end: u64,
    every: u64,
) -> [(Vec<Seen>, Option<String>, u64); 2] {
    [false, true].map(|holds| {
        let mut board = build();
        set_holds(&board, holds);
        let mut states = vec![];
        let mut error = None;
        for _ in (0..end).step_by(every as usize) {
            match board.run_for_instructions(every, QUANTUM) {
                Ok(_) => states.push(everything(&board)),
                Err(reason) => {
                    error = Some(reason.to_string());
                    break;
                }
            }
        }
        (states, error, held(&board))
    })
}

hold_test! {
    /// A word with MOV's opcode and a first-operand field that is not zero is
    /// not an instruction of this processor. A count down around one is no
    /// proven loop, also where the processors stand in it before any of them
    /// has executed the word: they run it and meet what the word does.
    fn a_count_down_around_a_word_that_is_no_instruction_is_not_held() {
        let mut words = vec![
            0xe300_07d0, // movw r0, #2000
            0xea00_0000, // b past the first word of the loop
            0xe3a1_2001, // MOV r2, #1 with r1 as a first operand
        ];
        words.extend([0xe1a0_3004; 12]); // mov r3, r4
        words.extend([
            0xe250_0001, // subs r0, r0, #1
            0xaaff_fff0, // bge to the word
            WFI,
            0xeaff_fffd,
        ]);
        let programs_ = [(IRQS_MASKED, words.clone()), (IRQS_MASKED, words)];
        let programs = programs(&programs_);
        let [run, held] = dynarmic_states(&|| board("dynarmic", &programs, &[]), 4096, 64);
        assert_eq!(held.2, 0, "a loop with the word was held");
        assert_eq!((&held.0, &held.1), (&run.0, &run.1));
    }
}

/// Two processors whose second sees the upper half of the RAM at the
/// addresses where the first sees the lower half. The second executes
/// `executed`; `elsewhere` lies where its addresses would be in the lower
/// half, which it never executes.
fn second_sees_upper_half(
    engine: &str,
    executed: &[u32],
    elsewhere: &[u32],
    line: &[(u64, Drive)],
) -> Board {
    let first = counting_around(2600, 0, &PLAIN);
    let programs = [
        Program {
            cpsr: IRQS_MASKED,
            r1: 0,
            words: &first,
        },
        Program {
            cpsr: IRQS_MASKED,
            r1: 0,
            words: elsewhere,
        },
    ];
    let layout = Layout {
        ram: 0x8000,
        mappings: serde_json::json!([
            {"core":0,"address":0,"physical":0,"size":0x4000,"permissions":7},
            {"core":1,"address":0,"physical":0x4000,"size":0x4000,"permissions":7}
        ]),
        decoders: serde_json::json!([]),
        starts: vec![0x1000, 0x2000],
        images: vec![(0x6000, executed.to_vec())],
    };
    board_in(engine, &programs, line, &layout)
}

hold_test! {
    /// The proof is of the instructions a processor executes: those its own
    /// view of memory gives it, not the RAM that lies at the same address.
    /// A loop that does not prove is run although a loop that would prove
    /// lies at its address in another part of the RAM.
    fn a_loop_is_proven_from_the_memory_its_processor_executes() {
        let proves = counting_around(2600, 0, &PLAIN);
        let does_not = counting_around(2600, 0, &SUMMING);
        let accounted = compare(
            &ENGINES,
            &|engine| second_sees_upper_half(engine, &does_not, &proves, &[]),
            2 * 2700 * 4,
            997,
            None,
        );
        assert_held(&accounted, 0);
        assert_eq!(accounted.iter().map(|(_, entries)| entries).sum::<u64>(), 0);
    }
}

hold_test! {
    /// And a loop that proves is held where its processor executes it,
    /// whatever lies at its address elsewhere. A write to the instructions it
    /// executes takes effect at its tick: the loop they make no longer
    /// proves, and it runs.
    fn a_held_loop_follows_writes_to_the_memory_its_processor_executes() {
        let proves = counting_around(2600, 0, &PLAIN);
        let does_not = counting_around(2600, 0, &SUMMING);
        // ADD r10, r10, r0 in the place of the second processor's ADD r10, r2, r0.
        let line = [(5001, Drive::Store(0x6000 + 4 * 2, 0xe08a_a000))];
        let accounted = compare(
            &ENGINES,
            &|engine| second_sees_upper_half(engine, &proves, &does_not, &line),
            2 * 2700 * 4,
            997,
            None,
        );
        assert_held(&accounted, 6000);
    }
}

hold_test! {
    /// A device switches a memory decoder, and a held processor's addresses
    /// show other RAM with other instructions. No byte of the loop it was
    /// held in is written. It executes the new instructions from its next
    /// turn on.
    fn a_held_loop_follows_a_memory_decoder() {
        let first = counting_around(4000, 0, &PLAIN);
        let programs = [
            Program { cpsr: IRQS_MASKED, r1: 0, words: &first },
            Program { cpsr: IRQS_MASKED, r1: 0, words: &[] },
        ];
        let window = |physical: u64| {
            serde_json::json!({
                "processors":[{"core":1,"address":0x8000,"physical":physical,"size":0x1000,"permissions":7}],
                "dma":[]
            })
        };
        let layout = Layout {
            ram: 0xa000,
            mappings: serde_json::json!([
                {"core":0,"address":0,"physical":0,"size":0x4000,"permissions":7},
                {"core":1,"address":0,"physical":0,"size":0x4000,"permissions":7},
                {"core":1,"address":0x8000,"physical":0x8000,"size":0x1000,"permissions":7}
            ]),
            decoders: serde_json::json!([{"initial":0,"choices":[window(0x8000), window(0x9000)]}]),
            starts: vec![0x1000, 0x8000],
            images: vec![
                (0x8000, counting_around(4000, 0, &PLAIN)),
                (0x9000, counting_around(4000, 0, &SUMMING)),
            ],
        };
        let line = [(6001, Drive::Select(0, 1))];
        let accounted = compare(
            &ENGINES,
            &|engine| board_in(engine, &programs, &line, &layout),
            2 * 4100 * 4,
            997,
            None,
        );
        assert_held(&accounted, 2000);
    }
}

/// Turn on address translation through the first-level table at 0x8000, then
/// count down from `rounds` around `body` and wait for good.
fn translated(rounds: u32, body: &[u32]) -> Vec<u32> {
    let mut words = vec![
        0xe308_0000,                                         // movw r0, #0x8000
        0xee02_0f10,                                         // mcr p15, 0, r0, c2, c0, 0: the table
        0xe3a0_0001,                                         // mov r0, #1
        0xee03_0f10, // mcr p15, 0, r0, c3, c0, 0: its domain is checked
        0xee11_0f10, // mrc p15, 0, r0, c1, c0, 0
        0xe380_0001, // orr r0, r0, #1
        0xee01_0f10, // mcr p15, 0, r0, c1, c0, 0: translate
        0xe300_0000 | (rounds >> 12) << 16 | rounds & 0xfff, // movw r0, #rounds
    ];
    words.extend(body);
    words.extend([WFI, 0xeaff_fffd]);
    words
}

hold_test! {
    /// A device writes a translation table entry, and a held processor's
    /// page shows other RAM with other instructions. No byte of the loop it
    /// was held in is written. It executes the new instructions from its
    /// next turn on. What a table write does without a TLB invalidation is
    /// each engine's own, so this compares the engine that holds with itself.
    fn a_held_loop_follows_its_translation_tables() {
        let programs_ = [
            (IRQS_MASKED, translated(4000, &PLAIN)),
            (IRQS_MASKED, translated(4000, &PLAIN)),
        ];
        let programs = programs(&programs_);
        // One first-level entry to a second-level table of small pages, each
        // at its own address, all access allowed.
        let mut second = vec![0u32; 256];
        for (page, entry) in second.iter_mut().enumerate().take(16) {
            *entry = (page as u32) << 12 | 0x32;
        }
        let layout = Layout {
            ram: 0x10000,
            mappings: serde_json::json!([
                {"core":0,"address":0,"physical":0,"size":0x10000,"permissions":7},
                {"core":1,"address":0,"physical":0,"size":0x10000,"permissions":7}
            ]),
            decoders: serde_json::json!([]),
            starts: vec![0x1000, 0x2000],
            images: vec![
                (0x8000, vec![0xc001]),
                (0xc000, second),
                (0x5000, translated(4000, &SUMMING)),
            ],
        };
        // The second processor's page is now the RAM at 0x5000.
        let line = [(6001, Drive::Store(0xc000 + 4 * 2, 0x5032))];
        let accounted = compare(
            &["dynarmic"],
            &|engine| board_in(engine, &programs, &line, &layout),
            2 * 4100 * 4,
            997,
            None,
        );
        assert_held(&accounted, 2000);
    }
}

hold_test! {
    /// An interrupt asserted on a processor itself, not through the board's
    /// interrupt controller, is taken at the processor's next instruction
    /// like any other: the board does not hold a processor that has one to
    /// take.
    fn an_interrupt_asserted_on_the_processor_is_taken() {
        let programs_ = [
            (IRQS_MASKED, counting_around(3000, 0, &PLAIN)),
            (IRQS_ON, counting_around(3000, 0, &PLAIN)),
        ];
        let programs = programs(&programs_);
        // Both processors have finished a slice at this count, and the
        // first runs next.
        let asserted = 4 * 496;
        let accounted = compare(
            &ENGINES,
            &|engine| board(engine, &programs, &[]),
            12 * 496,
            496,
            Some(&|board, total| {
                if total == asserted {
                    board
                        .cpu(1)
                        .unwrap()
                        .set_interrupt(fujimod_emulator_cpu::Interrupt::Irq, true)
                        .unwrap();
                }
            }),
        );
        assert_held(&accounted, 1000);
    }
}

hold_test! {
    /// A portable keyframe taken wherever a call ends, in the middle of a held
    /// processor's turn too, is the one taken there without holds.
    fn a_keyframe_does_not_tell_whether_processors_were_held() {
        let programs_ = [
            (IRQS_MASKED, counting_around(900, 0, &PLAIN)),
            (IRQS_MASKED, counting_around(700, 3, &PLAIN)),
        ];
        let programs = programs(&programs_);
        let frames = [false, true].map(|holds| {
            let mut board = board("dynarmic", &programs, &[]);
            set_holds(&board, holds);
            let frames: Vec<_> = (1..=120)
                .map(|call| {
                    // Calls of 61 and 3 instructions end inside turns of 8.
                    board
                        .run_for_instructions(if call % 2 == 0 { 61 } else { 3 }, QUANTUM)
                        .unwrap();
                    let frame = board.checkpoint(None).unwrap();
                    frame.export().unwrap()
                })
                .collect();
            (frames, held(&board))
        });
        assert!(frames[1].1 >= 2000, "held only {} entries", frames[1].1);
        for (at, (held, run)) in frames[1].0.iter().zip(&frames[0].0).enumerate() {
            assert_eq!(held.diff(run), None, "after call {at}");
            assert!(held.to_bytes().unwrap() == run.to_bytes().unwrap(), "after call {at}");
        }
    }
}

hold_test! {
    /// A board asked to accelerate no loops, or only to measure them, holds
    /// none; asked again to accelerate, it holds.
    fn the_boards_loop_mode_governs_holds() {
        use fujimod_emulator_cpu::loops::LoopMode;
        let programs_ = [
            (IRQS_MASKED, counting_around(900, 0, &PLAIN)),
            (IRQS_MASKED, counting_around(700, 3, &PLAIN)),
        ];
        let programs = programs(&programs_);
        let entries = |modes: &[LoopMode]| {
            let mut board = board("dynarmic", &programs, &[]);
            for &mode in modes {
                board.set_loop_mode(mode).unwrap();
            }
            run_to(&mut board, 4000, u64::MAX);
            (held(&board), everything(&board))
        };
        let (accelerated, state) = entries(&[]);
        assert!(accelerated >= 2000, "held only {accelerated} entries");
        for mode in [LoopMode::Disabled, LoopMode::Measure] {
            assert_eq!(entries(&[mode]), (0, state.clone()), "{mode:?}");
            assert_eq!(entries(&[mode, LoopMode::Accelerate]), (accelerated, state.clone()));
        }
    }
}

hold_test! {
    /// With turns of 64 instructions, as boards run, held loops pass through
    /// the states of running them on both engines.
    fn held_loops_pass_through_the_same_states_in_turns_of_64() {
        let programs_: Vec<_> = [300, 420, 260]
            .into_iter()
            .map(|rounds| (IRQS_MASKED, counting(rounds)))
            .collect();
        let programs = programs(&programs_);
        let mut reference: Option<Vec<Seen>> = None;
        for engine in ENGINES {
            for holds in [false, true] {
                let mut board = board(engine, &programs, &[]);
                set_holds(&board, holds);
                let states: Vec<_> = (0..23)
                    .map(|_| {
                        board.run_for_instructions(997, 64).unwrap();
                        everything(&board)
                    })
                    .collect();
                if engine == "dynarmic" && holds {
                    assert!(held(&board) >= 8000, "held only {}", held(&board));
                }
                match &reference {
                    None => reference = Some(states),
                    Some(expected) => assert!(&states == expected, "{engine}, holds {holds}"),
                }
            }
        }
    }
}

hold_test! {
    // A core asleep after one start still has a distant pair. Peers can
    // hold without it, then an interrupt brings it back into the test.
    fn hold_attempts_match_full_scans_across_sleep_and_wake() {
        let mut sleeper = vec![WFI];
        sleeper.extend(counting(350));
        let code = [
            (IRQS_ON, sleeper),
            (IRQS_MASKED, counting(280)),
            (IRQS_MASKED, counting(180)),
        ];
        let run = |reference| {
            let mut b = board("dynarmic", &programs(&code), &[(411, Drive::Pulse)]);
            b.reference_turns = reference;
            let mut trace = Vec::new();
            for end in [700, 1900, 4000, 8400, 13000, 17000] {
                run_to(&mut b, end, u64::MAX);
                trace.push((everything(&b), b.loop_statistics().unwrap()));
            }
            assert!(held(&b) > 0);
            trace
        };
        assert_eq!(run(false), run(true));
    }
}
