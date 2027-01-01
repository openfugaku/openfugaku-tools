//! System instructions that stay in a native batch, compared with stepping.
use super::*;

const SVC_ALL_MASKED: u32 = 0x1d3;

/// CPSR and the whole saved state after `code`, run from 0x1000 with `r0`.
fn run(code: &[u32], r0: u32, batched: bool) -> (u32, Vec<u8>) {
    let cpu = Core::new(Model::CortexA7).unwrap();
    cpu.map_zeroed(0, 0x4000, 7).unwrap();
    cpu.set_armv7a_owner_exclusives(true).unwrap();
    for (index, word) in code.iter().enumerate() {
        cpu.write_memory(0x1000 + index as u64 * 4, &word.to_le_bytes())
            .unwrap();
    }
    cpu.set_cpsr(SVC_ALL_MASKED).unwrap();
    cpu.write_register(arm::CORE[0], &r0.to_le_bytes()).unwrap();
    cpu.set_loop_window(batched).unwrap();
    let exit = cpu
        .run(Run {
            begin: 0x1000,
            until: None,
            watchdog_us: 0,
            instructions: Some(code.len()),
        })
        .unwrap();
    assert!(matches!(exit, Exit::Stopped), "{exit:?}");
    assert_eq!(cpu.instruction_progress().unwrap(), code.len() as u64);
    let saved = snapshot::Saved::capture(&cpu).unwrap().export().unwrap();
    (cpu.cpsr(), saved)
}

#[test]
fn a_batched_msr_of_the_control_field_keeps_the_abort_mask() {
    // msr cpsr_c, r0; mov r1, #7
    let code = [0xe121_f000, 0xe3a0_1007];
    // The mode stays; I and F follow r0, and A is not in the control field.
    for (r0, cpsr) in [(0x13, 0x113), (0x93, 0x193), (0x53, 0x153), (0x113, 0x113)] {
        assert_eq!(run(&code, r0, true).0, cpsr, "r0 {r0:#x}");
        assert_eq!(run(&code, r0, false).0, cpsr, "r0 {r0:#x}, stepped");
    }
}

#[test]
fn batched_cache_maintenance_by_address_saves_its_operand() {
    for (name, word) in [
        ("DCIMVAC", 0xee07_0f36),
        ("DCCMVAC", 0xee07_0f3a),
        ("DCCMVAU", 0xee07_0f3b),
        ("DCCIMVAC", 0xee07_0f3e),
    ] {
        // The operation, then a nop.
        let code = [word, 0xe320_f000];
        assert!(
            run(&code, 0x2040, true) == run(&code, 0x2040, false),
            "{name}"
        );
    }
}
