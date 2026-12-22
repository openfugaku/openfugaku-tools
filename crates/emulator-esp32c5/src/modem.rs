//! The modem domain at 0x600A0000: Wi-Fi MAC, baseband, radio front end,
//! modem clocks and the analog I2C master.
use crate::registers::Registers;
use fujimod_emulator_cpu_unicorn::rv32::Memory;
use std::collections::BTreeMap;

const START: u32 = 0x600a_0000;
const END: u32 = 0x600b_0000;
/// modem/reg_base.h and i2c_ana_mst_reg.h.
const LPCON: u32 = 0x600a_f000;
const ANA_MST: u32 = 0x600a_f800;

#[derive(Default)]
pub struct Modem {
    analog: BTreeMap<(u8, u8), u8>,
    /// Undocumented registers touched, with access counts, for bring-up.
    pub touched: BTreeMap<u32, (u64, u64)>,
}

impl Modem {
    pub fn claims(address: u32) -> bool {
        (START..END).contains(&address)
    }

    pub fn read(&mut self, address: u32, _now: u64, regs: &mut Registers) -> Result<u32, String> {
        match address {
            ANA_MST | 0x600a_f804 => {
                let control = regs.get(address);
                let key = (control as u8, (control >> 8) as u8);
                let data = self.analog.get(&key).copied().unwrap_or(0);
                Ok(control & 0xffff | u32::from(data) << 16)
            }
            // BBPLL calibration done.
            0x600a_f818 => Ok(regs.get(address) | 1 << 24),
            _ => {
                self.touched.entry(address).or_default().0 += 1;
                Ok(regs.get(address))
            }
        }
    }

    pub fn write(
        &mut self,
        address: u32,
        value: u32,
        _now: u64,
        regs: &mut Registers,
        _sram: &Memory,
    ) -> Result<(), String> {
        regs.set(address, value);
        match address {
            ANA_MST | 0x600a_f804 => {
                if value & 1 << 24 != 0 {
                    self.analog.insert((value as u8, (value >> 8) as u8), (value >> 16) as u8);
                }
            }
            _ if address >= LPCON => {}
            _ => self.touched.entry(address).or_default().1 += 1,
        }
        Ok(())
    }

    pub fn deadline(&self, _now: u64) -> Option<u64> {
        None
    }

    pub fn advance(&mut self, _now: u64, _regs: &mut Registers, _sram: &Memory) -> Result<(), String> {
        Ok(())
    }

    pub fn sources(&self) -> [(usize, bool); 1] {
        [(0, false)]
    }
}
