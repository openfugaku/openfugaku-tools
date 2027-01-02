//! A fetch from an address no mapping backs stops a Cortex-A7 run with a fetch
//! fault before the instruction there, on Dynarmic as on Unicorn, whether the
//! run steps or runs translated blocks. A failed code read once reached the
//! translator as a word read from nowhere, so a block of whatever the output
//! held ran in its place.
#![cfg(all(
    feature = "jit",
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "linux", target_os = "macos")
))]

use fujimod_emulator_cpu::{Cpu, ExecutionPolicy, Model, Register, Run, arm};
use fujimod_emulator_cpu_dynarmic::Core;
use fujimod_emulator_cpu_unicorn::Library;

const CODE: u32 = 0x1000;
const SIZE: usize = 0x10000;
/// Past the end of the only mapping.
const TARGET: u32 = 0x2_0000;
const ARM: u32 = 0x1d3;

fn get(cpu: &dyn Cpu, register: Register) -> u32 {
    let mut bytes = [0; 4];
    assert_eq!(cpu.read_register(register, &mut bytes).unwrap(), 4);
    u32::from_le_bytes(bytes)
}

/// Branch from `CODE` to `TARGET` and run up to 16 instructions: the result,
/// the PC it stops at, and the retired instruction count.
fn branch_out(cpu: &dyn Cpu, window: bool) -> (String, u32, Option<u64>) {
    cpu.map_zeroed(0, SIZE, 7).unwrap();
    cpu.set_execution_policy(ExecutionPolicy::Exact).unwrap();
    cpu.set_loop_window(window).unwrap();
    // b TARGET
    let offset = (TARGET - (CODE + 8)) >> 2;
    cpu.write_memory(CODE.into(), &(0xea00_0000 | offset).to_le_bytes())
        .unwrap();
    cpu.invalidate_code(None).unwrap();
    cpu.write_register(arm::CPSR, &ARM.to_le_bytes()).unwrap();
    let result = match cpu.run(Run {
        begin: CODE.into(),
        until: None,
        watchdog_us: 0,
        instructions: Some(16),
    }) {
        Ok(exit) => format!("{exit:?}"),
        Err(error) => error.kind().to_string(),
    };
    (result, get(cpu, Register::Pc), cpu.instruction_progress())
}

fn unicorn() -> Box<dyn Cpu> {
    Box::new(
        Library::linked()
            .unwrap()
            .open(Model::CortexA7, 1 << 20)
            .unwrap(),
    )
}

#[test]
fn stepped_fetch_outside_every_mapping_faults() {
    let (u_res, u_pc, _) = branch_out(&*unicorn(), false);
    assert_eq!((u_res.as_str(), u_pc), ("fetch-unmapped", TARGET));
    let (d_res, d_pc, d_retired) = branch_out(&Core::new(Model::CortexA7).unwrap(), false);
    assert_eq!((d_res, d_pc), (u_res, u_pc));
    assert_eq!(d_retired, Some(1));
}

#[test]
fn translated_fetch_outside_every_mapping_faults() {
    let (u_res, u_pc, _) = branch_out(&*unicorn(), true);
    assert_eq!((u_res.as_str(), u_pc), ("fetch-unmapped", TARGET));
    let (d_res, d_pc, d_retired) = branch_out(&Core::new(Model::CortexA7).unwrap(), true);
    assert_eq!((d_res, d_pc), (u_res, u_pc));
    assert_eq!(d_retired, Some(1));
}
