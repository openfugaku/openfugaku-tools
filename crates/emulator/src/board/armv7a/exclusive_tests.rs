//! A Cortex-A7's exclusives give the same results on every CPU engine. The
//! board performs the ARM-state ones on the cluster monitor, which exception
//! entries leave alone. Unicorn runs the Thumb-state ones on its own
//! value-checked monitor.
use super::event_tests::{Program, board, everything, register, run_to, runs};
use super::*;

const DATA: u64 = 0x3000;
/// Supervisor mode in Thumb state with IRQs taken.
const THUMB: u32 = 0x73;
const WFI: u32 = 0xe320_f003;
/// GICD_SGIR value: SGI 1 to the writing core.
const SGI_TO_SELF: u32 = 0x0200_0001;

/// Two Thumb halfwords as the little-endian word that holds them.
const fn pair(first: u16, second: u16) -> u32 {
    first as u32 | (second as u32) << 16
}
const NOP: u16 = 0x46c0;
/// LDREX r3,[r2].
const LOAD: u32 = pair(0xe852, 0x3f00);
/// STREX r8,r3,[r2] and STREX r9,r3,[r2].
const STORE: u32 = pair(0xe842, 0x3800);
const STORE_AGAIN: u32 = pair(0xe842, 0x3900);
/// STREX r8,r3,[r2,#4].
const STORE_NEXT_WORD: u32 = pair(0xe842, 0x3801);
/// ADDS r3,#1 and STR r3,[r2], each with a NOP.
const INCREMENT: u32 = pair(0x3301, NOP);
const PLAIN_STORE: u32 = pair(0x6013, NOP);
/// STR r1,[r0,#0xf00]: writes r1 to the distributor's GICD_SGIR.
const SEND_SGI: u32 = pair(0xf8c0, 0x1f00);
/// BX pc and a NOP, at a word boundary: continue in ARM state at the next word.
const TO_ARM: u32 = pair(0x4778, NOP);

/// The IRQ handler: count, acknowledge, end, then an ARM-state exclusive
/// pair on the word after DATA, as a kernel taking a lock, and return.
const HANDLER: [u32; 7] = [
    0xe286_6001, // ADD r6,r6,#1
    0xe594_500c, // LDR r5,[r4,#0xc]
    0xe584_5010, // STR r5,[r4,#0x10]
    0xe282_c004, // ADD r12,r2,#4
    0xe19c_7f9f, // LDREX r7,[r12]
    0xe18c_af97, // STREX r10,r7,[r12]
    0xe25e_f004, // SUBS pc,lr,#4
];

/// What a one-core Thumb program left behind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Left {
    /// The store-exclusives' results in r8 and r9 (5 where none wrote it).
    results: [u64; 2],
    handled: u64,
    word: u32,
}

/// Run a one-core Thumb program every way until it waits. Each run must leave
/// `expected`, and all the same board state.
fn check(words: &[u32], r1: u32, expected: Left) {
    check_from(THUMB, words, r1, expected);
}

/// The same for a program that starts with `cpsr`.
fn check_from(cpsr: u32, words: &[u32], r1: u32, expected: Left) {
    check_with(cpsr, &HANDLER, words, r1, expected);
}

/// The same with `handler` at the IRQ vector.
fn check_with(cpsr: u32, handler: &[u32], words: &[u32], r1: u32, expected: Left) {
    let mut states = vec![];
    for run @ (engine, step) in runs() {
        let program = Program { cpsr, r1, words };
        let mut board = board(engine, std::slice::from_ref(&program), &[]);
        let handler: Vec<_> = handler.iter().flat_map(|w| w.to_le_bytes()).collect();
        board.write_physical(0x18, &handler).unwrap();
        board
            .cpu(0)
            .unwrap()
            .write_register(arm::CORE[8], &5u32.to_le_bytes())
            .unwrap();
        run_to(&mut board, 1000, step);
        assert_eq!(
            board.state()["waiting"],
            serde_json::json!([true]),
            "{run:?}"
        );
        let mut word = [0; 4];
        board.read_physical(DATA, &mut word).unwrap();
        let left = Left {
            results: [8, 9].map(|r| register(&board, 0, arm::CORE[r])),
            handled: register(&board, 0, arm::CORE[6]),
            word: u32::from_le_bytes(word),
        };
        assert_eq!(left, expected, "{run:?}");
        states.push((run, everything(&board)));
    }
    for (run, state) in &states[1..] {
        assert_eq!(state, &states[0].1, "{run:?} against {:?}", states[0].0);
    }
}

/// An interrupt arrives between a Thumb LDREX and its STREX, and the handler
/// runs an ARM-state exclusive pair on another word. The Thumb STREX still
/// succeeds: neither the exception nor the cluster monitor ends a Thumb-state
/// reservation.
#[test]
fn a_thumb_reservation_outlives_an_interrupt_that_takes_an_arm_state_lock() {
    check(
        &[
            LOAD,
            SEND_SGI,
            pair(0x3301, 0xe842),
            pair(0x3800, NOP),
            TO_ARM,
            WFI,
        ],
        SGI_TO_SELF,
        Left {
            results: [0, 5],
            handled: 1,
            word: 1,
        },
    );
}

/// A Thumb STREX to another address than the LDREX fails, and ends the
/// reservation: the STREX to the loaded address then fails too.
#[test]
fn a_thumb_strex_to_another_address_fails_and_ends_the_reservation() {
    check(
        &[LOAD, INCREMENT, STORE_NEXT_WORD, STORE_AGAIN, TO_ARM, WFI],
        0,
        Left {
            results: [1, 1],
            handled: 0,
            word: 0,
        },
    );
}

/// The monitor checks the value: a plain store of the loaded value between
/// the pair lets the STREX succeed, and a second STREX finds no reservation.
#[test]
fn a_thumb_strex_succeeds_while_memory_holds_the_loaded_value() {
    check(
        &[
            LOAD,
            PLAIN_STORE,
            INCREMENT,
            STORE,
            STORE_AGAIN,
            TO_ARM,
            WFI,
        ],
        0,
        Left {
            results: [0, 1],
            handled: 0,
            word: 1,
        },
    );
}

/// A plain store of another value between the pair makes the STREX fail.
#[test]
fn a_thumb_strex_fails_once_memory_holds_another_value() {
    check(
        &[LOAD, INCREMENT, PLAIN_STORE, INCREMENT, STORE, TO_ARM, WFI],
        0,
        Left {
            results: [1, 5],
            handled: 0,
            word: 1,
        },
    );
}

/// A Thumb STREX that succeeds is a store like any other to the cluster
/// monitor: it ends the ARM-state reservation the core took on that word.
#[test]
fn a_thumb_strex_ends_an_arm_state_reservation_on_its_word() {
    check_from(
        0xd3,
        &[
            0xe192_7f9f, // LDREX r7,[r2]
            0xe28f_c001, // ADD r12,pc,#1
            0xe12f_ff1c, // BX r12: continue in Thumb state at the next word
            LOAD,
            INCREMENT,
            STORE,
            TO_ARM,
            0xe182_9f97, // STREX r9,r7,[r2]
            WFI,
        ],
        0,
        Left {
            results: [0, 1],
            handled: 0,
            word: 1,
        },
    );
}

/// Core 0 loads exclusively in Thumb state; core 1 then stores another value
/// and takes an ARM-state reservation on the word. Core 0's STREX fails on
/// the value, and core 1's STREX gives the same result on every engine.
#[test]
fn a_failing_thumb_strex_and_a_peers_arm_state_reservation_agree_on_every_engine() {
    const ARM_NOP: u32 = 0xe1a0_0000;
    let mut states = vec![];
    for run @ (engine, step) in runs() {
        let programs = [
            Program {
                cpsr: THUMB,
                r1: 0,
                words: &[
                    LOAD,
                    pair(NOP, NOP),
                    pair(NOP, NOP),
                    pair(NOP, NOP),
                    pair(NOP, 0xe842), // STREX r8,r3,[r2] starts the second slice
                    pair(0x3800, NOP),
                    TO_ARM,
                    WFI,
                ],
            },
            Program {
                cpsr: 0xd3,
                r1: 7,
                words: &[
                    0xe582_1000, // STR r1,[r2]
                    0xe192_7f9f, // LDREX r7,[r2]
                    ARM_NOP,
                    ARM_NOP,
                    ARM_NOP,
                    ARM_NOP,
                    ARM_NOP,
                    ARM_NOP,
                    0xe182_af97, // STREX r10,r7,[r2]
                    WFI,
                ],
            },
        ];
        let mut board = board(engine, &programs, &[]);
        run_to(&mut board, 1000, step);
        assert_eq!(
            board.state()["waiting"],
            serde_json::json!([true, true]),
            "{run:?}"
        );
        let mut word = [0; 4];
        board.read_physical(DATA, &mut word).unwrap();
        // Core 0's STREX fails; what core 1's does is Unicorn's to say.
        assert_eq!(register(&board, 0, arm::CORE[8]), 1, "{run:?}");
        states.push((
            run,
            register(&board, 1, arm::CORE[10]),
            u32::from_le_bytes(word),
            everything(&board),
        ));
    }
    for (run, peer, word, state) in &states[1..] {
        assert_eq!(
            (peer, word),
            (&states[0].1, &states[0].2),
            "{run:?} against {:?}",
            states[0].0
        );
        assert_eq!(state, &states[0].3, "{run:?} against {:?}", states[0].0);
    }
    // Recorded from Unicorn: the failing STREX writes the loaded word back,
    // which ends the peer's reservation.
    assert_eq!((states[0].1, states[0].2), (1, 7));
}

/// An IRQ entry does not end an ARM-state reservation: a handler that runs no
/// exclusive and stores nothing to the reserved word leaves the STREX to
/// succeed.
#[test]
fn an_arm_state_reservation_outlives_an_interrupt() {
    check_with(
        0x53,
        &[
            0xe286_6001, // ADD r6,r6,#1
            0xe594_500c, // LDR r5,[r4,#0xc]
            0xe584_5010, // STR r5,[r4,#0x10]
            0xe25e_f004, // SUBS pc,lr,#4
        ],
        &[
            0xe192_3f9f, // LDREX r3,[r2]
            0xe580_1f00, // STR r1,[r0,#0xf00]: the SGI
            0xe283_3001, // ADD r3,r3,#1
            0xe182_8f93, // STREX r8,r3,[r2]
            WFI,
        ],
        SGI_TO_SELF,
        Left {
            results: [0, 5],
            handled: 1,
            word: 1,
        },
    );
}

/// The handler's own exclusive pair on another word ends the reservation,
/// as any store-exclusive of the core does.
#[test]
fn an_arm_state_reservation_ends_at_the_handlers_store_exclusive() {
    check(
        &[
            TO_ARM,
            0xe192_3f9f, // LDREX r3,[r2]
            0xe580_1f00, // STR r1,[r0,#0xf00]: the SGI
            0xe283_3001, // ADD r3,r3,#1
            0xe182_8f93, // STREX r8,r3,[r2]
            WFI,
        ],
        SGI_TO_SELF,
        Left {
            results: [1, 5],
            handled: 1,
            word: 0,
        },
    );
}

/// A narrower STREX than the LDREX stores when the low bytes still match,
/// yet reports failure unless the whole loaded value fits its width: the
/// status compares the bytes it read with the value the LDREX kept.
#[test]
fn a_narrower_thumb_strex_stores_and_reports_as_unicorn_does() {
    for (initial, status) in [(0x1234_5678u32, 1), (0x78, 0)] {
        let mut states = vec![];
        for run @ (engine, step) in runs() {
            let program = Program {
                cpsr: THUMB,
                r1: 0x99,
                // LDREX r3,[r2]; STREXB r8,r1,[r2]
                words: &[LOAD, pair(0xe8c2, 0x1f48), TO_ARM, WFI],
            };
            let mut board = board(engine, std::slice::from_ref(&program), &[]);
            board.write_physical(DATA, &initial.to_le_bytes()).unwrap();
            run_to(&mut board, 1000, step);
            assert_eq!(
                board.state()["waiting"],
                serde_json::json!([true]),
                "{run:?}"
            );
            let mut word = [0; 4];
            board.read_physical(DATA, &mut word).unwrap();
            assert_eq!(
                (register(&board, 0, arm::CORE[8]), u32::from_le_bytes(word)),
                (status, initial & !0xff | 0x99),
                "{run:?} from {initial:#x}"
            );
            states.push((run, everything(&board)));
        }
        for (run, state) in &states[1..] {
            assert_eq!(state, &states[0].1, "{run:?} against {:?}", states[0].0);
        }
    }
}

/// Thumb LDREXD and STREXD name their two registers freely.
#[test]
fn a_thumb_doubleword_pair_need_not_be_consecutive_registers() {
    check(
        &[
            pair(0xe8d2, 0x357f), // LDREXD r3,r5,[r2]
            INCREMENT,
            pair(0xe8c2, 0x3578), // STREXD r8,r3,r5,[r2]
            pair(0xe8c2, 0x3579), // STREXD r9,r3,r5,[r2]
            TO_ARM,
            WFI,
        ],
        0,
        Left {
            results: [0, 1],
            handled: 0,
            word: 1,
        },
    );
}
