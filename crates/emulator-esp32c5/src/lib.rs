//! Cold-start ESP32-C5 accessory on the Espressif RV32 core model.
//! SPI2 moves one byte per full duplex transaction. Interrupts route from
//! sources through the interrupt matrix and CLIC to the core.
//! No ROM, DMA, flash or continuous chip-select support yet.
#![cfg(not(target_arch = "wasm32"))]

pub mod interrupts;

use fujimod_emulator_cpu_unicorn::rv32::{Bus, Cpu, Layout, Lines, Model};
use fujimod_emulator_devices::Cx;
use fujimod_emulator_parts_io::spi::{Endpoint, Shift};
use interrupts::Interrupts;
use std::num::NonZeroU32;

/// soc.h SOC_DIRAM_DRAM_LOW and the 384 KiB of HP SRAM.
pub const SRAM: u32 = 0x4080_0000;
pub const SRAM_BYTES: u32 = 384 * 1024;

// ESP-IDF v5.5.2 components/soc/esp32c5/register/soc/{reg_base,spi_reg}.h
const SPI2: u32 = 0x6008_1000;
const CMD: u32 = 0;
const USER: u32 = 0x10;
const MS_DLEN: u32 = 0x1c;
const INT_CLR: u32 = 0x38;
const INT_RAW: u32 = 0x3c;
const W0: u32 = 0x98;
const SLAVE: u32 = 0xe0;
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

impl Spi2 {
    fn read(&mut self, offset: u32, size: u32) -> Result<u64, String> {
        match (offset, size) {
            (CMD, 4) => Ok(if self.armed { USR } else { 0 }),
            (INT_RAW, 4) => Ok(if self.done { TRANS_DONE } else { 0 }),
            (W0, 4) if !self.armed => Ok(self.data.into()),
            _ => Err(format!("unsupported SPI2 read +{offset:#x} size {size}")),
        }
    }
    fn write(&mut self, offset: u32, size: u32, value: u64) -> Result<(), String> {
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

/// The C5 peripherals behind the core's MMIO windows.
#[derive(Default)]
pub struct Soc {
    spi2: Spi2,
    pub interrupts: Interrupts,
}

const WINDOWS: &[(u32, u32)] = &[
    (interrupts::CLIC, 0x2000),
    (interrupts::INTMTX, 0x1000),
    (SPI2, 0x1000),
    (interrupts::INTPRI, 0x1000),
];

impl Bus for Soc {
    fn read(&mut self, address: u32, size: u32, _lines: &mut Lines) -> Result<u64, String> {
        match address {
            a if (SPI2..SPI2 + 0x1000).contains(&a) => self.spi2.read(a - SPI2, size),
            a if Interrupts::claims(a) => self.interrupts.read(a, size),
            _ => Err(format!("unmodeled ESP32-C5 read {address:#x} size {size}")),
        }
    }
    fn write(&mut self, address: u32, size: u32, value: u64, lines: &mut Lines) -> Result<(), String> {
        match address {
            a if (SPI2..SPI2 + 0x1000).contains(&a) => self.spi2.write(a - SPI2, size, value),
            a if Interrupts::claims(a) => self.interrupts.write(a, size, value, lines),
            _ => Err(format!("unmodeled ESP32-C5 write {address:#x} size {size} value {value:#x}")),
        }
    }
}

/// An ESP32-C5 executing a flat image from the start of HP SRAM.
pub fn core(image: &[u8]) -> Result<Cpu<Soc>, String> {
    Cpu::new(
        Layout {
            model: Model::Esp32c5,
            ram: SRAM,
            bytes: SRAM_BYTES,
            image,
            windows: WINDOWS,
        },
        Soc::default(),
    )
}

/// Runs only up to a requested bus edge. The explicit rate is an instruction
/// budget per host tick, not a claim about hardware cycle timing.
pub struct Accessory {
    cpu: Cpu<Soc>,
    tick: u64,
    rate: NonZeroU32,
}

impl Accessory {
    /// Load a flat RV32 image at the start of HP SRAM.
    pub fn new(
        image: &[u8],
        start: u64,
        instructions_per_tick: NonZeroU32,
    ) -> Result<Self, String> {
        Ok(Self {
            cpu: core(image)?,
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

    fn spi(&mut self) -> &mut Spi2 {
        &mut self.cpu.bus().0.spi2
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
        if !self.spi().armed {
            return Err("C5 SPI2 was not armed at the first clock edge".into());
        }
        Ok(())
    }
    fn transfer(&mut self, _cx: &mut Cx<'_>, shift: Shift, at: u64) -> Result<u16, String> {
        self.validate(shift)?;
        self.run_to(at)?;
        let spi = self.spi();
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
