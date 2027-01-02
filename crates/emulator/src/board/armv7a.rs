//! ARMv7-A cluster identity and architectural instruction boundaries.
//! These inputs are processor wiring, independent of any guest program.
use super::{Board, scalar, set};
use fujimod_emulator_cpu::armv7a::exclusive_instruction;
use fujimod_emulator_cpu::{Access, Cpu, Hint, Model, Register, arm, exclusive};

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub mpidr: u32,
    pub configuration_base: u32,
    pub cycles_per_tick: u64,
    /// Declared L1 data, L1 instruction and L2 capacities in bytes; CCSIDR
    /// reads report them. Absent, the processor model's own values apply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_sizes: Option<(u32, u32, u32)>,
}
impl Config {
    /// CCSIDR for CSSELR 0 (L1 data), 1 (L1 instruction) and 2 (L2):
    /// 64-byte lines; 4-way L1 data, 2-way L1 instruction, 8-way L2.
    fn cache_ids(&self) -> Option<[u32; 3]> {
        self.cache_sizes.map(|(data, instruction, l2)| {
            [
                0x7000001a | ((data / 256 - 1) << 13),
                0x20000009 | ((instruction / 64 - 1) << 13),
                0x7000003a | ((l2 / 512 - 1) << 13),
            ]
        })
    }
}
/// Step past the four-byte instruction at `pc` that the board answered or
/// skipped. A host write of the PC is an interworking branch, so bit 0 names
/// the state the core is in: a Thumb coprocessor instruction stays in Thumb.
pub(super) fn retire(cpu: &dyn Cpu, pc: u64, cpsr: u32) -> Result<(), String> {
    set(
        cpu,
        Register::Pc,
        pc.wrapping_add(4) | u64::from(cpsr >> 5 & 1),
    )
}
pub enum Entry {
    Execute,
    Completed,
    DataAbort,
    Hint(Hint),
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub config: Config,
    pmcr: u32,
    enabled: bool,
    counter: u32,
    anchor: u64,
    /// This core's reservation in the board's cluster-wide exclusive monitor.
    #[serde(skip)]
    owner: Option<exclusive::Owner>,
}
impl Profile {
    pub fn new(config: Config, owner: exclusive::Owner) -> Self {
        Self {
            config,
            pmcr: 0,
            enabled: false,
            counter: 0,
            anchor: 0,
            owner: Some(owner),
        }
    }
    /// Take a keyframe's counter state. The monitor reservation owner is
    /// processor wiring, not saved state: a portable keyframe carries none,
    /// so this core keeps its own.
    pub(super) fn restore_from(&mut self, saved: &Self) {
        let owner = self.owner;
        self.clone_from(saved);
        self.owner = owner;
    }
    fn cycles(&self, now: u64) -> u32 {
        if self.pmcr & 1 == 0 || !self.enabled {
            return self.counter;
        }
        let cycles = u128::from(now - self.anchor) * u128::from(self.config.cycles_per_tick);
        self.counter
            .wrapping_add((cycles / if self.pmcr & 8 != 0 { 64 } else { 1 }) as u32)
    }
    pub fn before(
        &mut self,
        cpu: &dyn Cpu,
        pc: u64,
        now: u64,
        monitors: &exclusive::Shared,
    ) -> Result<Entry, String> {
        let cpsr = scalar(cpu, arm::CPSR)? as u32;
        if cpsr & 0x20 != 0 {
            return Ok(Entry::Execute);
        }
        let mut bytes = [0; 4];
        cpu.read_virtual(pc, Access::Fetch, &mut bytes)?;
        self.before_word(cpu, pc, now, u32::from_le_bytes(bytes), cpsr, monitors)
    }
    pub(super) fn before_counted(
        &mut self,
        cpu: &dyn Cpu,
        pc: u64,
        now: u64,
        word: u32,
        monitors: &exclusive::Shared,
    ) -> Result<Entry, String> {
        self.before_word(cpu, pc, now, word, scalar(cpu, arm::CPSR)? as u32, monitors)
    }
    fn before_word(
        &mut self,
        cpu: &dyn Cpu,
        pc: u64,
        now: u64,
        word: u32,
        cpsr: u32,
        monitors: &exclusive::Shared,
    ) -> Result<Entry, String> {
        let body = word & 0x0fff_ffff;
        if word >> 28 != 15 && !arm::condition_passes(word >> 28, cpsr) {
            return Ok(Entry::Execute);
        }
        if cpsr & 0x20 == 0 && exclusive_instruction(word) {
            let owner = self
                .owner
                .ok_or("ARMv7-A exclusive without a monitor owner")?;
            match fujimod_emulator_cpu::armv7a::execute_exclusive(cpu, word, cpsr, owner, monitors)?
            {
                fujimod_emulator_cpu::armv7a::ExclusiveExecution::Completed => {
                    retire(cpu, pc, cpsr)?;
                }
                fujimod_emulator_cpu::armv7a::ExclusiveExecution::DataAbort(fault) => {
                    fujimod_emulator_cpu::armv7a::abort::enter_reported(
                        cpu,
                        fault.address,
                        fault.status,
                        fault.access,
                    )?;
                    cpu.stop()?;
                    return Ok(Entry::DataAbort);
                }
            }
            cpu.stop()?;
            return Ok(Entry::Completed);
        }
        if body & 0x0f00_0f10 == 0x0e00_0f10 && (body >> 16) & 15 == 9 {
            let crm = body & 15;
            let op1 = (body >> 21) & 7;
            let op2 = (body >> 5) & 7;
            if op1 == 0 && matches!(crm, 12 | 13) {
                let rd = ((word >> 12) & 15) as usize;
                if rd == 15 {
                    return Err("PMU access to APSR is unsupported".into());
                }
                let read = body & (1 << 20) != 0;
                let counter = self.cycles(now);
                if read {
                    let value = match (crm, op2) {
                        (12, 0) => 0x4103_3000 | self.pmcr,
                        (12, 1 | 2) => u32::from(self.enabled) << 31,
                        (13, 0) => counter,
                        _ => return Err("ARMv7-A PMU register is unsupported".into()),
                    };
                    set(cpu, arm::CORE[rd], value.into())?;
                } else {
                    let value = scalar(cpu, arm::CORE[rd])? as u32;
                    self.counter = counter;
                    self.anchor = now;
                    match (crm, op2) {
                        (12, 0) if value & !15 == 0 => {
                            self.pmcr = value & 9;
                            if value & 4 != 0 {
                                self.counter = 0;
                            }
                        }
                        (12, 1) if value & !0x80000000 == 0 => self.enabled |= value != 0,
                        (12, 2) if value & !0x80000000 == 0 => self.enabled &= value == 0,
                        (13, 0) => self.counter = value,
                        _ => return Err("ARMv7-A PMU operation is unsupported".into()),
                    }
                }
                retire(cpu, pc, cpsr)?;
                cpu.stop()?;
                return Ok(Entry::Completed);
            }
        }
        // MRC p15: opc1 at 23:21, CRn at 19:16, CRm at 3:0, opc2 at 7:5.
        let identity = if body & 0x0f10_0f10 == 0x0e10_0f10 {
            self.identity(
                cpu,
                cp(
                    (body >> 21) & 7,
                    (body >> 16) & 15,
                    body & 15,
                    (body >> 5) & 7,
                ),
            )?
        } else {
            None
        };
        let entry = if let Some(value) = identity {
            let rd = ((word >> 12) & 15) as usize;
            if rd == 15 {
                return Err("ARMv7-A identity read to APSR is unsupported".into());
            }
            set(cpu, arm::CORE[rd], u64::from(value))?;
            Entry::Completed
        } else {
            match body {
                0x0320_f002 => Entry::Hint(Hint::WaitForEvent),
                0x0320_f003 => Entry::Hint(Hint::WaitForInterrupt),
                0x0320_f004 => Entry::Hint(Hint::SendEvent),
                _ => return Ok(Entry::Execute),
            }
        };
        retire(cpu, pc, cpsr)?;
        cpu.stop()?;
        Ok(entry)
    }
    /// The processor wiring's answer to an identity register read (MPIDR,
    /// CBAR and, when declared, CCSIDR), for guest reads and host inspection.
    fn identity(&self, cpu: &dyn Cpu, register: arm::Coprocessor) -> Result<Option<u32>, String> {
        if register.cp != 15 || register.wide {
            return Ok(None);
        }
        Ok(
            match (register.opc1, register.crn, register.crm, register.opc2) {
                (0, 0, 0, 5) => Some(self.config.mpidr),
                (4, 15, 0, 0) => Some(self.config.configuration_base),
                (1, 0, 0, 0) => match self.config.cache_ids() {
                    Some(ids) => {
                        let selector = cpu.coprocessor(cp(2, 0, 0, 0), None)? as usize;
                        Some(
                            *ids.get(selector)
                                .ok_or("Reserved Cortex-A7 cache selector")?,
                        )
                    }
                    // The backend's own value, read for the guest so the selector
                    // it uses is the core's current CSSELR.
                    None => Some(cpu.coprocessor(register, None)? as u32),
                },
                _ => None,
            },
        )
    }
    pub(super) fn enter_irq(&self, cpu: &dyn Cpu) -> Result<bool, String> {
        if !fujimod_emulator_cpu::armv7a::enter_irq(cpu)? {
            return Ok(false);
        }
        cpu.stop()?;
        Ok(true)
    }
}
fn cp(opc1: u32, crn: u32, crm: u32, opc2: u32) -> arm::Coprocessor {
    arm::Coprocessor {
        cp: 15,
        opc1,
        crn,
        crm,
        opc2,
        secure: 0,
        wide: false,
    }
}
impl Board {
    /// Read or write a coprocessor register from the host; identity reads
    /// return what the processor wiring answers the guest.
    pub fn coprocessor(
        &self,
        core: usize,
        register: arm::Coprocessor,
        value: Option<u64>,
    ) -> Result<u64, String> {
        let cpu = self.cpu(core)?;
        if value.is_none()
            && let Some(profile) = self
                .state
                .borrow()
                .armv7a
                .get(core)
                .and_then(Option::as_ref)
            && let Some(answer) = profile.identity(cpu, register)?
        {
            return Ok(answer.into());
        }
        cpu.coprocessor(register, value)
    }
    /// ARMv7-A exception entries on `core` from the board and its backend.
    pub fn armv7a_exception_entries(
        &self,
        core: usize,
    ) -> Result<fujimod_emulator_cpu::armv7a::Entries, String> {
        let board = *self
            .state
            .borrow()
            .armv7a_entries
            .get(core)
            .ok_or("unknown core")?;
        Ok(board.plus(self.cpu(core)?.exception_entries().unwrap_or_default()))
    }
    /// The last ARMv7-A abort `core`'s backend entered, if it records them.
    pub fn armv7a_last_abort(
        &self,
        core: usize,
    ) -> Result<Option<fujimod_emulator_cpu::armv7a::AbortRecord>, String> {
        Ok(self.cpu(core)?.last_abort())
    }
    pub fn configure_armv7a(&mut self, core: usize, config: Config) -> Result<(), String> {
        if self.cpu(core)?.model() != Model::CortexA7
            || config.configuration_base & 0x7fff != 0
            || config.cycles_per_tick == 0
            || config.cache_sizes.is_some_and(|(data, instruction, l2)| {
                ![8192, 16384, 32768, 65536].contains(&data)
                    || ![8192, 16384, 32768, 65536].contains(&instruction)
                    || ![131072, 262144, 524288, 1048576].contains(&l2)
            })
        {
            return Err("ARMv7-A configuration requires an A7 and aligned peripheral base".into());
        }
        let mut state = self.state.borrow_mut();
        if state.instructions[core] != state.epoch_instructions[core]
            || state.armv7a[core].is_some()
        {
            return Err("ARMv7-A reset wiring must be configured once before execution".into());
        }
        self.cpu(core)?.set_armv7a_affinity(config.mpidr)?;
        self.cpu(core)?
            .set_armv7a_native_cbar(config.configuration_base, config.cycles_per_tick)?;
        self.cpu(core)?.set_armv7a_owner_exclusives(true)?;
        // Cortex-A7 exclusive reservation granule: 16 words.
        let owner = state
            .exclusive
            .lock()
            .map_err(|_| "exclusive monitors poisoned")?
            .register(64)?;
        self.cpu(core)?
            .set_armv7a_exclusive_context(state.exclusive.clone(), owner);
        self.cpu(core)?
            .set_armv7a_configuration_base(config.configuration_base);
        let events = std::sync::Arc::new(fujimod_emulator_cpu::armv7a::SendEvents::default());
        if self.cpu(core)?.set_armv7a_send_events(events.clone()) {
            state.send_events[core] = Some(events);
        }
        state.armv7a[core] = Some(Profile::new(config, owner));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{
        bus::{Bus, Mode},
        factory,
    };
    use fujimod_catalog_configuration::RunEngine;
    use fujimod_emulator_cpu::ExecutionPolicy;
    use serde_json::json;

    #[cfg(all(
        feature = "dynarmic",
        any(target_arch = "aarch64", target_arch = "x86_64"),
        any(target_os = "linux", target_os = "macos", target_os = "windows")
    ))]
    #[test]
    fn clearing_the_translated_code_store_preserves_a7_execution() {
        use fujimod_emulator_cpu::code::TranslatedCodeMegabytes;

        // A long sequence of loads and adds, then BX r3 back to its start.
        // No writes, invalidations or changes of translation context. Each
        // core accumulates a different value from its own word in shared RAM.
        const LAP: u64 = 262144;
        // Code that seldom comes up runs without a translation.
        const LAPS: u64 = 16;
        const PREFIX: u64 = 16384;
        let mut code = [0xe5912000u32.to_le_bytes(), 0xe0800002u32.to_le_bytes()]
            .concat()
            .repeat((LAP / 2 - 1) as usize);
        code.extend(0xe2800001u32.to_le_bytes()); // ADD r0, r0, #1
        code.extend(0xe12fff13u32.to_le_bytes()); // BX r3
        let run = |size: Option<TranslatedCodeMegabytes>| {
            let graph: factory::Graph = serde_json::from_value(json!({
                "processors": (0..4).map(|core| json!({
                    "model":"cortex-a7", "cpu_backend":"dynarmic", "released":true,
                    "mprofile":null, "rprofile":null,
                    "registers":[["Pc",4096],["Pstate",0xd3],[{"Arm32":{"R":1}},core*4],[{"Arm32":{"R":3}},4096]]
                })).collect::<Vec<_>>(),
                "ram":[{"base":0,"size":0x200000}],
                "mappings":(0..4).map(|core|json!({"core":core,"address":0,"physical":0,"size":0x200000,"permissions":7})).collect::<Vec<_>>(),
                "dma_mappings":[{"address":0,"physical":0,"size":0x200000,"permissions":3}],
                "peripherals":[],"decoders":[],"instructions_per_tick":[1,1]
            })).unwrap();
            let mut options = factory::Options::new(RunEngine::Unicorn);
            if let Some(size) = size {
                options = options.with_translated_code_megabytes(size);
            }
            let mut board = graph.build(options, Bus::new(Mode::Strict), None).unwrap();
            board.set_execution_policy(ExecutionPolicy::Exact).unwrap();
            for core in 0..4 {
                board
                    .configure_armv7a(
                        core,
                        Config {
                            mpidr: 0x80000000 | core as u32,
                            configuration_base: 0xffff0000,
                            cycles_per_tick: 1,
                            cache_sizes: None,
                        },
                    )
                    .unwrap();
                board
                    .write_physical(core as u64 * 4, &(core as u32 + 1).to_le_bytes())
                    .unwrap();
                let counters = board.cpu(core).unwrap().exit_counters().unwrap();
                assert_eq!(
                    counters["translated_code_bytes"],
                    size.map_or(128 << 20, TranslatedCodeMegabytes::bytes) as u64
                );
            }
            board.write_physical(4096, &code).unwrap();
            board.run_for_instructions(LAPS * LAP * 4, 4096).unwrap();
            assert_eq!(board.instruction_counts(), [LAPS * LAP; 4]);
            let before = board.exit_counters();
            board.run_for_instructions(PREFIX * 4, 4096).unwrap();
            let mut registers = Vec::new();
            for (core, counters) in before.into_iter().enumerate() {
                // The prefix was already translated. Only a capacity clear
                // can force its translation again on this visit.
                let after = board.cpu(core).unwrap().exit_counters().unwrap();
                let repeated =
                    after["block_translations"] - counters.unwrap()["block_translations"];
                assert_eq!(
                    repeated > 0,
                    size.is_some(),
                    "core {core}: {repeated} new translations"
                );
                for reg in arm::CORE.into_iter().chain([Register::Pstate]) {
                    registers.push(board.read_register(core, reg).unwrap());
                }
                assert_eq!(
                    board.read_register(core, arm::CORE[0]).unwrap(),
                    ((LAPS * LAP + PREFIX) / 2 - LAPS) * (core as u64 + 1) + LAPS
                );
            }
            (registers, board.instruction_counts(), board.now())
        };
        assert_eq!(
            run(Some(TranslatedCodeMegabytes::new(8).unwrap())),
            run(None)
        );
    }

    #[test]
    fn relocated_a7_code_observes_each_core_identity_cache_ids_and_guest_time_then_waits() {
        let processors: Vec<_> = (0..2)
            .map(|core| {
                json!({
                    "model":"cortex-a7", "released":true, "mprofile":null, "rprofile":null,
                    "registers":[["Pc",0x1000],["Pstate",0xd3],[{"Arm32":{"R":1}},0x2000+core*16]]
                })
            })
            .collect();
        let graph: factory::Graph = serde_json::from_value(json!({
            "processors":processors,"ram":[{"base":0,"size":0x4000}],
            "mappings":(0..2).map(|core|json!({"core":core,"address":0,"physical":0,"size":0x4000,"permissions":7})).collect::<Vec<_>>(),
            "dma_mappings":[{"address":0,"physical":0,"size":0x4000,"permissions":3}],
            "peripherals":[],"decoders":[],"instructions_per_tick":[1,1]
        })).unwrap();
        let mut board = graph
            .build(
                factory::Options::new(RunEngine::Unicorn)
                    .with_translation_cache_size_bytes(1 << 20),
                Bus::new(Mode::Strict),
                None,
            )
            .unwrap();
        for core in 0..2 {
            board
                .configure_armv7a(
                    core,
                    Config {
                        mpidr: 0x80000000 | core as u32,
                        configuration_base: 0xffff0000,
                        cycles_per_tick: 1,
                        // Core 1 keeps the processor model's own cache IDs.
                        cache_sizes: (core == 0).then_some((32768, 32768, 1048576)),
                    },
                )
                .unwrap();
        }
        // MPIDR, CBAR, PMU cycle counter, then CSSELR = L2 and its CCSIDR.
        let words: [u32; 15] = [
            0xee100fb0, 0xe5810000, 0xee9f0f10, 0xe5810004, 0xe3a00007, 0xee090f1c, 0xe3a00102,
            0xee090f3c, 0xee192f1d, 0xe5812008, 0xe3a00002, 0xee400f10, 0xee303f10, 0xe581300c,
            0xe320f003,
        ];
        board
            .write_physical(
                0x1000,
                &words
                    .into_iter()
                    .flat_map(u32::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        board.run_for_instructions(100, 10).unwrap();
        let mut bytes = [0; 32];
        board.read_physical(0x2000, &mut bytes).unwrap();
        for core in 0usize..2 {
            let w = |offset: usize| {
                u32::from_le_bytes(
                    bytes[core * 16 + offset..core * 16 + offset + 4]
                        .try_into()
                        .unwrap(),
                )
            };
            assert_eq!(w(0), 0x80000000 | core as u32);
            assert_eq!(w(4), 0xffff0000);
            assert!(w(8) > 0);
        }
        let l2 = |core: usize| {
            u32::from_le_bytes(bytes[core * 16 + 12..core * 16 + 16].try_into().unwrap())
        };
        assert_eq!(l2(0), 0x70ffe03a);
        assert!(l2(1) != 0 && l2(1) != l2(0));
        assert_eq!(board.instruction_counts(), [15, 15]);
        assert!(
            board
                .configure_armv7a(
                    0,
                    Config {
                        mpidr: 0,
                        configuration_base: 0,
                        cycles_per_tick: 1,
                        cache_sizes: None,
                    }
                )
                .is_err()
        );
    }
    /// A portable keyframe drops each core's monitor owner; a board that
    /// imports it keeps executing exclusives with its own.
    #[test]
    fn exclusives_run_after_a_portable_keyframe_round_trip() {
        let build = || {
            let graph: factory::Graph = serde_json::from_value(json!({
                "processors":[{"model":"cortex-a7", "released":true, "mprofile":null, "rprofile":null,
                    "registers":[["Pc",0x1000],["Pstate",0xd3],[{"Arm32":{"R":2}},0x2000]]}],
                "ram":[{"base":0,"size":0x4000}],
                "mappings":[{"core":0,"address":0,"physical":0,"size":0x4000,"permissions":7}],
                "dma_mappings":[{"address":0,"physical":0,"size":0x4000,"permissions":3}],
                "peripherals":[],"decoders":[],"instructions_per_tick":[1,1]
            }))
            .unwrap();
            let mut board = graph
                .build(
                    factory::Options::new(RunEngine::Unicorn)
                        .with_translation_cache_size_bytes(1 << 20),
                    Bus::new(Mode::Strict),
                    None,
                )
                .unwrap();
            let config = Config {
                mpidr: 0x80000000,
                configuration_base: 0xffff0000,
                cycles_per_tick: 1,
                cache_sizes: None,
            };
            board.configure_armv7a(0, config).unwrap();
            // loop: LDREX r0,[r2]; ADD r0,r0,#1; STREX r4,r0,[r2]; B loop
            let words: [u32; 4] = [0xe1920f9f, 0xe2800001, 0xe1824f90, 0xeafffffa];
            board
                .write_physical(
                    0x1000,
                    &words
                        .into_iter()
                        .flat_map(u32::to_le_bytes)
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            board
        };
        let count = |board: &Board| {
            let mut bytes = [0; 4];
            board.read_physical(0x2000, &mut bytes).unwrap();
            u32::from_le_bytes(bytes)
        };
        let mut reference = build();
        reference.run_for_instructions(80, 1).unwrap();
        let mut board = build();
        board.run_for_instructions(41, 1).unwrap();
        let portable = board
            .checkpoint(None)
            .unwrap()
            .export()
            .unwrap()
            .to_bytes()
            .unwrap();
        let mut fresh = build();
        let imported = fresh
            .import_keyframe(
                &fujimod_emulator_devices::checkpoint::Checkpoint::from_bytes(&portable).unwrap(),
            )
            .unwrap();
        fresh.restore_keyframe(&imported).unwrap();
        fresh.run_for_instructions(39, 1).unwrap();
        assert!(count(&reference) >= 10);
        assert_eq!(count(&fresh), count(&reference));
        assert_eq!(fresh.instruction_counts(), reference.instruction_counts());
    }
    #[test]
    fn an_sev_latches_idle_cores_and_wakes_a_core_already_in_wfe() {
        check_send_event("unicorn");
    }
    #[cfg(all(
        feature = "dynarmic",
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "macos")
    ))]
    #[test]
    fn a_dynarmic_sev_latches_idle_cores_and_wakes_a_core_already_in_wfe() {
        check_send_event("dynarmic");
    }
    #[test]
    fn a_core_waiting_for_a_lock_runs_before_its_holder_takes_it_again() {
        check_lock_handover("unicorn");
    }
    #[cfg(all(
        feature = "dynarmic",
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "macos")
    ))]
    #[test]
    fn a_dynarmic_core_waiting_for_a_lock_runs_before_its_holder_takes_it_again() {
        check_lock_handover("dynarmic");
    }
    #[test]
    fn a_cbar_read_returns_the_wired_base_and_a_failed_condition_skips_it() {
        check_cbar_read("unicorn");
    }
    #[cfg(all(
        feature = "dynarmic",
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "macos")
    ))]
    #[test]
    fn a_dynarmic_cbar_read_returns_the_wired_base_and_a_failed_condition_skips_it() {
        check_cbar_read("dynarmic");
    }
    fn check_cbar_read(backend: &str) {
        let graph: factory::Graph = serde_json::from_value(json!({
            "processors":[{
                "model":"cortex-a7", "cpu_backend":backend, "released":true,
                "mprofile":null, "rprofile":null,
                "registers":[["Pc",0x1000],["Pstate",0xd3],[{"Arm32":{"R":1}},0x5a],[{"Arm32":{"R":2}},0x3000]]
            }],
            "ram":[{"base":0,"size":0x4000}],
            "mappings":[{"core":0,"address":0,"physical":0,"size":0x4000,"permissions":7}],
            "dma_mappings":[{"address":0,"physical":0,"size":0x4000,"permissions":3}],
            "peripherals":[],"decoders":[],"instructions_per_tick":[1,1]
        }))
        .unwrap();
        let mut board = graph
            .build(
                factory::Options::new(RunEngine::Unicorn)
                    .with_translation_cache_size_bytes(1 << 20),
                Bus::new(Mode::Strict),
                None,
            )
            .unwrap();
        board.set_execution_policy(ExecutionPolicy::Exact).unwrap();
        board
            .configure_armv7a(
                0,
                Config {
                    mpidr: 0x80000000,
                    configuration_base: 0x3e008000,
                    cycles_per_tick: 1,
                    cache_sizes: None,
                },
            )
            .unwrap();
        // MOVS r0,#0; MRCNE CBAR into r1; MRC CBAR into r4; STR r4,[r2];
        // STR r1,[r2,#4]; B .
        let words: [u32; 6] = [
            0xe3b00000, 0x1e9f1f10, 0xee9f4f10, 0xe5824000, 0xe5821004, 0xeafffffe,
        ];
        board
            .write_physical(
                0x1000,
                &words
                    .into_iter()
                    .flat_map(u32::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        board.run_core(0, 5, 10).unwrap();
        let mut bytes = [0; 8];
        board.read_physical(0x3000, &mut bytes).unwrap();
        let word =
            |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        assert_eq!(word(0), 0x3e008000, "{backend}");
        assert_eq!(word(4), 0x5a, "{backend}: the failed condition left r1");
        assert_eq!(board.instruction_counts(), [5], "{backend}");
    }
    /// The CPSR of a Cortex-A7 whose board description sets only its PC: the
    /// engine's reset value, which a boot-ROM start runs from.
    fn reset_cpsr(backend: &str) -> u64 {
        let graph: factory::Graph = serde_json::from_value(json!({
            "processors":[{
                "model":"cortex-a7", "cpu_backend":backend, "released":true,
                "mprofile":null, "rprofile":null, "registers":[["Pc",0x1000]]
            }],
            "ram":[{"base":0,"size":0x4000}],
            "mappings":[{"core":0,"address":0,"physical":0,"size":0x4000,"permissions":7}],
            "dma_mappings":[{"address":0,"physical":0,"size":0x4000,"permissions":3}],
            "peripherals":[],"decoders":[],"instructions_per_tick":[1,1]
        }))
        .unwrap();
        let board = graph
            .build(
                factory::Options::new(RunEngine::Unicorn)
                    .with_translation_cache_size_bytes(1 << 20),
                Bus::new(Mode::Strict),
                None,
            )
            .unwrap();
        scalar(board.cpu(0).unwrap(), Register::Pstate).unwrap()
    }
    /// Supervisor mode with IRQ, FIQ and asynchronous aborts masked, and Z
    /// set. The flags are UNKNOWN at reset; the engines must still agree.
    #[test]
    fn a_cortex_a7_resets_to_one_cpsr() {
        assert_eq!(reset_cpsr("unicorn"), 0x4000_01d3);
    }
    #[cfg(all(
        feature = "dynarmic",
        any(target_arch = "aarch64", target_arch = "x86_64"),
        any(target_os = "linux", target_os = "macos")
    ))]
    #[test]
    fn a_dynarmic_cortex_a7_resets_to_the_same_cpsr() {
        assert_eq!(reset_cpsr("dynarmic"), reset_cpsr("unicorn"));
    }
    #[test]
    fn an_unallocated_unconditional_word_stops_the_board_on_it() {
        check_unconditional("unicorn");
    }
    #[cfg(all(
        feature = "dynarmic",
        any(target_arch = "aarch64", target_arch = "x86_64"),
        any(target_os = "linux", target_os = "macos")
    ))]
    #[test]
    fn an_unallocated_unconditional_word_stops_a_dynarmic_board_on_it() {
        check_unconditional("dynarmic");
    }
    fn check_unconditional(backend: &str) {
        // PLD [r2]; CPSID i; MOVS r0,#1; MOVEQ r1,#0 (failed); then a word
        // the unconditional instruction space does not allocate.
        let words: [u32; 6] = [
            0xf5d2f000, 0xf10c0080, 0xe3b00001, 0x03a01000, 0xf0000000, 0xeafffffe,
        ];
        // In one run, and one instruction at a time.
        for runs in [vec![5], vec![1; 5]] {
            let graph: factory::Graph = serde_json::from_value(json!({
                "processors":[{
                    "model":"cortex-a7", "cpu_backend":backend, "released":true,
                    "mprofile":null, "rprofile":null,
                    "registers":[["Pc",0x1000],["Pstate",0x53],[{"Arm32":{"R":1}},0x5a],[{"Arm32":{"R":2}},0x3000]]
                }],
                "ram":[{"base":0,"size":0x4000}],
                "mappings":[{"core":0,"address":0,"physical":0,"size":0x4000,"permissions":7}],
                "dma_mappings":[{"address":0,"physical":0,"size":0x4000,"permissions":3}],
                "peripherals":[],"decoders":[],"instructions_per_tick":[1,1]
            }))
            .unwrap();
            let mut board = graph
                .build(
                    factory::Options::new(RunEngine::Unicorn)
                        .with_translation_cache_size_bytes(1 << 20),
                    Bus::new(Mode::Strict),
                    None,
                )
                .unwrap();
            board.set_execution_policy(ExecutionPolicy::Exact).unwrap();
            board
                .configure_armv7a(
                    0,
                    Config {
                        mpidr: 0x80000000,
                        configuration_base: 0x3e008000,
                        cycles_per_tick: 1,
                        cache_sizes: None,
                    },
                )
                .unwrap();
            let code: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
            board.write_physical(0x1000, &code).unwrap();
            let (last, before) = runs.split_last().unwrap();
            for count in before {
                board.run_core(0, *count, 10).unwrap();
            }
            let error = board.run_core(0, *last, 10).unwrap_err();
            let cpu = board.cpu(0).unwrap();
            let get = |register| {
                let mut bytes = [0; 4];
                cpu.read_register(register, &mut bytes).unwrap();
                u32::from_le_bytes(bytes)
            };
            assert_eq!(get(Register::Pc), 0x1010, "{backend}: {error}");
            assert_eq!(get(arm::CORE[0]), 1, "{backend}");
            assert_eq!(get(arm::CORE[1]), 0x5a, "{backend}");
            assert_eq!(get(arm::CPSR), 0xd3, "{backend}");
            assert_eq!(board.instruction_counts(), [5], "{backend}");
        }
    }
    /// Two exact Cortex-A7s with r2 = 0x3000 and a program each, at 0x1000 and
    /// 0x2000.
    fn two_cores(backend: &str, programs: [&[u32]; 2]) -> Board {
        let processors: Vec<_> = (0..2)
            .map(|core| {
                json!({
                    "model":"cortex-a7", "cpu_backend":backend, "released":true,
                    "mprofile":null, "rprofile":null,
                    "registers":[["Pc",0x1000+core*0x1000],["Pstate",0xd3],[{"Arm32":{"R":2}},0x3000]]
                })
            })
            .collect();
        let graph: factory::Graph = serde_json::from_value(json!({
            "processors":processors,"ram":[{"base":0,"size":0x4000}],
            "mappings":(0..2).map(|core|json!({"core":core,"address":0,"physical":0,"size":0x4000,"permissions":7})).collect::<Vec<_>>(),
            "dma_mappings":[{"address":0,"physical":0,"size":0x4000,"permissions":3}],
            "peripherals":[],"decoders":[],"instructions_per_tick":[1,1]
        }))
        .unwrap();
        let mut board = graph
            .build(
                factory::Options::new(RunEngine::Unicorn)
                    .with_translation_cache_size_bytes(1 << 20),
                Bus::new(Mode::Strict),
                None,
            )
            .unwrap();
        board.set_execution_policy(ExecutionPolicy::Exact).unwrap();
        for core in 0..2 {
            board
                .configure_armv7a(
                    core,
                    Config {
                        mpidr: 0x80000000 | core as u32,
                        configuration_base: 0xffff0000,
                        cycles_per_tick: 1,
                        cache_sizes: None,
                    },
                )
                .unwrap();
        }
        for (address, words) in [0x1000, 0x2000].into_iter().zip(programs) {
            let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
            board.write_physical(address, &code).unwrap();
        }
        board
    }
    /// Core 0 sends events twice. The first finds no core waiting, so the
    /// engine completes it and core 1's first WFE takes the latched event;
    /// the second finds core 1 in its second WFE and wakes it.
    fn check_send_event(backend: &str) {
        // Core 0: SEV; SEV; B .  Core 1: WFE; WFE; ADD r3,r3,#1; STR r3,[r2]; B .
        let mut board = two_cores(
            backend,
            [
                &[0xe320f004, 0xe320f004, 0xeafffffe],
                &[0xe320f002, 0xe320f002, 0xe2833001, 0xe5823000, 0xeafffffe],
            ],
        );
        let pc =
            |board: &Board, core: usize| scalar(board.cpu(core).unwrap(), Register::Pc).unwrap();
        board.run_core(0, 1, 10).unwrap();
        board.run_core(1, 2, 10).unwrap();
        assert_eq!(
            pc(&board, 1),
            0x2008,
            "{backend}: the latched event satisfies one WFE"
        );
        board.run_core(0, 1, 10).unwrap();
        board.run_core(1, 3, 10).unwrap();
        let mut bytes = [0; 4];
        board.read_physical(0x3000, &mut bytes).unwrap();
        assert_eq!(
            u32::from_le_bytes(bytes),
            1,
            "{backend}: the SEV woke core 1"
        );
        assert_eq!(board.instruction_counts(), [2, 5], "{backend}");
    }
    /// Core 0 takes and releases a lock without pause, and each of its slices
    /// ends while it holds the lock. Core 1 waits for the lock in WFE.
    fn check_lock_handover(backend: &str) {
        // Core 0: NOP; NOP; NOP; loop: STR r1,[r2]; STR r0,[r2]; SEV; B loop.
        // Core 1: loop: LDR r3,[r2]; CMP r3,#0; WFENE; BNE loop; STR r2,[r2,#4]; B .
        let mut board = two_cores(
            backend,
            [
                &[
                    0xe1a00000, 0xe1a00000, 0xe1a00000, 0xe5821000, 0xe5820000, 0xe320f004,
                    0xeafffffb,
                ],
                &[
                    0xe5923000, 0xe3530000, 0x1320f002, 0x1afffffb, 0xe5822004, 0xeafffffe,
                ],
            ],
        );
        set(board.cpu(0).unwrap(), arm::CORE[1], 1).unwrap();
        board.run_for_instructions(400, 8).unwrap();
        let mut bytes = [0; 4];
        board.read_physical(0x3004, &mut bytes).unwrap();
        assert_eq!(
            u32::from_le_bytes(bytes),
            0x3000,
            "{backend}: core 1 never took the lock"
        );
    }
    #[test]
    fn a_same_value_peer_store_fails_every_exclusive_width() {
        check_peer_store(["unicorn", "unicorn"]);
    }
    #[cfg(all(
        feature = "dynarmic",
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "macos")
    ))]
    #[test]
    fn dynarmic_and_unicorn_share_the_exclusive_monitor() {
        check_peer_store(["dynarmic", "unicorn"]);
        check_peer_store(["unicorn", "dynarmic"]);
    }
    fn check_peer_store(backends: [&str; 2]) {
        // LDREX{,D,B,H} r0,[r2]; STREX{,D,B,H} r4,r0,[r2] on core 0; STRB r0,[r2] on core 1.
        for (size, bits) in [(4usize, 0u32), (8, 1), (1, 2), (2, 3)] {
            let processors: Vec<_> = (0..2)
                .map(|core| {
                    json!({
                        "model":"cortex-a7", "cpu_backend":backends[core], "released":true,
                        "mprofile":null, "rprofile":null,
                        "registers":[["Pc",0x1000+core*0x1000],["Pstate",0xd3],[{"Arm32":{"R":2}},0x3000]]
                    })
                })
                .collect();
            let graph: factory::Graph = serde_json::from_value(json!({
                "processors":processors,"ram":[{"base":0,"size":0x4000}],
                "mappings":(0..2).map(|core|json!({"core":core,"address":0,"physical":0,"size":0x4000,"permissions":7})).collect::<Vec<_>>(),
                "dma_mappings":[{"address":0,"physical":0,"size":0x4000,"permissions":3}],
                "peripherals":[],"decoders":[],"instructions_per_tick":[1,1]
            })).unwrap();
            let mut board = graph
                .build(
                    factory::Options::new(RunEngine::Unicorn)
                        .with_translation_cache_size_bytes(1 << 20),
                    Bus::new(Mode::Strict),
                    None,
                )
                .unwrap();
            board.set_execution_policy(ExecutionPolicy::Exact).unwrap();
            for core in 0..2 {
                board
                    .configure_armv7a(
                        core,
                        Config {
                            mpidr: 0x80000000 | core as u32,
                            configuration_base: 0xffff0000,
                            cycles_per_tick: 1,
                            cache_sizes: None,
                        },
                    )
                    .unwrap();
            }
            let code = |words: &[u32]| {
                words
                    .iter()
                    .flat_map(|w| w.to_le_bytes())
                    .collect::<Vec<_>>()
            };
            board
                .write_physical(
                    0x1000,
                    &code(&[0xe1920f9f | bits << 21, 0xe1824f90 | bits << 21]),
                )
                .unwrap();
            board.write_physical(0x2000, &code(&[0xe5c20000])).unwrap();
            board
                .write_physical(0x3000, &[0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88])
                .unwrap();
            let reg = |board: &Board, core: usize, r: usize| {
                scalar(board.cpu(core).unwrap(), arm::CORE[r]).unwrap()
            };
            board.run_core(0, 1, 10).unwrap();
            assert_eq!(
                reg(&board, 0, 0),
                u64::from_le_bytes([0x11, 0x22, 0x33, 0x44, 0, 0, 0, 0])
                    & (u64::MAX >> (64 - 8 * size.min(4)))
            );
            set(board.cpu(1).unwrap(), arm::CORE[0], 0x11).unwrap();
            board.run_core(1, 1, 10).unwrap();
            board.run_core(0, 1, 10).unwrap();
            assert_eq!(reg(&board, 0, 4), 1, "size {size}");
            let mut bytes = [0; 4];
            board.read_physical(0x3000, &mut bytes).unwrap();
            assert_eq!(bytes, [0x11, 0x22, 0x33, 0x44], "size {size}");
            // Without a peer store the retried pair succeeds.
            set(board.cpu(0).unwrap(), Register::Pc, 0x1000).unwrap();
            board.run_core(0, 1, 10).unwrap();
            let archive = board.checkpoint(None).unwrap().export().unwrap();
            let restored = board.import_keyframe(&archive).unwrap();
            board.restore_keyframe(&restored).unwrap();
            board.run_core(0, 1, 10).unwrap();
            assert_eq!(reg(&board, 0, 4), 0, "size {size}");
        }
    }
    #[test]
    fn disabled_vfp_enters_the_undefined_vector_and_the_handler_retries_it() {
        let graph: factory::Graph = serde_json::from_value(json!({
            "processors":[{"model":"cortex-a7","released":true,"mprofile":null,"rprofile":null,
                "registers":[["Pc",0x1000],["Pstate",0xd3]]}],
            "ram":[{"base":0,"size":0x2000}],
            "mappings":[{"core":0,"address":0,"physical":0,"size":0x2000,"permissions":7}],
            "dma_mappings":[{"address":0,"physical":0,"size":0x2000,"permissions":3}],
            "peripherals":[],"decoders":[],"instructions_per_tick":[1,1]
        }))
        .unwrap();
        let mut b = graph
            .build(
                factory::Options::new(RunEngine::Unicorn)
                    .with_translation_cache_size_bytes(1 << 20),
                Bus::new(Mode::Strict),
                None,
            )
            .unwrap();
        b.configure_armv7a(
            0,
            Config {
                mpidr: 0,
                configuration_base: 0xffff0000,
                cycles_per_tick: 1,
                cache_sizes: None,
            },
        )
        .unwrap();
        let words = |words: &[u32]| {
            words
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect::<Vec<_>>()
        };
        // Undefined vector: b 0x100.
        b.write_physical(4, &words(&[0xea00003d])).unwrap();
        // Enable CP10/CP11 in CPACR and FPEXC.EN, read S0 before the retry,
        // change R0, count, then retry: subs pc, lr, #4.
        b.write_physical(
            0x100,
            &words(&[
                0xe3a0060f, 0xee010f50, 0xf57ff06f, 0xe3a00101, 0xeee80a10, 0xee104a10, 0xe3a00002,
                0xe2833001, 0xe25ef004,
            ]),
        )
        .unwrap();
        assert_eq!(b.coprocessor(0, cp(0, 1, 0, 2), None).unwrap(), 0);
        // The engine hardwires MPIDR bit 31, so this profile's zero value
        // still comes from the board. Then execute vmov; mov r2, #2; wfi.
        b.write_physical(
            0x1000,
            &words(&[0xee101fb0, 0xee000a10, 0xe3a02002, 0xe320f003]),
        )
        .unwrap();
        b.write_register(0, arm::CORE[0], 0x3f80_0000).unwrap();
        b.write_register(0, Register::Arm32(arm::Register::S(0)), 0xdead_beef)
            .unwrap();
        b.run_for_instructions(100, 10).unwrap();
        assert_eq!(b.read_register(0, arm::CORE[1]).unwrap(), 0);
        assert_eq!(b.read_register(0, arm::CORE[4]).unwrap(), 0xdead_beef);
        assert_eq!(
            b.read_register(0, Register::Arm32(arm::Register::S(0)))
                .unwrap(),
            2
        );
        assert_eq!(b.read_register(0, arm::CORE[3]).unwrap(), 1);
        assert_eq!(b.read_register(0, arm::CORE[2]).unwrap(), 2);
        let entries = b.armv7a_exception_entries(0).unwrap();
        assert_eq!(
            (entries.undefined, entries.irq, entries.data_abort),
            (1, 0, 0)
        );
    }
    #[test]
    fn disabled_thumb_vfp_enters_the_undefined_vector_two_bytes_on_and_the_handler_retries_it() {
        let graph: factory::Graph = serde_json::from_value(json!({
            "processors":[{"model":"cortex-a7","released":true,"mprofile":null,"rprofile":null,
                "registers":[["Pc",0x1000],["Pstate",0xf3]]}],
            "ram":[{"base":0,"size":0x2000}],
            "mappings":[{"core":0,"address":0,"physical":0,"size":0x2000,"permissions":7}],
            "dma_mappings":[{"address":0,"physical":0,"size":0x2000,"permissions":3}],
            "peripherals":[],"decoders":[],"instructions_per_tick":[1,1]
        }))
        .unwrap();
        let mut b = graph
            .build(
                factory::Options::new(RunEngine::Unicorn)
                    .with_translation_cache_size_bytes(1 << 20),
                Bus::new(Mode::Strict),
                None,
            )
            .unwrap();
        b.configure_armv7a(
            0,
            Config {
                mpidr: 0,
                configuration_base: 0xffff0000,
                cycles_per_tick: 1,
                cache_sizes: None,
            },
        )
        .unwrap();
        let words = |words: &[u32]| {
            words
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect::<Vec<_>>()
        };
        // Undefined vector: b 0x100.
        b.write_physical(4, &words(&[0xea00003d])).unwrap();
        // Enable CP10/CP11 in CPACR and FPEXC.EN, read S0 before the retry,
        // change R0, count, then retry: subs pc, lr, #2.
        b.write_physical(
            0x100,
            &words(&[
                0xe3a0060f, 0xee010f50, 0xf57ff06f, 0xe3a00101, 0xeee80a10, 0xee104a10, 0xe3a00002,
                0xe2833001, 0xe25ef002,
            ]),
        )
        .unwrap();
        // nop.w; vmov s0, r0; movs r2, #2; wfi, in Thumb state.
        b.write_physical(0x1000, &words(&[0x8000f3af, 0x0a10ee00, 0xbf302202]))
            .unwrap();
        b.write_register(0, arm::CORE[0], 0x3f80_0000).unwrap();
        b.write_register(0, Register::Arm32(arm::Register::S(0)), 0xdead_beef)
            .unwrap();
        b.run_for_instructions(100, 10).unwrap();
        assert_eq!(b.read_register(0, arm::CORE[4]).unwrap(), 0xdead_beef);
        assert_eq!(
            b.read_register(0, Register::Arm32(arm::Register::S(0)))
                .unwrap(),
            2
        );
        assert_eq!(b.read_register(0, arm::CORE[3]).unwrap(), 1);
        assert_eq!(b.read_register(0, arm::CORE[2]).unwrap(), 2);
        let entries = b.armv7a_exception_entries(0).unwrap();
        assert_eq!(
            (entries.undefined, entries.irq, entries.data_abort),
            (1, 0, 0)
        );
    }
    /// The board answers PMU and declared cache ID reads for a Dynarmic
    /// core in Thumb state too, and steps past each one itself. The core must
    /// stay in Thumb state: every 16-bit instruction below follows one.
    #[cfg(all(
        feature = "dynarmic",
        any(target_arch = "aarch64", target_arch = "x86_64"),
        any(target_os = "linux", target_os = "macos", target_os = "windows")
    ))]
    #[test]
    fn a_dynarmic_core_stays_in_thumb_state_past_instructions_the_board_answers() {
        let after = thumb_board_reads("dynarmic");
        assert_eq!(after.marks, [1, 2, 3, 4], "Thumb instructions ran");
        assert_eq!(
            (after.pc, after.cpsr & 0x20, after.count),
            (0x1026, 0x20, 14)
        );
        // The cycle counter two instructions after its enable at one cycle
        // each, PMCR with that enable, the counter's enable bit, and the
        // declared level 1 data cache.
        assert_eq!(after.read, [2, 0x4103_3001, 0x8000_0000, 0x700f_e01a]);
        assert_eq!(after.declared, 0x700f_e01a);
    }
    /// Unicorn runs Thumb code without the board, so its own PMU and cache
    /// ID registers answer. The state and the instruction count agree.
    #[test]
    fn a_unicorn_core_stays_in_thumb_state_past_pmu_and_cache_id_reads() {
        let after = thumb_board_reads("unicorn");
        assert_eq!(after.marks, [1, 2, 3, 4]);
        assert_eq!(
            (after.pc, after.cpsr & 0x20, after.count),
            (0x1026, 0x20, 14)
        );
    }
    struct ThumbReads {
        read: [u64; 4],
        marks: [u64; 4],
        declared: u64,
        pc: u64,
        cpsr: u64,
        count: u64,
    }
    fn thumb_board_reads(backend: &str) -> ThumbReads {
        let graph: factory::Graph = serde_json::from_value(json!({
            "processors":[{"model":"cortex-a7","cpu_backend":backend,"released":true,
                "mprofile":null,"rprofile":null,
                "registers":[["Pc",0x1000],["Pstate",0xf3],[{"Arm32":{"R":6}},0x8000_0000u32]]}],
            "ram":[{"base":0,"size":0x2000}],
            "mappings":[{"core":0,"address":0,"physical":0,"size":0x2000,"permissions":7}],
            "dma_mappings":[{"address":0,"physical":0,"size":0x2000,"permissions":3}],
            "peripherals":[],"decoders":[],"instructions_per_tick":[1,1]
        }))
        .unwrap();
        let mut b = graph
            .build(
                factory::Options::new(RunEngine::Unicorn)
                    .with_translation_cache_size_bytes(1 << 20),
                Bus::new(Mode::Strict),
                None,
            )
            .unwrap();
        b.set_execution_policy(ExecutionPolicy::Exact).unwrap();
        b.configure_armv7a(
            0,
            Config {
                mpidr: 0x80000000,
                configuration_base: 0xffff0000,
                cycles_per_tick: 1,
                cache_sizes: Some((32768, 32768, 1048576)),
            },
        )
        .unwrap();
        // Thumb, each halfword as stored:
        //   1000 movs r4, #0; movs r5, #0
        //   1004 mcr p15, 0, r6, c9, c12, 1   PMCNTENSET, the cycle counter
        //   1008 movs r4, #1; movs r1, #1
        //   100c mcr p15, 0, r1, c9, c12, 0   PMCR.E
        //   1010 movs r5, #2
        //   1012 mrc p15, 0, r0, c9, c13, 0   PMCCNTR
        //   1016 movs r7, #3
        //   1018 mrc p15, 0, r1, c9, c12, 0   PMCR
        //   101c mrc p15, 0, r3, c9, c12, 1   PMCNTENSET
        //   1020 mrc p15, 1, r2, c0, c0, 0    CCSIDR
        //   1024 movs r6, #4
        //   1026 b .
        let halfwords: [u16; 20] = [
            0x2400, 0x2500, 0xee09, 0x6f3c, 0x2401, 0x2101, 0xee09, 0x1f1c, 0x2502, 0xee19, 0x0f1d,
            0x2703, 0xee19, 0x1f1c, 0xee19, 0x3f3c, 0xee30, 0x2f10, 0x2604, 0xe7fe,
        ];
        b.write_physical(
            0x1000,
            &halfwords
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        b.run_core(0, 14, 10).unwrap();
        let reg = |n: usize| b.read_register(0, arm::CORE[n]).unwrap();
        ThumbReads {
            read: [reg(0), reg(1), reg(3), reg(2)],
            marks: [reg(4), reg(5), reg(7), reg(6)],
            declared: b.coprocessor(0, cp(1, 0, 0, 0), None).unwrap(),
            pc: reg(15),
            cpsr: b.read_register(0, arm::CPSR).unwrap(),
            count: b.instruction_counts()[0],
        }
    }
    #[test]
    fn zero_address_observation_stops_before_emulation_and_counts_each_resumed_instruction_once() {
        let graph: factory::Graph = serde_json::from_value(json!({
            "processors":[{"model":"cortex-a7","released":true,"mprofile":null,"rprofile":null,
                "registers":[["Pc",0],["Pstate",0xd3]]}],
            "ram":[{"base":0,"size":0x1000}],
            "mappings":[{"core":0,"address":0,"physical":0,"size":0x1000,"permissions":7}],
            "dma_mappings":[{"address":0,"physical":0,"size":0x1000,"permissions":3}],
            "peripherals":[],"decoders":[],"instructions_per_tick":[1,1]
        }))
        .unwrap();
        let mut b = graph
            .build(
                factory::Options::new(RunEngine::Unicorn)
                    .with_translation_cache_size_bytes(1 << 20),
                Bus::new(Mode::Strict),
                None,
            )
            .unwrap();
        b.configure_armv7a(
            0,
            Config {
                mpidr: 0,
                configuration_base: 0xffff0000,
                cycles_per_tick: 1,
                cache_sizes: None,
            },
        )
        .unwrap();
        b.write_physical(
            0,
            &[0xe3a00007u32, 0xe2800001, 0xeafffffc]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        let mut points = b.instruction_points_begin(0, vec![0]).unwrap();
        b.run_for_instructions(100, 10).unwrap();
        assert_eq!(points.event(), Some(0));
        assert_eq!(b.instruction_counts(), [0]);
        assert_eq!(b.read_register(0, arm::CORE[0]).unwrap(), 0);
        assert_eq!(b.read_register(0, Register::Pc).unwrap(), 0);
        b.run_for_instructions(100, 10).unwrap();
        assert_eq!(points.event(), Some(0));
        assert_eq!(b.instruction_counts(), [3]);
        assert_eq!(b.read_register(0, arm::CORE[0]).unwrap(), 8);
        b.instruction_points_update(0, &mut points, vec![4])
            .unwrap();
        b.run_for_instructions(100, 10).unwrap();
        assert_eq!(points.event(), Some(4));
        assert_eq!(b.read_register(0, Register::Pc).unwrap(), 4);
        // A deactivated address keeps its hook and stops again once active.
        b.instruction_points_update(0, &mut points, vec![0])
            .unwrap();
        b.run_for_instructions(100, 10).unwrap();
        assert_eq!(points.event(), Some(0));
        assert_eq!(b.instruction_counts(), [6]);
        // A stop whose address is deactivated before resuming leaves no skip
        // behind to swallow that address's next hit.
        b.instruction_points_update(0, &mut points, vec![0x100])
            .unwrap();
        b.run_for_instructions(9, 10).unwrap();
        assert_eq!(b.read_register(0, Register::Pc).unwrap(), 0);
        b.instruction_points_update(0, &mut points, vec![0])
            .unwrap();
        b.run_for_instructions(100, 10).unwrap();
        assert_eq!(points.event(), Some(0));
        assert_eq!(b.instruction_counts(), [15]);
        // A stop whose core the host moved elsewhere before resuming leaves no
        // skip behind to swallow that address's next hit.
        b.write_register(0, Register::Pc, 4).unwrap();
        b.instruction_points_update(0, &mut points, vec![0])
            .unwrap();
        b.run_for_instructions(100, 10).unwrap();
        assert_eq!(points.event(), Some(0));
        assert_eq!(b.instruction_counts(), [17]);
        assert_eq!(b.read_register(0, Register::Pc).unwrap(), 0);
        b.instruction_points_end(0, &mut points).unwrap();
        b.run_for_instructions(3, 10).unwrap();
        assert_eq!(b.instruction_counts(), [20]);
    }
}

#[cfg(test)]
mod event_tests;
#[cfg(test)]
mod exclusive_tests;
#[cfg(test)]
mod register_loop_tests;
