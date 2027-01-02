//! Cortex-R5F memory-protection state that does not exist in the A32 JIT.
use super::{Core, Mapping, ffi};
use fujimod_emulator_cpu::{
    Access, Clock, arm,
    armv7r::{self, pmu, tcm},
};
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::ptr::NonNull;

mod clock_poll;

const REGIONS: usize = 16;
pub(super) type Regions = [armv7r::Region; REGIONS];

#[derive(Clone, Copy, Default)]
pub struct Config {
    pub core_index: usize,
    pub tcm: tcm::Options,
    pub high_vectors: bool,
    pub cp14_identity: u32,
}

pub(super) struct Profile {
    pub mpu: RefCell<Mpu>,
    private_memory_base: u64,
    pub clock: Cell<Option<Clock>>,
    pmu: Cell<pmu::Counter>,
    tcm: [tcm::Bank; 2],
    pub cp14_identity: Cell<u32>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Saved {
    mpu: Mpu,
    clock: Option<Clock>,
    pmu: pmu::Counter,
    tcm: [SavedBank; 2],
    cp14_identity: u32,
}

#[derive(Serialize, Deserialize)]
struct SavedBank {
    register: u32,
    bytes: Vec<u8>,
}

impl Profile {
    pub fn new(config: Config) -> Result<Self, String> {
        let private_memory_base = (config.core_index as u64)
            .checked_mul(0x0100_0000)
            .and_then(|offset| offset.checked_add(0x1_0000_0000))
            .ok_or("Cortex-R TCM identity exhausted")?;
        Ok(Self {
            mpu: Default::default(),
            private_memory_base,
            clock: Cell::new(None),
            pmu: Cell::new(pmu::Counter::default()),
            tcm: tcm::banks(config.tcm)?,
            cp14_identity: Cell::new(config.cp14_identity),
        })
    }

    pub fn tcm_region(&self, address: u64, bytes: usize) -> Option<(Mapping, usize)> {
        let end = address.checked_add(bytes as u64)?;
        self.tcm.iter().enumerate().find_map(|(index, bank)| {
            let (base, size) = bank.extent()?;
            (base <= address && end <= base + size as u64).then(|| {
                (
                    Mapping::Backing {
                        bytes: size,
                        permissions: 7,
                        ptr: NonNull::new(bank.memory.as_ptr()).unwrap(),
                        canonical_base: self.private_memory_base + index as u64 * 0x0080_0000,
                    },
                    (address - base) as usize,
                )
            })
        })
    }

    pub fn overlaps_tcm(&self, address: u64, bytes: usize) -> bool {
        self.tcm
            .iter()
            .filter_map(|bank| bank.extent())
            .any(|(base, size)| {
                base < address.saturating_add(bytes as u64) && address < base + size as u64
            })
    }

    pub fn capture(&self) -> Saved {
        Saved {
            mpu: self.mpu.borrow().clone(),
            clock: self.clock.get(),
            pmu: self.pmu.get(),
            cp14_identity: self.cp14_identity.get(),
            tcm: std::array::from_fn(|index| {
                let bank = &self.tcm[index];
                // The core is stopped, and each allocation contains every
                // byte of the bank regardless of its current window.
                let bytes =
                    unsafe { std::slice::from_raw_parts(bank.memory.as_ptr(), bank.memory.len()) }
                        .to_vec();
                SavedBank {
                    register: bank.register.get(),
                    bytes,
                }
            }),
        }
    }

    pub fn validate(
        &self,
        saved: &Saved,
        has_mmio: impl Fn(u64, usize) -> bool,
    ) -> Result<(), String> {
        if !saved.mpu.valid() {
            return Err("invalid saved MPU selector".into());
        }
        if let Some(clock) = saved.clock {
            clock.after(0)?;
        }
        for (bank, saved) in self.tcm.iter().zip(&saved.tcm) {
            let length = bank.memory.len();
            if saved.bytes.len() != length
                || tcm::normalize(length, saved.register)? != saved.register
            {
                return Err("invalid saved TCM bank geometry".into());
            }
            check_tcm_mmio(saved.register, length, &has_mmio)?;
        }
        tcm::validate_disjoint(
            saved.tcm[0].bytes.len(),
            saved.tcm[0].register,
            saved.tcm[1].bytes.len(),
            saved.tcm[1].register,
        )
    }

    pub fn restore(&self, saved: &Saved) {
        self.mpu.borrow_mut().clone_from(&saved.mpu);
        self.clock.set(saved.clock);
        self.pmu.set(saved.pmu);
        self.cp14_identity.set(saved.cp14_identity);
        for (bank, saved) in self.tcm.iter().zip(&saved.tcm) {
            bank.register.set(saved.register);
            // Validation checked the length while the core was stopped.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    saved.bytes.as_ptr(),
                    bank.memory.as_ptr(),
                    saved.bytes.len(),
                );
            }
        }
    }
}

fn check_tcm_mmio(
    register: u32,
    length: usize,
    has_mmio: impl Fn(u64, usize) -> bool,
) -> Result<(), String> {
    if register & 1 != 0 && has_mmio(u64::from(register & 0xffff_f000), length) {
        return Err("TCM overlay of MMIO is unmodeled".into());
    }
    Ok(())
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct Mpu {
    selected: u8,
    regions: Regions,
    #[serde(skip)]
    permission_checks: [Cell<Option<PermissionCheck>>; 16],
}

#[derive(Clone, Copy)]
struct PermissionCheck {
    unit: u32,
    control: u32,
    result: Result<(), u32>,
}

#[derive(Clone, Copy)]
pub(super) enum MpuRegister {
    Type,
    Number,
    Base,
    Size,
    Attributes,
}

#[derive(Clone, Copy)]
pub(super) enum SystemRegister {
    Mpu(MpuRegister),
    Pmu(arm::Coprocessor),
    Tcm(usize),
    Identity,
}

impl SystemRegister {
    pub fn decode(cp: arm::Coprocessor) -> Option<Self> {
        if let Some(reg) = MpuRegister::decode(cp) {
            return Some(Self::Mpu(reg));
        }
        if pmu::selected(cp) {
            return Some(Self::Pmu(cp));
        }
        if cp.wide || cp.opc1 != 0 {
            return None;
        }
        match (cp.cp, cp.crn, cp.crm, cp.opc2) {
            (15, 9, 1, 0 | 1) => Some(Self::Tcm(cp.opc2 as usize)),
            (14, 2, 0, 0) => Some(Self::Identity),
            _ => None,
        }
    }
}

impl MpuRegister {
    pub(super) fn decode(cp: arm::Coprocessor) -> Option<Self> {
        if cp.cp != 15 || cp.opc1 != 0 || cp.wide {
            return None;
        }
        Some(match (cp.crn, cp.crm, cp.opc2) {
            (0, 0, 4) => Self::Type,
            (6, 2, 0) => Self::Number,
            (6, 1, 0) => Self::Base,
            (6, 1, 2) => Self::Size,
            (6, 1, 4) => Self::Attributes,
            _ => return None,
        })
    }
}

impl Mpu {
    pub(super) fn region_registers(&self) -> Regions {
        self.regions
    }

    pub(super) fn valid(&self) -> bool {
        usize::from(self.selected) < REGIONS
    }

    fn read(&self, register: MpuRegister) -> u32 {
        let region = self.regions[usize::from(self.selected)];
        match register {
            MpuRegister::Type => (REGIONS as u32) << 8,
            MpuRegister::Number => u32::from(self.selected),
            MpuRegister::Base => region.base,
            MpuRegister::Size => region.size,
            MpuRegister::Attributes => region.attributes,
        }
    }

    fn write(&mut self, register: MpuRegister, value: u32) -> Result<(), String> {
        let region = &mut self.regions[usize::from(self.selected)];
        let field = match register {
            MpuRegister::Type => return Err("MPUIR is read-only".into()),
            MpuRegister::Number => {
                if value >= REGIONS as u32 {
                    return Err(format!("MPU region {value} is outside the Cortex-R5F"));
                }
                self.selected = value as u8;
                return Ok(());
            }
            MpuRegister::Base => &mut region.base,
            MpuRegister::Size => &mut region.size,
            MpuRegister::Attributes => &mut region.attributes,
        };
        if *field != value {
            *field = value;
            self.permission_checks = Default::default();
        }
        Ok(())
    }

    /// Check both ends and every region boundary inside one guest page.
    pub(super) fn check(
        &self,
        sctlr: u32,
        cpsr: u32,
        address: u32,
        bytes: usize,
        access: Access,
    ) -> Result<(), u32> {
        let user = cpsr & 31 == 0x10;
        let last = address
            .checked_add(u32::try_from(bytes.saturating_sub(1)).map_err(|_| 0x0d_u32)?)
            .ok_or(0x0d_u32)?;
        let check = || self.check_span(sctlr, user, address, last, access);
        if sctlr & 1 == 0 {
            return check();
        }
        // All MPU and background permission boundaries are 32-byte aligned.
        // Reuse checks for that entire granule or one full native mapping page.
        let (unit, whole_page) = if address >> 5 == last >> 5 {
            (address >> 5, false)
        } else if address & 4095 == 0 && last - address == 4095 {
            (address >> 12, true)
        } else {
            return check();
        };
        let access_code = match access {
            Access::Read => 0,
            Access::Write => 1,
            Access::Fetch => 2,
        };
        let control = (sctlr & ((1 << 17) | (1 << 13)))
            | (u32::from(user) << 1)
            | (access_code << 2)
            | (u32::from(whole_page) << 4);
        let index = (unit ^ (unit >> 4) ^ (unit >> 8) ^ (control >> 1)) as usize;
        let slot = &self.permission_checks[index & (self.permission_checks.len() - 1)];
        if let Some(cached) = slot.get()
            && cached.unit == unit
            && cached.control == control
        {
            return cached.result;
        }
        let result = check();
        slot.set(Some(PermissionCheck {
            unit,
            control,
            result,
        }));
        result
    }

    fn check_span(
        &self,
        sctlr: u32,
        user: bool,
        address: u32,
        last: u32,
        access: Access,
    ) -> Result<(), u32> {
        let check = |address| -> Result<(), u32> {
            armv7r::check(sctlr, &self.regions, address, access, user).map_err(
                |fault| match fault {
                    armv7r::ProtectionFault::Background => 0,
                    armv7r::ProtectionFault::Permission => 0x0d,
                },
            )
        };
        check(address)?;
        // Every PMSAv7 region and subregion boundary is at least 32-byte
        // aligned. One permission check covers a span within that granule.
        if address >> 5 == last >> 5 {
            return Ok(());
        }
        if sctlr & 1 != 0 {
            let begin = u64::from(address);
            let end = u64::from(last);
            for boundary in self.regions.iter().flat_map(|region| region.boundaries()) {
                if begin < boundary && boundary < end {
                    check(boundary as u32)?;
                }
            }
        }
        check(last)
    }
}

fn transfer(word: u32) -> Option<(SystemRegister, u32, bool)> {
    if word & 0x0f00_0010 != 0x0e00_0010 {
        return None;
    }
    let register = SystemRegister::decode(arm::Coprocessor {
        cp: (word >> 8) & 15,
        opc1: (word >> 21) & 7,
        crn: (word >> 16) & 15,
        crm: word & 15,
        opc2: (word >> 5) & 7,
        secure: 0,
        wide: false,
    })?;
    Some((register, (word >> 12) & 15, word & (1 << 20) != 0))
}

impl Core {
    pub(super) fn rprofile_register(
        &self,
        register: SystemRegister,
        value: Option<u32>,
    ) -> Result<u32, String> {
        let profile = self
            .shared
            .rprofile
            .as_ref()
            .ok_or("Dynarmic has no R-profile")?;
        match register {
            SystemRegister::Mpu(register) => {
                if let Some(value) = value {
                    profile.mpu.borrow_mut().write(register, value)?;
                }
                Ok(profile.mpu.borrow().read(register))
            }
            SystemRegister::Pmu(register) => {
                if register.wide || register.crn != 9 {
                    return Err("unmodeled R-profile PMU selector".into());
                }
                let clock = profile
                    .clock
                    .get()
                    .ok_or("R-profile PMU requires an explicit guest clock")?;
                let entries = if self.run_limit.get().is_some() {
                    self.last_progress.get()
                } else {
                    0
                };
                let mut counter = profile.pmu.get();
                let result = counter.access(
                    register.crm,
                    register.opc2,
                    value,
                    clock.after(entries)?.now,
                )?;
                profile.pmu.set(counter);
                Ok(result)
            }
            SystemRegister::Tcm(index) => {
                let bank = &profile.tcm[index];
                if let Some(value) = value {
                    let value = tcm::normalize(bank.memory.len(), value)?;
                    let other = &profile.tcm[1 - index];
                    tcm::validate_disjoint(
                        bank.memory.len(),
                        value,
                        other.memory.len(),
                        other.register.get(),
                    )?;
                    check_tcm_mmio(value, bank.memory.len(), |base, length| {
                        self.shared.has_mmio(base, length)
                    })?;
                    if bank.register.replace(value) != value {
                        self.shared.mapping_changed();
                        self.shared.clear_reservation()?;
                    }
                }
                Ok(bank.register.get())
            }
            SystemRegister::Identity => {
                if value.is_some() {
                    return Err("CP14 processor identity is read-only".into());
                }
                Ok(profile.cp14_identity.get())
            }
        }
    }

    pub(super) fn rprofile_instruction(&self, word: u32, user: bool) -> Result<bool, String> {
        if self.shared.rprofile.is_none() {
            return Ok(false);
        }
        let Some((register, gpr, read)) = transfer(word) else {
            return Ok(false);
        };
        if user || gpr == 15 {
            return Err(
                "R-profile system transfer requires privileged mode and a general-purpose register"
                    .into(),
            );
        }
        if read {
            let value = self.rprofile_register(register, None)?;
            unsafe { ffi::dynarmic_set_reg(self.inst, gpr, value) };
        } else {
            let value = unsafe { ffi::dynarmic_get_reg(self.inst, gpr) };
            self.rprofile_register(register, Some(value))?;
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fujimod_emulator_cpu::{Cpu, Exit, Model, Run};

    fn cp15(crn: u32, crm: u32, opc2: u32) -> arm::Coprocessor {
        arm::Coprocessor {
            cp: 15,
            opc1: 0,
            crn,
            crm,
            opc2,
            secure: 0,
            wide: false,
        }
    }

    #[test]
    fn protection_checks_crossing_the_smallest_region() {
        let mut mpu = Mpu::default();
        mpu.regions[0] = armv7r::Region {
            base: 0,
            size: 0x3f,
            attributes: 3 << 8,
        };
        mpu.regions[1] = armv7r::Region {
            base: 0x1020,
            size: 9,
            attributes: 0,
        };
        assert_eq!(mpu.check(1, 0x13, 0x101c, 4, Access::Fetch), Ok(()));
        assert_eq!(mpu.check(1, 0x13, 0x101f, 2, Access::Read), Err(0x0d));
        assert_eq!(mpu.check(1, 0x13, 0x101f, 34, Access::Read), Err(0x0d));
        assert_eq!(mpu.check(1, 0x13, 0x1040, 4, Access::Fetch), Ok(()));
    }

    #[test]
    fn cached_protection_follows_modes_and_register_changes() {
        let mut mpu = Mpu::default();
        mpu.write(MpuRegister::Size, 0x3f).unwrap();
        mpu.write(MpuRegister::Attributes, (1 << 12) | (1 << 8))
            .unwrap();
        for _ in 0..2 {
            assert_eq!(mpu.check(1, 0x13, 0x1000, 4096, Access::Write), Ok(()));
            assert_eq!(mpu.check(1, 0x10, 0x1000, 4096, Access::Write), Err(0x0d));
            assert_eq!(mpu.check(1, 0x13, 0x1000, 4096, Access::Fetch), Err(0x0d));
            assert_eq!(mpu.check(1, 0x13, 0x1020, 4, Access::Write), Ok(()));
        }
        assert!(
            mpu.permission_checks
                .iter()
                .any(|slot| slot.get().is_some())
        );
        mpu.write(MpuRegister::Attributes, 3 << 8).unwrap();
        assert_eq!(mpu.check(1, 0x10, 0x1000, 4096, Access::Write), Ok(()));
        assert_eq!(mpu.check(1, 0x13, 0x1000, 4096, Access::Fetch), Ok(()));
        mpu.write(MpuRegister::Number, 1).unwrap();
        mpu.write(MpuRegister::Base, 0x1020).unwrap();
        mpu.write(MpuRegister::Size, 9).unwrap();
        assert_eq!(mpu.check(1, 0x13, 0x1020, 4, Access::Write), Err(0x0d));
        assert_eq!(mpu.check(1, 0x13, 0x1000, 4096, Access::Write), Err(0x0d));
        assert_eq!(
            mpu.check(1 << 13, 0x13, 0xffff_fff0, 4, Access::Fetch),
            Ok(())
        );
    }

    #[test]
    fn guest_programs_a_region_and_a_store_takes_a_permission_abort() {
        let cpu = Core::new(Model::CortexR5F).unwrap();
        cpu.map_zeroed(0, 0x4000, 7).unwrap();
        cpu.set_armv7a_owner_exclusives(true).unwrap();
        cpu.coprocessor(cp15(6, 1, 2), Some(0x3f)).unwrap();
        cpu.coprocessor(cp15(6, 1, 4), Some(3 << 8)).unwrap();
        cpu.coprocessor(cp15(1, 0, 0), Some(1)).unwrap();
        for (reg, value) in [1u32, 0x2000, 9, 6 << 8].iter().enumerate() {
            cpu.write_register(arm::CORE[reg], &value.to_le_bytes())
                .unwrap();
        }
        for (offset, word) in [
            0xee06_0f12u32, // mcr p15, 0, r0, c6, c2, 0 (RGNR)
            0xee06_1f11,    // mcr p15, 0, r1, c6, c1, 0 (DRBAR)
            0xee06_2f51,    // mcr p15, 0, r2, c6, c1, 2 (DRSR)
            0xee06_3f91,    // mcr p15, 0, r3, c6, c1, 4 (DRACR)
            0xee16_5f91,    // mrc p15, 0, r5, c6, c1, 4
            0xe581_0000,    // str r0, [r1]
        ]
        .into_iter()
        .enumerate()
        {
            cpu.write_memory(0x1000 + offset as u64 * 4, &word.to_le_bytes())
                .unwrap();
        }
        cpu.set_loop_window(true).unwrap();
        let run = |begin, count| {
            cpu.run(Run {
                begin,
                until: None,
                watchdog_us: 0,
                instructions: Some(count),
            })
            .unwrap()
        };
        run(0x1000, 5);
        assert_eq!(cpu.instruction_progress(), Some(5));
        assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 5) }, 6 << 8);
        assert!(
            cpu.read_virtual(0x1ffc, Access::Write, &mut [0; 8])
                .is_err()
        );
        assert_eq!(cpu.read_virtual(0x2000, Access::Read, &mut [0; 4]), Ok(()));
        assert_eq!(cpu.read_virtual(0x2020, Access::Write, &mut [0; 4]), Ok(()));

        let snapshot = cpu.snapshot(None).unwrap();
        cpu.coprocessor(cp15(6, 1, 2), Some(0)).unwrap();
        assert_eq!(cpu.read_virtual(0x2000, Access::Write, &mut [0; 4]), Ok(()));
        let imported = cpu.import_snapshot(&snapshot.export().unwrap()).unwrap();
        cpu.restore(imported.as_ref()).unwrap();
        cpu.set_loop_window(true).unwrap();
        assert!(matches!(run(0x1014, 2), Exit::Stopped));
        assert_eq!(
            cpu.coprocessor(cp15(5, 0, 0), None).unwrap(),
            (1 << 11) | 0x0d
        );
        assert_eq!(cpu.coprocessor(cp15(6, 0, 0), None).unwrap(), 0x2000);
        assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 15) }, 0x10);
        let mut bytes = [1; 4];
        cpu.read_memory(0x2000, &mut bytes).unwrap();
        assert_eq!(bytes, [0; 4]);
    }

    #[test]
    fn moving_atcm_preserves_private_code_and_reveals_the_underlying_ram() {
        let cpu = Core::new_rprofile(
            Config {
                cp14_identity: 0x4321,
                tcm: tcm::Options {
                    atcm: tcm::BankOptions {
                        bytes: 4096,
                        reset: 0x2000,
                    },
                    ..Default::default()
                },
                ..Default::default()
            },
            Default::default(),
        )
        .unwrap();
        cpu.set_armv7a_owner_exclusives(true).unwrap();
        cpu.map_zeroed(0, 0x4000, 7).unwrap();
        cpu.write_memory(0x2000, &0x12345678u32.to_le_bytes())
            .unwrap();
        cpu.write_memory(0x1000, &0xee09_0f31u32.to_le_bytes())
            .unwrap(); // MCR ATCM.
        cpu.write_memory(0x1004, &0xee12_2e10u32.to_le_bytes())
            .unwrap(); // MRC CP14 identity.
        let run = |begin, count| {
            cpu.set_loop_window(true).unwrap();
            cpu.run(Run {
                begin,
                until: None,
                watchdog_us: 0,
                instructions: Some(count),
            })
            .unwrap();
        };
        let remap = |address: u32| {
            cpu.write_register(arm::CORE[0], &address.to_le_bytes())
                .unwrap();
            run(0x1000, 2);
        };
        remap(0x2001);
        assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 2) }, 0x4321);
        cpu.write_memory(0x2000, &0xe3a0_3007u32.to_le_bytes())
            .unwrap(); // mov r3, #7
        let saved = cpu.snapshot(None).unwrap().export().unwrap();
        remap(0x3001);
        run(0x3000, 1);
        assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 3) }, 7);
        let mut bytes = [0; 4];
        cpu.read_memory(0x2000, &mut bytes).unwrap();
        assert_eq!(u32::from_le_bytes(bytes), 0x12345678);
        cpu.write_memory(0x3000, &0xe3a0_3009u32.to_le_bytes())
            .unwrap(); // mov r3, #9
        let imported = cpu.import_snapshot(&saved).unwrap();
        cpu.restore(imported.as_ref()).unwrap();
        run(0x2000, 1);
        assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 3) }, 7);
    }

    #[test]
    fn switching_mpu_permissions_disables_cached_writes_until_restored() {
        let cpu = Core::new(Model::CortexR5F).unwrap();
        cpu.map_zeroed(0, 0x4000, 7).unwrap();
        cpu.coprocessor(cp15(6, 1, 0), Some(0x2000)).unwrap();
        cpu.coprocessor(cp15(6, 1, 2), Some(0x17)).unwrap();
        cpu.coprocessor(cp15(1, 0, 0), Some((1 << 17) | 1)).unwrap();
        cpu.write_register(arm::CORE[1], &0x2000u32.to_le_bytes())
            .unwrap();
        for (index, word) in [0xe280_0001u32, 0xe581_0000, 0xeaff_fffc]
            .into_iter()
            .enumerate()
        {
            cpu.write_memory(0x1000 + index as u64 * 4, &word.to_le_bytes())
                .unwrap();
        }
        let run = |ap: u64| {
            cpu.coprocessor(cp15(6, 1, 4), Some(ap << 8)).unwrap();
            cpu.set_loop_window(true).unwrap();
            cpu.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(12),
            })
            .unwrap();
            let mut value = [0; 4];
            cpu.read_memory(0x2000, &mut value).unwrap();
            u32::from_le_bytes(value)
        };
        assert_eq!(run(3), 4);
        assert_eq!(run(6), 4);
        assert_eq!(cpu.coprocessor(cp15(5, 0, 0), None).unwrap(), 0x80d);
        assert_eq!(run(3), 9);
        if cfg!(target_arch = "aarch64") {
            assert_eq!(cpu.shared.contexts.borrow().len(), 2);
        }
    }

    #[test]
    fn pmu_reads_use_the_guest_clock_at_the_instruction_boundary() {
        use fujimod_emulator_cpu::timeline::Ratio;
        let cpu = Core::new(Model::CortexR5F).unwrap();
        cpu.map_zeroed(0, 4096, 7).unwrap();
        cpu.set_guest_clock(Clock {
            now: 100,
            phase: 0,
            ratio: Ratio::new(1, 2).unwrap(),
        })
        .unwrap();
        cpu.write_register(arm::CORE[0], &1u32.to_le_bytes())
            .unwrap();
        cpu.write_register(arm::CORE[1], &0x8000_0000u32.to_le_bytes())
            .unwrap();
        for (index, word) in [
            0xee09_0f1cu32, // mcr p15, 0, r0, c9, c12, 0 (PMCR)
            0xee09_1f3c,    // mcr p15, 0, r1, c9, c12, 1 (PMCNTENSET)
            0xe1a0_0000,    // mov r0, r0
            0xee19_2f1d,    // mrc p15, 0, r2, c9, c13, 0 (PMCCNTR)
        ]
        .into_iter()
        .enumerate()
        {
            cpu.write_memory(index as u64 * 4, &word.to_le_bytes())
                .unwrap();
        }
        cpu.set_loop_window(true).unwrap();
        cpu.run(Run {
            begin: 0,
            until: None,
            watchdog_us: 0,
            instructions: Some(4),
        })
        .unwrap();
        assert_eq!(cpu.instruction_progress(), Some(4));
        assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 2) }, 4);
    }

    #[test]
    fn an_rprofile_store_through_another_alias_breaks_the_reservation() {
        use fujimod_emulator_cpu::{exclusive, memory::Backing};
        let monitors = exclusive::Shared::default();
        let backing = Backing::aligned_zeros(4096, 4096).unwrap();
        let cores = [
            Core::new(Model::CortexR5F).unwrap(),
            Core::new(Model::CortexR5F).unwrap(),
        ];
        for (index, cpu) in cores.iter().enumerate() {
            cpu.set_armv7a_owner_exclusives(true).unwrap();
            let owner = monitors.lock().unwrap().register(4).unwrap();
            cpu.set_armv7a_exclusive_context(monitors.clone(), owner);
            cpu.map_zeroed(0x1000, 4096, 7).unwrap();
            let alias = 0x2000 + 4096 * index as u64;
            unsafe {
                cpu.map_physical(
                    alias,
                    0x4000,
                    4096,
                    7,
                    NonNull::new(backing.as_ptr()).unwrap(),
                )
                .unwrap();
            }
            cpu.write_register(arm::CORE[2], &(alias as u32).to_le_bytes())
                .unwrap();
        }
        let source =
            |core: usize, pc, word: u32| cores[core].write_memory(pc, &word.to_le_bytes()).unwrap();
        source(0, 0x1000, 0xe192_0f9f); // ldrex r0, [r2]
        source(0, 0x1004, 0xe182_4f90); // strex r4, r0, [r2]
        source(1, 0x1000, 0xe582_0000); // str r0, [r2], same value
        let run = |cpu: &Core, begin| {
            cpu.set_loop_window(true).unwrap();
            cpu.run(Run {
                begin,
                until: None,
                watchdog_us: 0,
                instructions: Some(1),
            })
            .unwrap();
        };
        run(&cores[0], 0x1000);
        assert!(monitors.lock().unwrap().active());
        run(&cores[1], 0x1000);
        assert!(!monitors.lock().unwrap().active());
        run(&cores[0], 0x1004);
        assert_eq!(unsafe { ffi::dynarmic_get_reg(cores[0].inst, 4) }, 1);
    }

    /// One exclusive in ARM or Thumb state on a core whose MPU allows
    /// privileged code everything outside three regions: 0x2000 is read-only,
    /// 0x3000 allows no access and 0x4000 allows privileged access only.
    struct MpuGuest {
        cpu: Core,
        monitors: fujimod_emulator_cpu::exclusive::Shared,
        thumb: bool,
    }

    impl MpuGuest {
        const LOAD: usize = 0;
        const STORE: usize = 1;
        const LOAD_PAIR: usize = 2;
        const STORE_PAIR: usize = 3;
        const LOAD_OFFSET: usize = 4;
        const RETURN: usize = 5;
        const STORE_RETURN: usize = 6;

        fn new(thumb: bool) -> Self {
            let cpu = Core::new(Model::CortexR5F).unwrap();
            let monitors = fujimod_emulator_cpu::exclusive::Shared::default();
            let owner = monitors.lock().unwrap().register(4).unwrap();
            cpu.set_armv7a_owner_exclusives(true).unwrap();
            cpu.set_armv7a_exclusive_context(monitors.clone(), owner);
            cpu.map_zeroed(0, 0x6000, 7).unwrap();
            // Region 0 opens the code page and the page at 0x5000 to user mode.
            for (region, base, size, permissions) in [
                (0, 0, 0x1d, 3),
                (1, 0x2000, 0x17, 6),
                (2, 0x3000, 0x17, 0),
                (3, 0x4000, 0x17, 1),
            ] {
                cpu.coprocessor(cp15(6, 2, 0), Some(region)).unwrap();
                cpu.coprocessor(cp15(6, 1, 0), Some(base)).unwrap();
                cpu.coprocessor(cp15(6, 1, 2), Some(size)).unwrap();
                cpu.coprocessor(cp15(6, 1, 4), Some(permissions << 8))
                    .unwrap();
            }
            cpu.coprocessor(cp15(1, 0, 0), Some(1)).unwrap();
            let code: [u32; 7] = if thumb {
                [
                    0x0f00_e851, // ldrex r0, [r1]
                    0x2300_e841, // strex r3, r2, [r1]
                    0x677f_e8d1, // ldrexd r6, r7, [r1]
                    0x6773_e8c1, // strexd r3, r6, r7, [r1]
                    0x0f02_e851, // ldrex r0, [r1, #8]
                    0xc000_e9b1, // rfeia r1!
                    0xc013_e9ad, // srsia sp!, #0x13
                ]
            } else {
                [
                    0xe191_0f9f, // ldrex r0, [r1]
                    0xe181_3f92, // strex r3, r2, [r1]
                    0xe1b1_6f9f, // ldrexd r6, r7, [r1]
                    0xe1a1_3f96, // strexd r3, r6, r7, [r1]
                    0xe191_0f9f, // no offset form in ARM state
                    0xf8b1_0a00, // rfeia r1!
                    0xf8ed_0513, // srsia sp!, #0x13
                ]
            };
            for (index, word) in code.into_iter().enumerate() {
                cpu.write_memory(0x1000 + index as u64 * 4, &word.to_le_bytes())
                    .unwrap();
            }
            for page in 2..6u32 {
                let words = [page << 8, page << 8 | 1, page << 8 | 2];
                let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
                cpu.write_memory(u64::from(page) << 12, &bytes).unwrap();
            }
            Self {
                cpu,
                monitors,
                thumb,
            }
        }

        fn set(&self, register: usize, value: u32) {
            self.cpu
                .write_register(arm::CORE[register], &value.to_le_bytes())
                .unwrap();
        }

        fn get(&self, register: usize) -> u32 {
            unsafe { ffi::dynarmic_get_reg(self.cpu.inst, register as u32) }
        }

        fn word(&self, address: u64) -> u32 {
            let mut bytes = [0; 4];
            self.cpu.read_memory(address, &mut bytes).unwrap();
            u32::from_le_bytes(bytes)
        }

        /// Run one of the instructions above in `mode` with r1 at `address`.
        fn run(&self, instruction: usize, address: u32, mode: u32) {
            self.set(1, address);
            self.set(3, 0xdead);
            let cpsr = mode | if self.thumb { 0x20 } else { 0 };
            self.cpu
                .write_register(arm::CPSR, &cpsr.to_le_bytes())
                .unwrap();
            self.cpu.set_loop_window(true).unwrap();
            self.cpu
                .run(Run {
                    begin: 0x1000 + instruction as u64 * 4 + u64::from(self.thumb),
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(1),
                })
                .unwrap();
        }

        /// The last instruction entered the data abort handler with this
        /// fault, and the local reservation is gone.
        fn assert_aborted(&self, instruction: usize, address: u32, status: u64) {
            let cpu = &self.cpu;
            assert_eq!(cpu.coprocessor(cp15(5, 0, 0), None).unwrap(), status);
            assert_eq!(
                cpu.coprocessor(cp15(6, 0, 0), None).unwrap(),
                u64::from(address)
            );
            assert_eq!(self.get(15), 0x10);
            assert_eq!(self.get(14), 0x1000 + instruction as u32 * 4 + 8);
            assert_eq!(cpu.cpsr() & 0x3f, 0x17);
            assert_eq!(cpu.exception_entries.get().data_abort, 1);
            assert!(!self.monitors.lock().unwrap().active());
        }
    }

    #[test]
    fn exclusives_run_where_the_mpu_allows_them_in_arm_and_thumb_state() {
        for thumb in [false, true] {
            let core = MpuGuest::new(thumb);
            for (mode, address) in [(0x13, 0x4000), (0x10, 0x5000)] {
                core.set(2, 0x55);
                core.run(MpuGuest::LOAD, address, mode);
                assert_eq!(core.get(0), address >> 4, "thumb {thumb} mode {mode:#x}");
                assert_eq!(core.get(15), 0x1004);
                core.run(MpuGuest::STORE, address, mode);
                assert_eq!((core.get(3), core.word(address.into())), (0, 0x55));
                // The first store consumed the reservation.
                core.set(2, 0x66);
                core.run(MpuGuest::STORE, address, mode);
                assert_eq!((core.get(3), core.word(address.into())), (1, 0x55));

                core.run(MpuGuest::LOAD_PAIR, address, mode);
                assert_eq!((core.get(6), core.get(7)), (0x55, address >> 4 | 1));
                core.set(6, 0x77);
                core.set(7, 0x88);
                core.run(MpuGuest::STORE_PAIR, address, mode);
                assert_eq!(core.get(3), 0);
                assert_eq!(core.word(address.into()), 0x77);
                assert_eq!(core.word(u64::from(address) + 4), 0x88);
            }
            // A read-only region still allows the load.
            core.run(MpuGuest::LOAD, 0x2000, 0x13);
            assert_eq!(core.get(0), 0x200);
            assert_eq!(core.cpu.exception_entries.get().data_abort, 0);
        }
    }

    #[test]
    fn exclusives_the_mpu_denies_enter_the_guest_data_abort() {
        const READ: u64 = 0x0d;
        const WRITE: u64 = 0x80d;
        for thumb in [false, true] {
            for (instruction, address, mode, status) in [
                (MpuGuest::LOAD, 0x3000, 0x13, READ),
                (MpuGuest::LOAD_PAIR, 0x3000, 0x13, READ),
                (MpuGuest::LOAD, 0x4000, 0x10, READ),
                (MpuGuest::STORE, 0x2000, 0x13, WRITE),
                (MpuGuest::STORE_PAIR, 0x2000, 0x13, WRITE),
                (MpuGuest::STORE, 0x4000, 0x10, WRITE),
            ] {
                let core = MpuGuest::new(thumb);
                // A live reservation, which the abort has to clear.
                core.run(MpuGuest::LOAD, 0x5000, 0x13);
                assert!(core.monitors.lock().unwrap().active());
                let reads = [core.get(0), core.get(6), core.get(7)];
                let before = [core.word(address.into()), core.word(address as u64 + 4)];
                core.set(2, 0x55);
                core.run(instruction, address, mode);
                core.assert_aborted(instruction, address, status);
                assert_eq!([core.get(0), core.get(6), core.get(7)], reads);
                assert_eq!(core.get(3), 0xdead);
                assert_eq!(
                    [core.word(address.into()), core.word(address as u64 + 4)],
                    before
                );
            }
        }
        // The fault address includes the Thumb immediate offset.
        let core = MpuGuest::new(true);
        core.run(MpuGuest::LOAD_OFFSET, 0x2ff8, 0x13);
        core.assert_aborted(MpuGuest::LOAD_OFFSET, 0x3000, READ);
    }

    #[test]
    fn a_background_fault_of_an_exclusive_reports_its_own_status() {
        for thumb in [false, true] {
            let core = MpuGuest::new(thumb);
            core.cpu.coprocessor(cp15(6, 2, 0), Some(3)).unwrap();
            core.cpu.coprocessor(cp15(6, 1, 2), Some(0)).unwrap();
            core.cpu.coprocessor(cp15(6, 2, 0), Some(0)).unwrap();
            // Region 0 now ends at 0x4000, and the background is off.
            core.cpu.coprocessor(cp15(6, 1, 2), Some(0x1b)).unwrap();
            core.run(MpuGuest::LOAD, 0x4000, 0x13);
            core.assert_aborted(MpuGuest::LOAD, 0x4000, 0);
        }
    }

    #[test]
    fn return_state_the_mpu_denies_enters_the_guest_data_abort() {
        for thumb in [false, true] {
            // The first word denied, then only the second one.
            for (base, address) in [(0x3000, 0x3000), (0x2ffc, 0x3000)] {
                let core = MpuGuest::new(thumb);
                core.run(MpuGuest::RETURN, base, 0x13);
                core.assert_aborted(MpuGuest::RETURN, address, 0x0d);
                assert_eq!(core.get(1), base);
            }
            for (base, address) in [(0x2000, 0x2000), (0x1ffc, 0x2000)] {
                let core = MpuGuest::new(thumb);
                core.cpu.set_cpsr(0x13).unwrap();
                core.set(13, base);
                core.cpu.set_spsr(0x6000_0010).unwrap();
                let before = [core.word(base.into()), core.word(0x2000)];
                core.run(MpuGuest::STORE_RETURN, 0, 0x13);
                core.assert_aborted(MpuGuest::STORE_RETURN, address, 0x80d);
                assert_eq!([core.word(base.into()), core.word(0x2000)], before);
                core.cpu.set_cpsr(0x13).unwrap();
                assert_eq!(core.get(13), base);
            }
        }
    }

    #[test]
    fn a_batch_returns_to_a_thumb_it_block_with_rfe() {
        let core = MpuGuest::new(false);
        for (address, word) in [
            (0x1100u64, 0xe280_0001u32), // add r0, r0, #1
            (0x1104, 0xe280_0001),       // add r0, r0, #1
            (0x1108, 0xf8b1_0a00),       // rfeia r1!
            (0x1200, 0x3010_3001),       // addne r0, #1; addeq r0, #16
            (0x5000, 0x1200),
            (0x5004, 0x4000_1433), // Z, Supervisor, Thumb, ITE NE pending
        ] {
            core.cpu.write_memory(address, &word.to_le_bytes()).unwrap();
        }
        core.cpu.set_cpsr(0x13).unwrap();
        core.set(0, 0);
        core.set(1, 0x5000);
        core.cpu.set_loop_window(true).unwrap();
        core.cpu
            .run(Run {
                begin: 0x1100,
                until: None,
                watchdog_us: 0,
                instructions: Some(5),
            })
            .unwrap();
        // Two ARM adds, then only the EQ half of the block.
        assert_eq!((core.get(0), core.get(1)), (18, 0x5008));
        assert_eq!((core.get(15), core.cpu.cpsr()), (0x1204, 0x4000_0033));
    }

    #[test]
    fn physical_replacement_refuses_to_split_ram_dynarmic_allocated() {
        // Splitting it would leave pieces that point into one allocation,
        // freed whole when any piece at its base is unmapped.
        use fujimod_emulator_cpu::memory::Backing;
        let replacement = Backing::aligned_zeros(4096, 4096).unwrap();
        let cpu = Core::new_rprofile(Config::default(), Default::default()).unwrap();
        cpu.map_zeroed(0, 0x4000, 7).unwrap();
        cpu.write_memory(0x2000, &[2]).unwrap();
        let error = unsafe {
            cpu.replace_physical(
                0x1000,
                0x1000,
                replacement.len(),
                7,
                NonNull::new(replacement.as_ptr()).unwrap(),
            )
        }
        .unwrap_err();
        assert!(error.contains("allocated"), "{error}");
        // The allocated RAM is untouched and still one mapping.
        let mut byte = [0];
        cpu.read_memory(0x2000, &mut byte).unwrap();
        assert_eq!(byte, [2]);
        cpu.unmap(0, 0x4000).unwrap();
    }

    #[test]
    fn physical_decoder_replaces_the_underlay_of_private_tcm() {
        use fujimod_emulator_cpu::memory::Backing;
        let original = Backing::aligned_zeros(0x3000, 4096).unwrap();
        let replacement = Backing::aligned_zeros(4096, 4096).unwrap();
        let cpu = Core::new_rprofile(
            Config {
                tcm: tcm::Options {
                    atcm: tcm::BankOptions {
                        bytes: 4096,
                        reset: 0x2001,
                    },
                    ..Default::default()
                },
                ..Default::default()
            },
            Default::default(),
        )
        .unwrap();
        unsafe {
            cpu.map_physical(
                0x1000,
                0x8000,
                original.len(),
                7,
                NonNull::new(original.as_ptr()).unwrap(),
            )
            .unwrap();
            replacement.as_ptr().write(9);
        }
        cpu.write_memory(0x1000, &[1]).unwrap();
        cpu.write_memory(0x2000, &[2]).unwrap();
        cpu.write_memory(0x3000, &[3]).unwrap();
        unsafe {
            cpu.replace_physical(
                0x2000,
                0xb000,
                replacement.len(),
                7,
                NonNull::new(replacement.as_ptr()).unwrap(),
            )
            .unwrap();
        }
        let read = |address| {
            let mut bytes = [0];
            cpu.read_memory(address, &mut bytes).unwrap();
            bytes[0]
        };
        assert_eq!(read(0x2000), 2);
        cpu.coprocessor(cp15(9, 1, 1), Some(0x2000)).unwrap();
        assert_eq!([read(0x1000), read(0x2000), read(0x3000)], [1, 9, 3]);
        assert_eq!(
            cpu.exclusive_address(0x2000, 4, Access::Read).unwrap(),
            0xb000
        );
        assert_eq!(
            cpu.exclusive_address(0x3000, 4, Access::Read).unwrap(),
            0xa000
        );
    }

    #[test]
    fn ram_may_not_overlap_a_mapping_except_an_identical_remap() {
        // Overlapping RAM would shadow part of a mapping, here RAM this
        // processor allocated, as Unicorn and HVF refuse.
        use fujimod_emulator_cpu::memory::Backing;
        let backing = Backing::aligned_zeros(0x2000, 4096).unwrap();
        let pointer = NonNull::new(backing.as_ptr()).unwrap();
        let cpu = Core::new_rprofile(Config::default(), Default::default()).unwrap();
        cpu.map_zeroed(0x10000, 0x2000, 7).unwrap();
        cpu.write_memory(0x11000, &[5]).unwrap();
        // Over the middle, over the start, and over the end of existing RAM.
        for (address, bytes) in [(0x11000, 0x1000), (0xf000, 0x2000), (0x11000, 0x2000)] {
            let error =
                unsafe { cpu.map_physical(address, address, bytes, 7, pointer) }.unwrap_err();
            assert!(error.contains("overlap"), "{error}");
            assert!(
                cpu.map_zeroed(address, bytes, 7)
                    .unwrap_err()
                    .contains("overlap")
            );
        }
        // The allocated RAM still answers for its whole range.
        let mut byte = [0];
        cpu.read_memory(0x11000, &mut byte).unwrap();
        assert_eq!(byte, [5]);
        // Adjacent RAM is not an overlap, and mapping the same backing again
        // in the same place changes nothing.
        unsafe { cpu.map_physical(0x12000, 0x12000, 0x2000, 7, pointer) }.unwrap();
        unsafe { cpu.map_physical(0x12000, 0x12000, 0x2000, 7, pointer) }.unwrap();
    }

    #[test]
    fn the_guest_undefined_handler_can_enable_vfp_and_retry() {
        let cpu = Core::new(Model::CortexR5F).unwrap();
        cpu.map_zeroed(0, 0x4000, 7).unwrap();
        let write_code = |address, words: &[u32]| {
            for (index, word) in words.iter().enumerate() {
                cpu.write_memory(address + index as u64 * 4, &word.to_le_bytes())
                    .unwrap();
            }
        };
        // VPUSH, observe the stack, VPOP, WFI. The handler enables CP10/11
        // and FPEXC before returning to the faulting instruction.
        write_code(0x1000, &[0xed2d8b04, 0xe1a0a00d, 0xecbd8b04, 0xe320f003]);
        write_code(
            4,
            &[
                0xe14f4000, 0xe1a0500e, 0xe3a0360f, 0xee013f50, 0xe3a03101, 0xeee83a10, 0xe2888001,
                0xe25ef004,
            ],
        );
        cpu.write_register(arm::CORE[13], &0x3000u32.to_le_bytes())
            .unwrap();
        let reg = |index| unsafe { ffi::dynarmic_get_reg(cpu.inst, index) };
        let mut begin = 0x1000;
        let mut entered = 0;
        for _ in 0..16 {
            cpu.set_loop_window(true).unwrap();
            let exit = cpu
                .run(Run {
                    begin,
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(100),
                })
                .unwrap();
            entered += cpu.instruction_progress().unwrap();
            begin = u64::from(reg(15));
            if matches!(exit, Exit::Hint(_)) {
                break;
            }
        }
        assert_eq!(
            [reg(5), reg(8), reg(10), reg(13), reg(15)],
            [0x1004, 1, 0x2ff0, 0x3000, 0x1010]
        );
        assert_eq!(cpu.exception_entries().unwrap().undefined, 1);
        assert_eq!(entered, 13);
    }

    /// Thumb code at 0x1000 whose VPUSH finds the unit disabled, run to its
    /// WFI. The ARM handler at the undefined vector enables CP10/11 and FPEXC
    /// and returns to LR minus `back`. Returns r0, the saved status, LR_und,
    /// the handler's entries, SP inside the push, and the final PC.
    fn thumb_disabled_vfp(code: &[u16], back: u32) -> ([u32; 6], u64) {
        let cpu = Core::new(Model::CortexR5F).unwrap();
        cpu.map_zeroed(0, 0x4000, 7).unwrap();
        for (index, half) in code.iter().enumerate() {
            cpu.write_memory(0x1000 + index as u64 * 2, &half.to_le_bytes())
                .unwrap();
        }
        // mrs r4, spsr; mov r5, lr; mov r3, #0xf00000; mcr p15, 0, r3, c1, c0, 2;
        // mov r3, #0x40000000; vmsr fpexc, r3; add r8, r8, #1; subs pc, lr, #back
        let handler = [
            0xe14f4000,
            0xe1a0500e,
            0xe3a0360f,
            0xee013f50,
            0xe3a03101,
            0xeee83a10,
            0xe2888001,
            0xe25ef000 | back,
        ];
        for (index, word) in handler.iter().enumerate() {
            cpu.write_memory(4 + index as u64 * 4, &word.to_le_bytes())
                .unwrap();
        }
        cpu.write_register(arm::CPSR, &0x73u32.to_le_bytes())
            .unwrap();
        cpu.write_register(arm::CORE[13], &0x3000u32.to_le_bytes())
            .unwrap();
        let reg = |index| unsafe { ffi::dynarmic_get_reg(cpu.inst, index) };
        let mut begin = 0x1000;
        for _ in 0..16 {
            cpu.set_loop_window(true).unwrap();
            let exit = cpu
                .run(Run {
                    begin,
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(100),
                })
                .unwrap();
            begin = u64::from(reg(15));
            if matches!(exit, Exit::Hint(_)) {
                break;
            }
        }
        (
            [reg(0), reg(4), reg(5), reg(8), reg(10), reg(15)],
            cpu.exception_entries().unwrap().undefined,
        )
    }

    // adds r0, #1; vpush {d8-d9}; mov r10, sp; vpop {d8-d9}; wfi
    const THUMB_VPUSH: [u16; 7] = [0x3001, 0xed2d, 0x8b04, 0x46ea, 0xecbd, 0x8b04, 0xbf30];

    #[test]
    fn a_thumb_instruction_takes_the_disabled_vfp_exception() {
        // LR_und is the instruction plus 2, and the saved status keeps T.
        assert_eq!(
            thumb_disabled_vfp(&THUMB_VPUSH, 2),
            ([1, 0x73, 0x1004, 1, 0x2ff0, 0x100e], 1)
        );
    }

    #[test]
    fn a_handler_that_returns_four_back_reruns_the_thumb_instruction_before() {
        // The ARM-state return address is two bytes early in Thumb state: the
        // 16-bit ADDS before the VPUSH runs a second time.
        assert_eq!(
            thumb_disabled_vfp(&THUMB_VPUSH, 4),
            ([2, 0x73, 0x1004, 1, 0x2ff0, 0x100e], 1)
        );
    }

    #[test]
    fn a_thumb_it_block_keeps_its_state_across_the_disabled_vfp_exception() {
        // cmp r0, r0; it eq; vpusheq {d8-d9}; mov r10, sp; vpop {d8-d9}; wfi.
        // The saved status holds Z, C, T and the IT state of the one instruction.
        let taken = [
            0x4280, 0xbf08, 0xed2d, 0x8b04, 0x46ea, 0xecbd, 0x8b04, 0xbf30,
        ];
        assert_eq!(
            thumb_disabled_vfp(&taken, 2),
            ([0, 0x6000_0873, 0x1006, 1, 0x2ff0, 0x1010], 1)
        );
        // cmp r0, r0; it ne; vpushne {d8-d9}; mov r10, sp; wfi: the failed
        // condition does not reach the unit.
        let skipped = [0x4280, 0xbf18, 0xed2d, 0x8b04, 0x46ea, 0xbf30];
        assert_eq!(
            thumb_disabled_vfp(&skipped, 2),
            ([0, 0, 0, 0, 0x3000, 0x100c], 0)
        );
    }
}
