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

/// PHY handshakes, named for the libphy routines that use them.
const TX_DC: u32 = 0x600a_0418;
const IQ_ESTIMATE: [u32; 2] = [0x600a_0474, 0x600a_047c];
const POWER_DETECT: u32 = 0x600a_080c;
const PBUS: u32 = 0x600a_0884;
const FREQUENCY_SET: u32 = 0x600a_0028;
const MAC_READY: u32 = 0x600a_4ddc;
/// DAC code at which an ideal transmitter has no DC offset.
const DC_NULL: u32 = 256;

#[derive(Default)]
pub struct Modem {
    /// Front-end DAC values set over the PHY bus, by block and register.
    pbus: BTreeMap<(u32, u32), u32>,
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
            // The I and Q comparators report which side of null each DAC is.
            TX_DC => {
                let above = |block| self.pbus.get(&(block, 1)).is_some_and(|&dac| dac > DC_NULL);
                Ok(regs.get(address) & !(3 << 28)
                    | 1 << 22
                    | u32::from(above(3)) << 28
                    | u32::from(above(2)) << 29)
            }
            a if IQ_ESTIMATE.contains(&a) => Ok(regs.get(a) | 1 << 16),
            POWER_DETECT => Ok(regs.get(address) | 7 << 14),
            FREQUENCY_SET => Ok(regs.get(address) | 1 << 8),
            MAC_READY => Ok(regs.get(address) | 1),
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
            // Start bit 1, block [5:2], value [14:6], register [16:15].
            PBUS if value & 2 != 0 => {
                self.pbus.insert((value >> 2 & 0xf, value >> 15 & 3), value >> 6 & 0x1ff);
            }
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
