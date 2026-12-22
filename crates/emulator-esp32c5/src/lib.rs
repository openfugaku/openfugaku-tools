//! Cold-start ESP32-C5 RAM execution. A byte is one full duplex transaction.
//! No ROM, interrupts, DMA, flash or continuous chip-select support.
#![cfg(not(target_arch = "wasm32"))]

use fujimod_emulator_cpu_unicorn::rv32::{Cpu, Registers};
use fujimod_emulator_devices::Cx;
use fujimod_emulator_parts_io::spi::{Endpoint, Shift};
use std::num::NonZeroU32;

// ESP-IDF v5.5.2 components/soc/esp32c5/register/soc/{reg_base,spi_reg}.h
const SPI2: u32 = 0x6008_1000;
const CMD: u64 = 0;
const USER: u64 = 0x10;
const MS_DLEN: u64 = 0x1c;
const INT_CLR: u64 = 0x38;
const INT_RAW: u64 = 0x3c;
const W0: u64 = 0x98;
const SLAVE: u64 = 0xe0;
const USR: u64 = 1 << 24;
const FULL_DUPLEX: u64 = (1 << 28) | (1 << 27) | 1;
const SLAVE_MODE: u64 = 1 << 26;
const TRANS_DONE: u64 = 1 << 12;

#[derive(Default)]
struct Spi2 {
    slave: bool,
    duplex: bool,
    byte: bool,
    armed: bool,
    done: bool,
    data: u32,
}

impl Registers for Spi2 {
    fn read(&mut self, offset: u64, size: u32) -> Result<u64, String> {
        match (offset, size) {
            (CMD, 4) => Ok(if self.armed { USR } else { 0 }),
            (INT_RAW, 4) => Ok(if self.done { TRANS_DONE } else { 0 }),
            (W0, 4) if !self.armed => Ok(self.data.into()),
            _ => Err(format!("unsupported SPI2 read +{offset:#x} size {size}")),
        }
    }
    fn write(&mut self, offset: u64, size: u32, value: u64) -> Result<(), String> {
        match (offset, size, value, self.armed) {
            (SLAVE, 4, SLAVE_MODE, false) => self.slave = true,
            (USER, 4, FULL_DUPLEX, false) => self.duplex = true,
            (MS_DLEN, 4, 7, false) => self.byte = true,
            (W0, 4, _, false) => self.data = value as u32,
            (INT_CLR, 4, TRANS_DONE, _) => self.done = false,
            (CMD, 4, USR, false) if self.slave && self.duplex && self.byte => self.armed = true,
            _ => {
                return Err(format!(
                    "unsupported SPI2 write +{offset:#x} size {size} value {value:#x} armed={}",
                    self.armed
                ));
            }
        }
        Ok(())
    }
}

/// Runs only up to a requested bus edge. The explicit rate is an instruction
/// budget per host tick, not a claim about hardware cycle timing.
pub struct Accessory {
    cpu: Cpu<Spi2>,
    tick: u64,
    rate: NonZeroU32,
}

impl Accessory {
    /// Load a flat RV32 image at the start of a 4 KiB SRAM window.
    pub fn new(
        image: &[u8],
        start: u64,
        instructions_per_tick: NonZeroU32,
    ) -> Result<Self, String> {
        Ok(Self {
            cpu: Cpu::new(0x4080_0000, 4096, image, SPI2, Spi2::default())?,
            tick: start,
            rate: instructions_per_tick,
        })
    }

    fn run_to(&mut self, at: u64) -> Result<(), String> {
        let ticks = at
            .checked_sub(self.tick)
            .ok_or("C5 clock moved backwards")?;
        let count = ticks
            .checked_mul(self.rate.get().into())
            .and_then(|n| usize::try_from(n).ok())
            .ok_or("C5 instruction budget overflow")?;
        self.cpu.run(count)?;
        self.tick = at;
        Ok(())
    }
}

impl Endpoint for Accessory {
    fn validate(&self, shift: Shift) -> Result<(), String> {
        if shift.bits != 8 || !shift.receive || shift.word > 255 {
            return Err("C5 SPI2 requires a full duplex byte".into());
        }
        Ok(())
    }
    fn advance(&mut self, _cx: &mut Cx<'_>, at: u64) -> Result<(), String> {
        self.run_to(at)?;
        if !self.cpu.registers().armed {
            return Err("C5 SPI2 was not armed at the first clock edge".into());
        }
        Ok(())
    }
    fn transfer(&mut self, _cx: &mut Cx<'_>, shift: Shift, at: u64) -> Result<u16, String> {
        self.validate(shift)?;
        self.run_to(at)?;
        let spi = self.cpu.registers();
        if !spi.armed {
            return Err("C5 SPI2 transaction was not armed".into());
        }
        let reply = spi.data as u8;
        spi.data = shift.word.into();
        spi.armed = false;
        spi.done = true;
        Ok(reply.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clic_vector_setup_is_not_silently_accepted() {
        // ESP-IDF v5.5.2 components/esp_system/port/cpu_start.c sets the
        // vector table via riscv/include/esp_private/interrupt_clic.h.
        // Replace this boundary test with interrupt delivery when supported.
        let image: Vec<_> = [
            0x408002b7_u32, // lui t0,0x40800
            0x30729073,     // csrw mtvt,t0
            0x00000013,     // nop
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
        let mut cpu = Cpu::new(0x4080_0000, 4096, &image, SPI2, Spi2::default()).unwrap();
        cpu.run(1).unwrap();
        let fault = cpu.run(1).unwrap_err();
        assert!(fault.contains("UC_ERR_EXCEPTION"), "{fault}");
        assert_eq!(cpu.run(1).unwrap_err(), fault);
    }
}
