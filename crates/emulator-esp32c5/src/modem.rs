//! The modem domain at 0x600A0000: the PHY handshakes, modem clocks, the
//! analog I2C master with the RF synthesizer behind it, and the Wi-Fi MAC.
use crate::{dma::Space, registers::Registers, wifi::Wifi};
use std::collections::BTreeMap;

const START: u32 = 0x600a_0000;
const END: u32 = 0x600b_0000;
/// modem/reg_base.h and i2c_ana_mst_reg.h.
const LPCON: u32 = 0x600a_f000;
const ANA_MST: [u32; 2] = [0x600a_f800, 0x600a_f804];

/// PHY handshakes, named for the libphy routines that use them.
const TX_DC: u32 = 0x600a_0418;
const IQ_ESTIMATE: [u32; 2] = [0x600a_0474, 0x600a_047c];
const POWER_DETECT: u32 = 0x600a_080c;
const PBUS: u32 = 0x600a_0884;
const FREQUENCY_SET: u32 = 0x600a_0028;
const MAC_READY: u32 = 0x600a_4ddc;
/// phy_freq_band_reg_set: bit 5 selects the 2.4 GHz band.
const BAND: u32 = 0x600a_7030;
/// DAC code at which an ideal transmitter has no DC offset.
const DC_NULL: u32 = 256;
/// phy_write_rfpll_sdm: the synthesizer's analog block and divider bytes.
const RFPLL: u8 = 99;

#[derive(Default)]
pub struct Modem {
    pub wifi: Wifi,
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

    /// The tuned center frequency in MHz, from the synthesizer's divider:
    /// phy_rfpll_set_freq programs (N - 64) * 2^18 against the 48 MHz crystal.
    pub fn mhz(&self, regs: &Registers) -> u32 {
        let sdm = (2..6).fold(0u64, |sdm, register| {
            sdm << 8 | u64::from(self.analog.get(&(RFPLL, register)).copied().unwrap_or(0))
        });
        let vco = (sdm + (64 << 18)) * 48;
        let scale = if regs.get(BAND) & 1 << 5 != 0 {
            (1, 3)
        } else {
            (3, 4)
        };
        (((vco * scale.0 / scale.1) + (1 << 17)) >> 18) as u32
    }

    pub fn read(&mut self, address: u32, now: u64, regs: &mut Registers) -> Result<u32, String> {
        if let Some(value) = self.wifi.read(address, now, regs) {
            return Ok(value);
        }
        match address {
            a if ANA_MST.contains(&a) => {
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
        now: u64,
        regs: &mut Registers,
        space: &Space<'_>,
    ) -> Result<(), String> {
        regs.set(address, value);
        match address {
            // Start bit 1, block [5:2], value [14:6], register [16:15].
            PBUS if value & 2 != 0 => {
                self.pbus
                    .insert((value >> 2 & 0xf, value >> 15 & 3), value >> 6 & 0x1ff);
            }
            a if ANA_MST.contains(&a) => {
                if value & 1 << 24 != 0 {
                    self.analog
                        .insert((value as u8, (value >> 8) as u8), (value >> 16) as u8);
                }
            }
            _ => {
                if address < LPCON {
                    self.touched.entry(address).or_default().1 += 1;
                }
                let mhz = self.mhz(regs);
                self.wifi.write(address, value, now, mhz, regs, space)?;
            }
        }
        Ok(())
    }

    pub fn deadline(&self) -> Option<u64> {
        self.wifi.deadline()
    }

    pub fn advance(
        &mut self,
        now: u64,
        regs: &mut Registers,
        space: &Space<'_>,
    ) -> Result<(), String> {
        let mhz = self.mhz(regs);
        self.wifi.advance(now, mhz, regs, space)
    }

    /// interrupts.h ETS_WIFI_MAC_INTR_SOURCE.
    pub fn sources(&self, regs: &Registers) -> [(usize, bool); 1] {
        [(0, Wifi::interrupt(regs))]
    }
}
