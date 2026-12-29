#![cfg(not(target_arch = "wasm32"))]
//! CLIC interrupt delivery as ESP-IDF uses it: an interrupt matrix route, a
//! selectively vectored CLIC line, the mintthresh mask, and mret restoring
//! the interrupt level from mcause.mpil (components/riscv/vectors.S).

use fujimod_emulator_esp32c5::{SRAM, machine::Machine};

const MTVEC: u32 = SRAM + 0x100;
const MTVT: u32 = SRAM + 0x200;
const HANDLER: u32 = MTVT + 4 * 18;

fn image() -> Vec<u8> {
    // Hand-encoded RV32IMAC; each word is annotated with its address.
    let main: &[u32] = &[
        0x408002b7, // 0x40800000: lui t0, 0x40800
        0x10328293, // 0x40800004: addi t0, t0, 259
        0x30529073, // 0x40800008: csrw mtvec, t0
        0x408002b7, // 0x4080000c: lui t0, 0x40800
        0x20028293, // 0x40800010: addi t0, t0, 512
        0x30729073, // 0x40800014: csrw mtvt, t0
        0x60010337, // 0x40800018: lui t1, 0x60010
        0x01100393, // 0x4080001c: addi t2, zero, 17
        0x04732e23, // 0x40800020: sw t2, 0x5c(t1)  # FROM_CPU_INTR0 -> CLIC line 17
        0x20801337, // 0x40800024: lui t1, 0x20801
        0x600103b7, // 0x40800028: lui t2, 0x60010
        0x10038393, // 0x4080002c: addi t2, t2, 256
        0x04732223, // 0x40800030: sw t2, 0x44(t1)  # line 17: level 3, shv, ie
        0x07f00393, // 0x40800034: addi t2, zero, 127
        0x34739073, // 0x40800038: csrw mintthresh, t2
        0x30046073, // 0x4080003c: csrsi mstatus, MIE
        0x00000513, // 0x40800040: addi a0, zero, 0
        0x600c5337, // 0x40800044: lui t1, 0x600c5
        0x00100393, // 0x40800048: addi t2, zero, 1
        0x08732823, // 0x4080004c: sw t2, 0x90(t1)  # raise FROM_CPU_INTR0
        0x04000e13, // 0x40800050: addi t3, zero, 64
        0xfffe0e13, // 0x40800054: addi t3, t3, -1
        0xfe0e1ee3, // 0x40800058: bnez t3, masked
        0x00050713, // 0x4080005c: mv a4, a0  # taken while masked
        0x34701073, // 0x40800060: csrw mintthresh, zero
        0x00050063, // 0x40800064: beqz a0, wait
        0xfb1025f3, // 0x40800068: csrr a1, mintstatus
        0xb00027f3, // 0x4080006c: csrr a5, mcycle
        0x0000006f, // 0x40800070: j done
    ];
    let trap: &[u32] = &[0x0000006f]; // MTVEC: j MTVEC
    let handler: &[u32] = &[
        0xfb102673, // 0x40800248: handler: csrr a2, mintstatus
        0x342026f3, // 0x4080024c: csrr a3, mcause
        0x08032823, // 0x40800250: sw zero, 0x90(t1)  # lower FROM_CPU_INTR0
        0x00150513, // 0x40800254: addi a0, a0, 1
        0x30200073, // 0x40800258: mret
    ];
    let mut words = vec![0x0000_0013; 0x200 / 4]; // nop
    words[..main.len()].copy_from_slice(main);
    words[0x100 / 4] = trap[0];
    // mtvt: lines 0..16 fall into the trap loop, line 17 is the handler.
    words.extend(std::iter::repeat_n(MTVEC, 17));
    words.push(HANDLER);
    words.extend_from_slice(handler);
    words.into_iter().flat_map(u32::to_le_bytes).collect()
}

struct Outcome {
    pc: u32,
    taken: u32,
    taken_while_masked: u32,
    after: u32,
    in_handler: u32,
    cause: u32,
    cycles: u32,
}

fn run() -> Outcome {
    let mut machine = Machine::bare(&image()).unwrap();
    machine.run_instructions(2_000).unwrap();
    let cpu = machine.cpu();
    let pc = cpu.pc();
    let mut x = |name| cpu.x(name).unwrap();
    Outcome {
        pc,
        taken: x(10),
        after: x(11),
        in_handler: x(12),
        cause: x(13),
        taken_while_masked: x(14),
        cycles: x(15),
    }
}

#[test]
fn software_interrupt_reaches_its_vectored_handler_once() {
    let outcome = run();
    assert_eq!(
        outcome.pc,
        SRAM + 0x70,
        "guest should idle in its done loop"
    );
    assert_eq!(outcome.taken, 1);
    assert_eq!(
        outcome.taken_while_masked, 0,
        "mintthresh 0x7f masks level 3"
    );
    // Level 3 is ctl 0x60 padded with ones: 0x7f in mintstatus.mil.
    assert_eq!(outcome.in_handler, 0x7f00_0000);
    // Interrupt flag, mpil 0, CLIC line 17.
    assert_eq!(outcome.cause, 0x8000_0011);
    assert_eq!(outcome.after, 0, "mret restores mil from mcause.mpil");
}

#[test]
fn cycle_counter_is_deterministic() {
    let first = run();
    let second = run();
    assert!(first.cycles > 0);
    assert_eq!(first.cycles, second.cycles);
}
