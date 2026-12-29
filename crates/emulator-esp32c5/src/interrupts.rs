//! ESP32-C5 interrupt path: peripheral sources, the interrupt matrix that
//! routes each source to a CLIC line, the CLIC's per-line registers, and the
//! INTPRI software interrupts FreeRTOS uses to yield.
//!
//! Register layouts: ESP-IDF v5.5.2 components/soc/esp32c5/
//! {include/soc/clic_reg.h, include/soc/interrupts.h,
//! register/soc/interrupt_matrix_reg.h, register/soc/intpri_reg.h}.
use fujimod_emulator_cpu_unicorn::rv32::{Line, Lines};

pub const CLIC: u32 = 0x2080_0000;
pub const CLIC_CTRL: u32 = 0x2080_1000;
pub const INTMTX: u32 = 0x6001_0000;
pub const INTPRI: u32 = 0x600c_5000;

/// CLIC interrupt numbers 0..48; 0..16 are reserved for the core.
pub const LINES: usize = 48;
/// interrupts.h ETS_MAX_INTR_SOURCE.
pub const SOURCES: usize = 84;
/// interrupts.h ETS_FROM_CPU_INTR0_SOURCE.
pub const FROM_CPU_SOURCE: usize = 23;

const CLIC_CONFIG: u32 = 0x0;
const CLIC_INFO: u32 = 0x4;
const CLIC_THRESH: u32 = 0x8;
/// clic_reg.h: NUM_INT [12:0], CTLBITS [24:21].
const CLIC_INFO_VALUE: u32 = (3 << 21) | LINES as u32;
/// intpri_reg.h INTPRI_CPU_INTR_FROM_CPU_0_REG..3.
const FROM_CPU: u32 = 0x90;

#[derive(Clone, Copy, Default)]
struct ClicLine {
    ie: bool,
    /// clicintattr byte: shv bit 0, trig [2:1], mode [7:6].
    attr: u8,
    ctl: u8,
}

pub struct Interrupts {
    /// Current level of each peripheral source.
    sources: [bool; SOURCES],
    /// CLIC line each source is routed to (0 = none).
    map: [u8; SOURCES],
    clic: [ClicLine; LINES],
    clic_config: u32,
    /// Lines last presented to the core, to send only changes.
    presented: [Line; LINES],
    dirty: bool,
}

impl Default for Interrupts {
    fn default() -> Self {
        Self {
            sources: [false; SOURCES],
            map: [0; SOURCES],
            clic: [ClicLine::default(); LINES],
            clic_config: 0,
            presented: [Line::default(); LINES],
            dirty: false,
        }
    }
}

impl Interrupts {
    /// Set a peripheral source's level; [`Self::present`] delivers it.
    pub fn drive(&mut self, source: usize, level: bool) {
        self.dirty |= self.sources[source] != level;
        self.sources[source] = level;
    }

    fn line_level(&self, line: usize) -> bool {
        self.map
            .iter()
            .zip(self.sources)
            .any(|(&target, level)| level && target as usize == line)
    }

    /// Whether any enabled line is pending, whatever its level.
    pub fn pending(&self) -> bool {
        self.presented.iter().any(|line| line.pending)
    }

    pub fn present(&mut self, lines: &mut Lines) -> Result<(), String> {
        if !std::mem::take(&mut self.dirty) {
            return Ok(());
        }
        for number in 1..LINES {
            let clic = self.clic[number];
            let line = Line {
                pending: clic.ie && self.line_level(number),
                attr: clic.attr,
                ctl: clic.ctl,
            };
            if line != self.presented[number] {
                lines.set(number as u32, line)?;
                self.presented[number] = line;
            }
        }
        Ok(())
    }

    pub fn claims(address: u32) -> bool {
        (CLIC..CLIC + 0x2000).contains(&address)
            || (INTMTX..INTMTX + 0x1000).contains(&address)
            || (INTPRI..INTPRI + 0x1000).contains(&address)
    }

    pub fn read(&mut self, address: u32, size: u32) -> Result<u64, String> {
        let value = match address {
            a if (CLIC_CTRL..CLIC_CTRL + 4 * LINES as u32).contains(&a) => {
                let line = ((a - CLIC_CTRL) / 4) as usize;
                let clic = self.clic[line];
                // IP reflects the routed source level, whatever the enable.
                let word = u32::from(self.line_level(line))
                    | u32::from(clic.ie) << 8
                    | u32::from(clic.attr) << 16
                    | u32::from(clic.ctl) << 24;
                return sub_word(word, a - CLIC_CTRL, size);
            }
            a if a == CLIC + CLIC_CONFIG && size == 4 => self.clic_config,
            a if a == CLIC + CLIC_INFO && size == 4 => CLIC_INFO_VALUE,
            a if (INTMTX..INTMTX + 4 * SOURCES as u32).contains(&a) && size == 4 && a % 4 == 0 => {
                self.map[((a - INTMTX) / 4) as usize].into()
            }
            a if (INTPRI + FROM_CPU..INTPRI + FROM_CPU + 16).contains(&a) && size == 4 => {
                u32::from(self.sources[FROM_CPU_SOURCE + ((a - INTPRI - FROM_CPU) / 4) as usize])
            }
            _ => {
                return Err(format!(
                    "unsupported ESP32-C5 interrupt read {address:#x} size {size}"
                ));
            }
        };
        Ok(value.into())
    }

    pub fn write(
        &mut self,
        address: u32,
        size: u32,
        value: u64,
        lines: &mut Lines,
    ) -> Result<(), String> {
        match address {
            a if (CLIC_CTRL..CLIC_CTRL + 4 * LINES as u32).contains(&a) => {
                let line = ((a - CLIC_CTRL) / 4) as usize;
                let offset = (a - CLIC_CTRL) % 4;
                let bytes = (value as u32).to_le_bytes();
                for (index, &byte) in bytes.iter().take(size as usize).enumerate() {
                    let clic = &mut self.clic[line];
                    match offset as usize + index {
                        // IP is driven by the level-triggered source.
                        0 => {}
                        1 => clic.ie = byte & 1 != 0,
                        2 => clic.attr = byte,
                        3 => clic.ctl = byte,
                        _ => return Err(format!("CLIC write crosses line {line}")),
                    }
                }
            }
            a if a == CLIC + CLIC_CONFIG && size == 4 => self.clic_config = value as u32,
            a if a == CLIC + CLIC_THRESH => {
                return Err(
                    "CLIC_INT_THRESH_REG is the pre-v3 P4 threshold; C5 uses mintthresh".into(),
                );
            }
            a if (INTMTX..INTMTX + 4 * SOURCES as u32).contains(&a) && size == 4 && a % 4 == 0 => {
                let target = value as u32 & 0x3f;
                if target as usize >= LINES {
                    return Err(format!(
                        "interrupt matrix target {target} is not a CLIC line"
                    ));
                }
                self.map[((a - INTMTX) / 4) as usize] = target as u8;
            }
            a if (INTPRI + FROM_CPU..INTPRI + FROM_CPU + 16).contains(&a) && size == 4 => {
                self.sources[FROM_CPU_SOURCE + ((a - INTPRI - FROM_CPU) / 4) as usize] =
                    value & 1 != 0;
            }
            _ => {
                return Err(format!(
                    "unsupported ESP32-C5 interrupt write {address:#x} size {size} value {value:#x}"
                ));
            }
        }
        self.dirty = true;
        self.present(lines)
    }
}

fn sub_word(word: u32, offset: u32, size: u32) -> Result<u64, String> {
    match (size, offset % 4) {
        (4, 0) => Ok(word.into()),
        (2, 0 | 2) => Ok(((word >> (8 * (offset % 4))) & 0xffff).into()),
        (1, o) => Ok(((word >> (8 * o)) & 0xff).into()),
        _ => Err(format!(
            "misaligned CLIC access size {size} at +{offset:#x}"
        )),
    }
}
