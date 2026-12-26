//! SPI1, the flash controller's command engine, with the NOR flash on chip
//! select 0 and the quad PSRAM on chip select 1. Commands complete at once.
//! Registers: spi1_mem_reg.h. Flash commands: GD25Q64 family. PSRAM
//! commands: the APS6404L parts Espressif ships.
use crate::registers::Registers;
use fujimod_emulator_cpu_unicorn::rv32::Memory;

pub const SPI1: u32 = 0x6000_3000;
const CMD: u32 = SPI1;
const ADDR: u32 = SPI1 + 0x4;
const USER: u32 = SPI1 + 0x18;
const USER1: u32 = SPI1 + 0x1c;
const USER2: u32 = SPI1 + 0x20;
const MOSI_DLEN: u32 = SPI1 + 0x24;
const MISO_DLEN: u32 = SPI1 + 0x28;
const RD_STATUS: u32 = SPI1 + 0x2c;
const MISC: u32 = SPI1 + 0x34;
const W0: u32 = SPI1 + 0x58;
const INT_RAW: u32 = SPI1 + 0xc8;

const PAGE: usize = 256;

pub struct Flash {
    pub memory: Memory,
    pub psram: Memory,
    status: [u8; 3],
    write_enabled: bool,
    psram_reset_armed: bool,
    /// Counts writes that changed flash contents.
    pub generation: u64,
}

impl Flash {
    pub fn new(memory: Memory, psram: Memory) -> Self {
        // Quad enable set, as on a shipped module.
        Self {
            memory,
            psram,
            status: [0, 2, 0],
            write_enabled: false,
            psram_reset_armed: false,
            generation: 0,
        }
    }

    /// JEDEC ID: GigaDevice GD25Q, capacity code from the chip size.
    fn id(&self) -> [u8; 3] {
        [0xc8, 0x40, self.memory.len().trailing_zeros() as u8]
    }

    /// Execute the operation just written to the command register.
    pub fn command(&mut self, regs: &mut Registers) -> Result<(), String> {
        let command = regs.get(CMD);
        regs.set(CMD, 0);
        let address = regs.get(ADDR) as usize & 0xff_ffff;
        for bit in 17..32 {
            if command & 1 << bit == 0 {
                continue;
            }
            match bit {
                17 => {} // marks a program or erase, which also polls status
                18 => self.user(regs)?,
                20 | 21 => {} // release from, enter deep power down
                22 => self.erase(0, self.memory.len())?,
                23 => self.erase(address & !0xffff, 0x1_0000)?,
                24 => self.erase(address & !0xfff, 0x1000)?,
                27 => regs.set(RD_STATUS, self.status[0].into()),
                28 => {
                    let [maker, kind, size] = self.id();
                    regs.set(W0, u32::from_le_bytes([maker, kind, size, 0]));
                }
                29 => self.write_enabled = false,
                30 => self.write_enabled = true,
                _ => return Err(format!("unsupported SPI1 flash operation {command:#x}")),
            }
        }
        regs.bits(INT_RAW, 1 << 3, true); // SLV_ST_END
        Ok(())
    }

    fn user(&mut self, regs: &mut Registers) -> Result<(), String> {
        let user = regs.get(USER);
        let user2 = regs.get(USER2);
        // user2: usr_command_bitlen [31:28], usr_command_value [15:0].
        let code = if user & 1 << 31 == 0 {
            None
        } else if user2 >> 28 >= 15 {
            Some(user2 as u16)
        } else {
            Some(user2 as u16 & 0xff)
        };
        let address_bits = (regs.get(USER1) >> 26) + 1;
        let address = if user & 1 << 30 == 0 {
            0
        } else if address_bits > 24 && address_bits != 32 {
            // Address followed by mode bits.
            regs.get(ADDR) as usize >> (address_bits - 24)
        } else {
            regs.get(ADDR) as usize
        } & 0xff_ffff;
        let mut out = vec![0; 0];
        if user & 1 << 27 != 0 {
            out = vec![0; (regs.get(MOSI_DLEN) as usize & 0x3ff).div_ceil(8)];
            for (index, byte) in out.iter_mut().enumerate() {
                *byte = regs.get(W0 + (index as u32 & !3)).to_le_bytes()[index & 3];
            }
        }
        let mut reply = if user & 1 << 28 != 0 {
            vec![0; (regs.get(MISO_DLEN) as usize & 0x3ff).div_ceil(8)]
        } else {
            Vec::new()
        };
        // misc: cs0_dis bit 0, cs1_dis bit 1.
        match regs.get(MISC) & 3 {
            2 => self.flash(code, address, &out, &mut reply)?,
            1 => self.psram(code, address, &out, &mut reply)?,
            select => return Err(format!("SPI1 transaction with chip selects {select:#b}")),
        }
        for (index, word) in reply.chunks(4).enumerate() {
            let mut bytes = [0; 4];
            bytes[..word.len()].copy_from_slice(word);
            regs.set(W0 + 4 * index as u32, u32::from_le_bytes(bytes));
        }
        Ok(())
    }

    fn flash(
        &mut self,
        code: Option<u16>,
        address: usize,
        out: &[u8],
        reply: &mut [u8],
    ) -> Result<(), String> {
        let repeat = |reply: &mut [u8], bytes: &[u8]| {
            for (index, byte) in reply.iter_mut().enumerate() {
                *byte = bytes[index % bytes.len()];
            }
        };
        match code {
            Some(0x9f) => repeat(reply, &self.id()),
            Some(0x05) => repeat(reply, &[self.status[0] | u8::from(self.write_enabled) << 1]),
            Some(0x35) => repeat(reply, &self.status[1..2]),
            Some(0x15) => repeat(reply, &self.status[2..3]),
            Some(0x06) => self.write_enabled = true,
            Some(0x04) => self.write_enabled = false,
            // Operations finish at once, so suspend and resume find nothing.
            Some(0x75 | 0x7a) => {}
            Some(0x50 | 0x66 | 0x99 | 0xab | 0xb9 | 0xff) => {}
            Some(0x01) if self.write_enabled => {
                for (status, &byte) in self.status.iter_mut().zip(out) {
                    *status = byte;
                }
                self.write_enabled = false;
            }
            Some(0x31) if self.write_enabled && !out.is_empty() => {
                self.status[1] = out[0];
                self.write_enabled = false;
            }
            Some(0x03 | 0x0b | 0x3b | 0x6b | 0xbb | 0xeb) => {
                let size = self.memory.len();
                for (index, byte) in reply.iter_mut().enumerate() {
                    let mut one = [0];
                    self.memory.read((address + index) % size, &mut one)?;
                    *byte = one[0];
                }
            }
            // No SFDP table and no unique ID on this part.
            Some(0x5a | 0x4b) => reply.fill(0xff),
            Some(0x02) => self.program(address, out)?,
            Some(0x20) => self.erase(address & !0xfff, 0x1000)?,
            Some(0x52) => self.erase(address & !0x7fff, 0x8000)?,
            Some(0xd8) => self.erase(address & !0xffff, 0x1_0000)?,
            // Leaving a continuous read mode clocks 1s with no command.
            None if out.iter().all(|&byte| byte == 0xff) => {}
            _ => {
                return Err(format!(
                    "unsupported flash command {code:x?} at {address:#x}"
                ));
            }
        }
        Ok(())
    }

    fn psram(
        &mut self,
        code: Option<u16>,
        address: usize,
        out: &[u8],
        reply: &mut [u8],
    ) -> Result<(), String> {
        let armed = std::mem::replace(&mut self.psram_reset_armed, code == Some(0x66));
        match code {
            Some(0x66 | 0x35 | 0xf5 | 0xc0) => {}
            Some(0x99) if armed => {}
            Some(0x9f) => {
                // Manufacturer 0x0d, known good die 0x5d, then the extended ID
                // whose top three bits are the density.
                let density = match self.psram.len() >> 20 {
                    2 => 0x00,
                    4 => 0x20,
                    8 => 0x40,
                    size => return Err(format!("no quad PSRAM ID for {size} MiB")),
                };
                let id = [0x0d, 0x5d, density, 0, 0, 0, 0, 0];
                for (byte, id) in reply.iter_mut().zip(id) {
                    *byte = id;
                }
            }
            Some(0x03 | 0x0b | 0xeb) => {
                self.psram.read(address % self.psram.len(), reply)?;
            }
            Some(0x02 | 0x38) => self.psram.write(address % self.psram.len(), out)?,
            _ => {
                return Err(format!(
                    "unsupported PSRAM command {code:x?} at {address:#x}"
                ));
            }
        }
        Ok(())
    }

    /// NOR programming clears bits and wraps inside one page.
    fn program(&mut self, address: usize, bytes: &[u8]) -> Result<(), String> {
        if !std::mem::take(&mut self.write_enabled) {
            return Ok(());
        }
        let page = address & !(PAGE - 1);
        for (index, &byte) in bytes.iter().enumerate() {
            let at = page + (address + index) % PAGE;
            let mut old = [0];
            self.memory.read(at, &mut old)?;
            self.memory.write(at, &[old[0] & byte])?;
        }
        self.generation += 1;
        Ok(())
    }

    fn erase(&mut self, address: usize, bytes: usize) -> Result<(), String> {
        if !std::mem::take(&mut self.write_enabled) {
            return Ok(());
        }
        self.memory.write(address, &vec![0xff; bytes])?;
        self.generation += 1;
        Ok(())
    }
}
