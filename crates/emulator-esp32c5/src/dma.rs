//! The AHB DMA controller: three transmit and three receive channels that
//! walk linked descriptors in memory. Peripherals pull and push whole
//! transfers. Layout: ahb_dma_reg.h; descriptor: gdma_ll.h, hal/dma_types.h.
use crate::{
    flash::Flash,
    registers::Registers,
    soc::{MMU_BASE, MMU_ENTRIES, MMU_PAGE, MMU_PSRAM, MMU_VALID},
};
use fujimod_emulator_cpu_unicorn::rv32::Memory;

pub const DMA: u32 = 0x6008_0000;
/// gdma_channel.h SOC_GDMA_TRIG_PERIPH_*.
pub const AES: u32 = 6;
pub const SHA: u32 = 7;
const CHANNELS: usize = 3;
const SRAM: u32 = crate::machine::SRAM;

const OWNER_DMA: u32 = 1 << 31;
const EOF: u32 = 1 << 30;

/// The memory a bus master sees.
pub struct Space<'a> {
    pub sram: &'a Memory,
    pub flash: Option<&'a Flash>,
    pub mmu: &'a [u32; MMU_ENTRIES],
}

impl Space<'_> {
    /// Memory behind `address`, its offset there and the contiguous bytes left.
    fn locate(&self, address: u32) -> Result<(&Memory, usize, usize), String> {
        let offset = address.wrapping_sub(SRAM) as usize;
        if offset < self.sram.len() {
            return Ok((self.sram, offset, self.sram.len() - offset));
        }
        let offset = address.wrapping_sub(MMU_BASE);
        let entry = self
            .mmu
            .get((offset / MMU_PAGE) as usize)
            .copied()
            .unwrap_or(0);
        let flash = self.flash.filter(|_| entry & MMU_VALID != 0);
        let flash = flash.ok_or_else(|| format!("DMA address {address:#x} is not memory"))?;
        let memory = if entry & MMU_PSRAM != 0 {
            &flash.psram
        } else {
            &flash.memory
        };
        let inside = offset % MMU_PAGE;
        let start = (entry & 0x1ff) * MMU_PAGE + inside;
        Ok((memory, start as usize, (MMU_PAGE - inside) as usize))
    }

    pub fn read(&self, mut address: u32, mut into: &mut [u8]) -> Result<(), String> {
        while !into.is_empty() {
            let (memory, offset, left) = self.locate(address)?;
            let count = left.min(into.len());
            let (now, rest) = into.split_at_mut(count);
            memory.read(offset, now)?;
            address += count as u32;
            into = rest;
        }
        Ok(())
    }

    pub fn write(&self, mut address: u32, mut from: &[u8]) -> Result<(), String> {
        while !from.is_empty() {
            let (memory, offset, left) = self.locate(address)?;
            let count = left.min(from.len());
            memory.write(offset, &from[..count])?;
            address += count as u32;
            from = &from[count..];
        }
        Ok(())
    }

    pub fn word(&self, address: u32) -> Result<u32, String> {
        let mut bytes = [0; 4];
        self.read(address, &mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }

    pub fn set_word(&self, address: u32, value: u32) -> Result<(), String> {
        self.write(address, &value.to_le_bytes())
    }
}

/// A channel's place in its descriptor list.
#[derive(Clone, Copy, Default)]
struct Cursor {
    descriptor: u32,
    offset: usize,
}

#[derive(Default)]
pub struct Dma {
    transmit: [Option<Cursor>; CHANNELS],
    receive: [Option<Cursor>; CHANNELS],
}

/// Channel register blocks: configuration, then interrupts.
fn receive_base(channel: usize) -> u32 {
    DMA + 0x70 + 0xc0 * channel as u32
}
fn transmit_base(channel: usize) -> u32 {
    DMA + 0xd0 + 0xc0 * channel as u32
}

impl Dma {
    /// React to a register write that is already stored.
    pub fn written(
        &mut self,
        address: u32,
        value: u32,
        regs: &mut Registers,
        space: &Space<'_>,
    ) -> Result<(), String> {
        for channel in 0..CHANNELS {
            let start = Cursor {
                descriptor: regs.get(DMA + 0x3ac + 4 * channel as u32),
                offset: 0,
            };
            if address == receive_base(channel) && value & 1 != 0 {
                self.receive[channel] = None;
            } else if address == receive_base(channel) + 0x10 {
                if value & 1 << 1 != 0 {
                    self.receive[channel] = None;
                }
                if value & 3 << 2 != 0 {
                    self.receive[channel] = Some(start);
                }
            } else if address == transmit_base(channel) && value & 1 != 0 {
                self.transmit[channel] = None;
            } else if address == transmit_base(channel) + 0x10 {
                if value & 1 != 0 {
                    self.transmit[channel] = None;
                }
                if value & 3 << 1 != 0 {
                    let descriptor = regs.get(DMA + 0x3b8 + 4 * channel as u32);
                    self.transmit[channel] = Some(Cursor {
                        descriptor,
                        offset: 0,
                    });
                }
            } else {
                continue;
            }
            // Park bits report an idle channel.
            regs.bits(
                receive_base(channel) + 0x10,
                1 << 4,
                self.receive[channel].is_none(),
            );
            regs.bits(
                transmit_base(channel) + 0x10,
                1 << 3,
                self.transmit[channel].is_none(),
            );
            let memory_to_memory = regs.get(receive_base(channel)) & 1 << 4 != 0;
            if memory_to_memory
                && self.transmit[channel].is_some()
                && self.receive[channel].is_some()
            {
                let data = self.pull_channel(channel, usize::MAX, regs, space)?;
                self.push_channel(channel, &data, regs, space)?;
            }
        }
        Ok(())
    }

    /// Take `bytes` from the channel transmitting to `peripheral`.
    pub fn pull(
        &mut self,
        peripheral: u32,
        bytes: usize,
        regs: &mut Registers,
        space: &Space<'_>,
    ) -> Result<Vec<u8>, String> {
        let channel = (0..CHANNELS)
            .find(|&channel| {
                self.transmit[channel].is_some()
                    && regs.get(transmit_base(channel) + 0x30) & 0x3f == peripheral
            })
            .ok_or_else(|| format!("no DMA channel transmits to peripheral {peripheral}"))?;
        let data = self.pull_channel(channel, bytes, regs, space)?;
        if data.len() != bytes {
            return Err(format!(
                "DMA list ends after {} of {bytes} bytes",
                data.len()
            ));
        }
        Ok(data)
    }

    /// Deliver one complete transfer from `peripheral`.
    pub fn push(
        &mut self,
        peripheral: u32,
        data: &[u8],
        regs: &mut Registers,
        space: &Space<'_>,
    ) -> Result<(), String> {
        let channel = (0..CHANNELS)
            .find(|&channel| {
                self.receive[channel].is_some()
                    && regs.get(receive_base(channel) + 0x30) & 0x3f == peripheral
            })
            .ok_or_else(|| format!("no DMA channel receives from peripheral {peripheral}"))?;
        self.push_channel(channel, data, regs, space)
    }

    fn pull_channel(
        &mut self,
        channel: usize,
        bytes: usize,
        regs: &mut Registers,
        space: &Space<'_>,
    ) -> Result<Vec<u8>, String> {
        let base = transmit_base(channel);
        let raw = DMA + 0x30 + 0x10 * channel as u32;
        let mut data = Vec::new();
        while let Some(mut cursor) = self.transmit[channel].filter(|_| data.len() < bytes) {
            let word = space.word(cursor.descriptor)?;
            if regs.get(base + 0x04) & 1 << 12 != 0 && word & OWNER_DMA == 0 {
                regs.bits(raw, 1 << 2, true);
                return Err(format!(
                    "DMA transmit descriptor {:#x} not owned",
                    cursor.descriptor
                ));
            }
            let length = (word >> 12 & 0xfff) as usize;
            let count = (length - cursor.offset).min(bytes - data.len());
            let from = data.len();
            data.resize(from + count, 0);
            let buffer = space.word(cursor.descriptor + 4)? + cursor.offset as u32;
            space.read(buffer, &mut data[from..])?;
            cursor.offset += count;
            if cursor.offset < length {
                self.transmit[channel] = Some(cursor);
                break;
            }
            if regs.get(base) & 1 << 2 != 0 {
                space.set_word(cursor.descriptor, word & !OWNER_DMA)?;
            }
            regs.bits(raw, 1, true);
            if word & EOF != 0 {
                regs.set(base + 0x18, cursor.descriptor);
                regs.bits(raw, 1 << 1, true);
            }
            let next = space.word(cursor.descriptor + 8)?;
            self.transmit[channel] = (next != 0).then_some(Cursor {
                descriptor: next,
                offset: 0,
            });
            if next == 0 {
                regs.bits(raw, 1 << 3, true);
                regs.bits(base + 0x10, 1 << 3, true);
            }
            if word & EOF != 0 && bytes == usize::MAX {
                break;
            }
        }
        Ok(data)
    }

    fn push_channel(
        &mut self,
        channel: usize,
        mut data: &[u8],
        regs: &mut Registers,
        space: &Space<'_>,
    ) -> Result<(), String> {
        let base = receive_base(channel);
        let raw = DMA + 0x10 * channel as u32;
        while !data.is_empty() {
            let Some(cursor) = self.receive[channel] else {
                regs.bits(raw, 1 << 4, true);
                return Err(format!(
                    "DMA receive list ends with {} bytes left",
                    data.len()
                ));
            };
            let word = space.word(cursor.descriptor)?;
            if regs.get(base + 0x04) & 1 << 12 != 0 && word & OWNER_DMA == 0 {
                regs.bits(raw, 1 << 3, true);
                return Err(format!(
                    "DMA receive descriptor {:#x} not owned",
                    cursor.descriptor
                ));
            }
            let count = ((word & 0xfff) as usize).min(data.len());
            space.write(space.word(cursor.descriptor + 4)?, &data[..count])?;
            data = &data[count..];
            let eof = data.is_empty();
            let done = word & 0xfff | (count as u32) << 12 | if eof { EOF } else { 0 };
            space.set_word(cursor.descriptor, done)?;
            regs.bits(raw, 1, true);
            if eof {
                regs.set(base + 0x18, cursor.descriptor);
                regs.bits(raw, 1 << 1, true);
            }
            let next = space.word(cursor.descriptor + 8)?;
            self.receive[channel] = (next != 0).then_some(Cursor {
                descriptor: next,
                offset: 0,
            });
            regs.bits(base + 0x10, 1 << 4, next == 0);
        }
        Ok(())
    }
}
