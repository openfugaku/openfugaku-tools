//! SPI2 as a polled slave: one full duplex byte per transaction.
// ESP-IDF v5.5.2 components/soc/esp32c5/register/soc/{reg_base,spi_reg}.h
pub const SPI2: u32 = 0x6008_1000;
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
pub struct Spi2 {
    slave: bool,
    duplex: bool,
    byte: bool,
    pub armed: bool,
    pub done: bool,
    pub data: u32,
}

impl Spi2 {
    pub fn read(&mut self, offset: u32, size: u32) -> Result<u64, String> {
        match (offset, size) {
            (CMD, 4) => Ok(if self.armed { USR } else { 0 }),
            (INT_RAW, 4) => Ok(if self.done { TRANS_DONE } else { 0 }),
            (W0, 4) if !self.armed => Ok(self.data.into()),
            _ => Err(format!("unsupported SPI2 read +{offset:#x} size {size}")),
        }
    }
    pub fn write(&mut self, offset: u32, size: u32, value: u64) -> Result<(), String> {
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
