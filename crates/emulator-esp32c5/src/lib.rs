//! ESP32-C5: Espressif's RV32 core with its ROM, flash, PSRAM and peripherals,
//! run on virtual time. [`Machine`] boots a flash image through the mask ROM;
//! [`Accessory`] runs a small RAM image behind a camera's SPI bus.
#![cfg(not(target_arch = "wasm32"))]

pub mod crypto;
pub mod dma;
mod flash;
pub mod interrupts;
pub mod machine;
mod modem;
pub mod registers;
mod soc;
mod spi2;
pub mod wifi;

use fujimod_emulator_devices::Cx;
use fujimod_emulator_parts_io::spi::{Endpoint, Shift};
use machine::Machine;
use spi2::Spi2;
use std::num::NonZeroU32;

pub use machine::{SRAM, SRAM_BYTES};
pub use soc::Identity;

/// Chip-select behavior supplied by the bus fixture.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Framing {
    /// A separate select pulse for every byte.
    EachByte,
    /// The controller must call Endpoint::end_transfer on deselection.
    ChipSelect,
}

/// Runs only up to a requested bus edge. The explicit rate is an instruction
/// budget per host tick, not a claim about hardware cycle timing.
pub struct Accessory {
    machine: Machine,
    tick: u64,
    rate: NonZeroU32,
    framing: Framing,
}

impl Accessory {
    /// Load a flat RV32 image at the start of HP SRAM.
    pub fn new(
        image: &[u8],
        start: u64,
        instructions_per_tick: NonZeroU32,
        framing: Framing,
    ) -> Result<Self, String> {
        Ok(Self {
            machine: Machine::bare(image)?,
            tick: start,
            rate: instructions_per_tick,
            framing,
        })
    }

    fn run_to(&mut self, at: u64) -> Result<(), String> {
        let ticks = at
            .checked_sub(self.tick)
            .ok_or("C5 clock moved backwards")?;
        let count = ticks
            .checked_mul(self.rate.get().into())
            .ok_or("C5 instruction budget overflow")?;
        self.machine.run_instructions(count)?;
        self.tick = at;
        Ok(())
    }

    fn spi(&mut self) -> &mut Spi2 {
        &mut self.machine.soc().spi2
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
        let reply = self.spi().exchange(shift.word as u8)?;
        if self.framing == Framing::EachByte {
            self.spi().finish()?;
        }
        Ok(reply.into())
    }

    fn end_transfer(&mut self) -> Result<(), String> {
        if self.framing == Framing::ChipSelect {
            self.spi().finish()?;
        }
        Ok(())
    }
}
