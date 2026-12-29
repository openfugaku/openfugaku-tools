//! SPI2 as a polled slave: full duplex bytes in the CPU window W0 through W15.
// ESP-IDF v5.5.2 components/soc/esp32c5/register/soc/{reg_base,spi_reg}.h
pub const SPI2: u32 = 0x6008_1000;
const CMD: u32 = 0;
const USER: u32 = 0x10;
const MS_DLEN: u32 = 0x1c;
const INT_CLR: u32 = 0x38;
const INT_RAW: u32 = 0x3c;
const W0: u32 = 0x98;
const W15: u32 = 0xd4;
const SLAVE: u32 = 0xe0;
const USR: u64 = 1 << 24;
const FULL_DUPLEX: u64 = (1 << 28) | (1 << 27) | 1;
const SLAVE_MODE: u64 = 1 << 26;
const TRANS_DONE: u64 = 1 << 12;

#[derive(Default)]
pub struct Spi2 {
    slave: bool,
    duplex: bool,
    shifted: usize,
    pub armed: bool,
    done: bool,
    data: [u32; 16],
}

impl Spi2 {
    pub fn exchange(&mut self, input: u8) -> Result<u8, String> {
        if !self.armed {
            return Err("C5 SPI2 transaction was not armed".into());
        }
        let word = self
            .data
            .get_mut(self.shifted / 4)
            .ok_or("C5 SPI2 frame exceeds the 64-byte CPU window")?;
        let shift = 8 * (self.shifted % 4);
        let reply = (*word >> shift) as u8;
        *word = (*word & !(0xff << shift)) | (u32::from(input) << shift);
        self.shifted += 1;
        Ok(reply)
    }

    pub fn finish(&mut self) -> Result<(), String> {
        if self.shifted == 0 {
            return Err("C5 SPI2 release without any data".into());
        }
        self.shifted = 0;
        self.armed = false;
        self.done = true;
        Ok(())
    }

    pub fn read(&mut self, offset: u32, size: u32) -> Result<u64, String> {
        match (offset, size) {
            (CMD, 4) => Ok(if self.armed { USR } else { 0 }),
            (INT_RAW, 4) => Ok(if self.done { TRANS_DONE } else { 0 }),
            (W0..=W15, 4) if !self.armed && offset.is_multiple_of(4) => {
                Ok(self.data[((offset - W0) / 4) as usize].into())
            }
            _ => Err(format!("unsupported SPI2 read +{offset:#x} size {size}")),
        }
    }
    pub fn write(&mut self, offset: u32, size: u32, value: u64) -> Result<(), String> {
        match (offset, size, value, self.armed) {
            (SLAVE, 4, SLAVE_MODE, false) => self.slave = true,
            (USER, 4, FULL_DUPLEX, false) => self.duplex = true,
            // The polling guest writes 7 here. On C5 this is not an end
            // condition for a CPU slave (spi_ll_slave_set_rx_bitlen).
            (MS_DLEN, 4, 7, false) => {}
            (W0..=W15, 4, _, false) if offset.is_multiple_of(4) && value <= u32::MAX.into() => {
                self.data[((offset - W0) / 4) as usize] = value as u32;
            }
            (INT_CLR, 4, TRANS_DONE, _) => self.done = false,
            (CMD, 4, USR, false) if self.slave && self.duplex => self.armed = true,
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
