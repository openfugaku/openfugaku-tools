//! The C5 machine: memory map, virtual time and the run loop.
use crate::{
    flash::Flash,
    soc::{Identity, MMU_BASE, MMU_PAGE, Soc, WINDOWS},
};
use fujimod_emulator_cpu_unicorn::rv32::{Cpu, EXECUTE, Exit, Layout, Memory, Model, READ, WRITE};

/// soc.h SOC_DIRAM_DRAM_LOW and the 384 KiB of HP SRAM.
pub const SRAM: u32 = 0x4080_0000;
pub const SRAM_BYTES: u32 = 384 * 1024;
const ROM: u32 = 0x4000_0000;
const ROM_BYTES: u32 = 320 * 1024;
const LP_RAM: u32 = 0x5000_0000;
const LP_RAM_BYTES: u32 = 16 * 1024;
/// Longest run between scheduler checks.
const SLICE_NS: u64 = 1_000_000;

/// What the chip boots from.
pub struct Image<'a> {
    /// The 320 KiB mask ROM.
    pub rom: &'a [u8],
    /// Whole flash contents; the length is the chip size.
    pub flash: &'a [u8],
    /// Quad PSRAM bytes, 0 for none.
    pub psram: usize,
}

pub struct Machine {
    cpu: Cpu<Soc>,
}

impl Machine {
    /// Cold boot through the mask ROM.
    pub fn boot(image: &Image<'_>, identity: Identity) -> Result<Self, String> {
        if image.rom.len() != ROM_BYTES as usize {
            return Err(format!(
                "ESP32-C5 ROM must be {ROM_BYTES} bytes, not {}",
                image.rom.len()
            ));
        }
        if !image.flash.len().is_power_of_two() || image.flash.len() < 1 << 20 {
            return Err(format!(
                "flash size {} is not a flash chip",
                image.flash.len()
            ));
        }
        let flash = Memory::new(image.flash.len(), 0xff);
        flash.write(0, image.flash)?;
        let mut machine = Self::with(
            ROM,
            Some(Flash::new(flash, Memory::new(image.psram, 0))),
            identity,
        )?;
        let rom = Memory::new(ROM_BYTES as usize, 0);
        rom.write(0, image.rom)?;
        machine.cpu.map(ROM, &rom, 0, ROM_BYTES, READ | EXECUTE)?;
        let lp = Memory::new(LP_RAM_BYTES as usize, 0);
        machine
            .cpu
            .map(LP_RAM, &lp, 0, LP_RAM_BYTES, READ | WRITE | EXECUTE)?;
        Ok(machine)
    }

    /// A chip without ROM or flash, running a flat image from HP SRAM.
    pub fn bare(image: &[u8]) -> Result<Self, String> {
        if image.is_empty() || image.len() > SRAM_BYTES as usize {
            return Err("RV32 image must fit in HP SRAM".into());
        }
        let machine = Self::with(
            SRAM,
            None,
            Identity {
                mac: [2, 0, 0, 0, 0, 5],
                seed: 1,
            },
        )?;
        let mut machine = machine;
        machine.soc().sram.write(0, image)?;
        Ok(machine)
    }

    fn with(reset: u32, flash: Option<Flash>, identity: Identity) -> Result<Self, String> {
        let sram = Memory::new(SRAM_BYTES as usize, 0);
        let mut cpu = Cpu::new(
            Layout {
                model: Model::Esp32c5,
                reset,
                windows: WINDOWS,
            },
            Soc::new(sram.clone(), flash, identity),
        )?;
        cpu.map(SRAM, &sram, 0, SRAM_BYTES, READ | WRITE | EXECUTE)?;
        Ok(Self { cpu })
    }

    pub fn soc(&mut self) -> &mut Soc {
        self.cpu.bus().0
    }

    pub fn cpu(&mut self) -> &mut Cpu<Soc> {
        &mut self.cpu
    }

    /// Virtual time since power-on.
    pub fn now(&mut self) -> u64 {
        let retired = self.cpu.retired();
        self.soc().clock.at(retired)
    }

    /// Deliver due device events and apply flash mapping changes.
    fn settle(&mut self) -> Result<(), String> {
        let (soc, lines) = self.cpu.bus();
        let now = soc.now(lines);
        soc.advance(now, lines)?;
        for remap in std::mem::take(&mut soc.remaps) {
            let address = MMU_BASE + remap.entry as u32 * MMU_PAGE;
            if self.cpu.is_mapped(address) {
                self.cpu.unmap(address, MMU_PAGE)?;
            }
            let target = self.cpu.bus().0.backing(remap.value);
            if let Some((memory, offset, writable)) = target {
                let memory = memory.clone();
                let permissions = READ | EXECUTE | if writable { WRITE } else { 0 };
                self.cpu
                    .map(address, &memory, offset, MMU_PAGE, permissions)?;
            }
        }
        Ok(())
    }

    /// Run the guest and its devices to virtual time `until`.
    pub fn run_until(&mut self, until: u64) -> Result<(), String> {
        let (mut last, mut stuck) = ((0, 0), 0);
        loop {
            self.settle()?;
            let retired = self.cpu.retired();
            let soc = self.cpu.bus().0;
            let now = soc.clock.at(retired);
            stuck = if last == (retired, now) { stuck + 1 } else { 0 };
            last = (retired, now);
            if stuck > 1000 {
                return Err(format!(
                    "no progress at {now} ns: next event {}, interrupts pending {}",
                    soc.deadline,
                    soc.interrupts.pending()
                ));
            }
            if now >= until {
                return Ok(());
            }
            let next = until.min(soc.deadline).min(now + SLICE_NS);
            let limit = soc.clock.retired_at(next).max(retired + 1);
            if self.cpu.run_until(limit)? == Exit::Halted {
                let retired = self.cpu.retired();
                let soc = self.cpu.bus().0;
                // Waiting costs time, not instructions: go to the next event.
                if !soc.interrupts.pending() {
                    let now = soc.clock.at(retired);
                    let wake = until.min(soc.deadline).max(now);
                    soc.clock.anchor(retired, wake);
                }
            }
        }
    }

    /// Run a bare image for `count` retired instructions.
    pub fn run_instructions(&mut self, count: u64) -> Result<(), String> {
        let limit = self
            .cpu
            .retired()
            .checked_add(count)
            .ok_or("RV32 instruction deadline overflow")?;
        while self.cpu.retired() < limit {
            self.settle()?;
            if self.cpu.run_until_exact(limit)? == Exit::Halted {
                return Err("a bare image must not wait for interrupts".into());
            }
        }
        Ok(())
    }
}
