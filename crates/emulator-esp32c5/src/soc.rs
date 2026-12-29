//! The C5's always-on peripherals: clocks, timers, consoles, flash mapping,
//! low-power domain and eFuse. Documented registers behave by their field
//! rules (`registers`); this file adds what the hardware does with them.
use crate::{
    crypto::Crypto,
    dma::{DMA, Dma, Space},
    flash::{Flash, SPI1},
    interrupts::Interrupts,
    modem::Modem,
    registers::{Registers, extract, merge},
    spi2::{SPI2, Spi2},
};
use fujimod_emulator_cpu_unicorn::rv32::{Bus, Lines, Memory};

const UART: [u32; 2] = [0x6000_0000, 0x6000_1000];
const SPI0: u32 = 0x6000_2000;
const MMU_CONTENT: u32 = SPI0 + 0x37c;
const MMU_INDEX: u32 = SPI0 + 0x380;
const TIMG: [u32; 2] = [0x6000_8000, 0x6000_9000];
const SYSTIMER: u32 = 0x6000_a000;
const USB: u32 = 0x6000_f000;
const IO_MUX: u32 = 0x6009_0000;
const PCR: u32 = 0x6009_6000;
const LP_CLKRST: u32 = 0x600b_0400;
const LP_TIMER: u32 = 0x600b_0c00;
const LP_AON: u32 = 0x600b_1000;
const LP_WDT: u32 = 0x600b_1c00;
const LPPERI: u32 = 0x600b_2800;
const EFUSE: u32 = 0x600b_4800;
const CACHE: u32 = 0x600c_8000;

/// Interrupt groups as (raw register, masked status, enable, clear, source).
const GROUPS: &[(u32, u32, u32, u32, usize)] = &[
    (
        UART[0] + 0x04,
        UART[0] + 0x08,
        UART[0] + 0x0c,
        UART[0] + 0x10,
        47,
    ),
    (
        UART[1] + 0x04,
        UART[1] + 0x08,
        UART[1] + 0x0c,
        UART[1] + 0x10,
        48,
    ),
    (
        TIMG[0] + 0x74,
        TIMG[0] + 0x78,
        TIMG[0] + 0x70,
        TIMG[0] + 0x7c,
        TG_SOURCE,
    ),
    (
        TIMG[1] + 0x74,
        TIMG[1] + 0x78,
        TIMG[1] + 0x70,
        TIMG[1] + 0x7c,
        TG_SOURCE + 2,
    ),
    (
        SYSTIMER + 0x68,
        SYSTIMER + 0x70,
        SYSTIMER + 0x64,
        SYSTIMER + 0x6c,
        SYSTIMER_SOURCE,
    ),
    (USB + 0x08, USB + 0x0c, USB + 0x10, USB + 0x14, 54),
    (
        LP_TIMER + 0x28,
        LP_TIMER + 0x2c,
        LP_TIMER + 0x30,
        LP_TIMER + 0x34,
        15,
    ),
    (
        LP_WDT + 0x24,
        LP_WDT + 0x28,
        LP_WDT + 0x2c,
        LP_WDT + 0x30,
        18,
    ),
    (SPI1 + 0xc8, SPI1 + 0xcc, SPI1 + 0xc0, SPI1 + 0xc4, 44),
    (DMA, DMA + 0x04, DMA + 0x08, DMA + 0x0c, 71),
    (DMA + 0x10, DMA + 0x14, DMA + 0x18, DMA + 0x1c, 72),
    (DMA + 0x20, DMA + 0x24, DMA + 0x28, DMA + 0x2c, 73),
    (DMA + 0x30, DMA + 0x34, DMA + 0x38, DMA + 0x3c, 74),
    (DMA + 0x40, DMA + 0x44, DMA + 0x48, DMA + 0x4c, 75),
    (DMA + 0x50, DMA + 0x54, DMA + 0x58, DMA + 0x5c, 76),
];
/// interrupts.h: T0 then the watchdog of each group; raw bits 0 and 2.
const TG_SOURCE: usize = 57;
/// interrupts.h: one source per comparator.
const SYSTIMER_SOURCE: usize = 61;

const MHZ_XTAL: u64 = 48;
/// The calibrated on-chip slow RC oscillator (clk_tree_defs.h).
const SLOW_HZ: u64 = 136_000;
/// The on-chip fast RC oscillator (clk_tree_defs.h).
const FAST_HZ: u64 = 20_000_000;
const SOF_NS: u64 = 1_000_000;

/// MMU: 512 entries of 64 KiB at 0x42000000 (ext_mem_defs.h).
pub const MMU_BASE: u32 = 0x4200_0000;
pub const MMU_PAGE: u32 = 0x1_0000;
pub const MMU_ENTRIES: usize = 512;
pub const MMU_PSRAM: u32 = 1 << 9;
pub const MMU_VALID: u32 = 1 << 10;

/// Maps retired instructions to nanoseconds at the selected CPU clock.
#[derive(Clone, Copy)]
pub struct Clock {
    retired: u64,
    ns: u64,
    pub mhz: u64,
}

impl Clock {
    pub fn at(&self, retired: u64) -> u64 {
        self.ns + (retired - self.retired) * 1000 / self.mhz
    }
    /// The first retired count at or after `ns`.
    pub fn retired_at(&self, ns: u64) -> u64 {
        self.retired + (ns.saturating_sub(self.ns) * self.mhz).div_ceil(1000)
    }
    /// Continue from `ns` at this retired count, for idle time and new rates.
    pub fn anchor(&mut self, retired: u64, ns: u64) {
        (self.retired, self.ns) = (retired, ns);
    }
}

#[derive(Clone, Copy, Default)]
struct Counter {
    value: u64,
    since: u64,
    running: bool,
}

impl Counter {
    /// Value at `now` when counting at `num`/`den` ticks per nanosecond.
    fn at(&self, now: u64, num: u64, den: u64) -> u64 {
        if !self.running {
            return self.value;
        }
        self.value + (u128::from(now - self.since) * u128::from(num) / u128::from(den)) as u64
    }
}

fn ns_for(ticks: u64, num: u64, den: u64) -> u64 {
    (u128::from(ticks) * u128::from(den)).div_ceil(u128::from(num)) as u64
}

#[derive(Clone, Copy, Default)]
struct Watchdog {
    /// Stage and when it began, while running.
    running: Option<(u8, u64)>,
}

/// Identity of the modeled chip and board.
#[derive(Clone, Copy)]
pub struct Identity {
    pub mac: [u8; 6],
    /// Seeds the hardware random number generator.
    pub seed: u64,
}

/// One MMU entry change the machine applies between runs.
#[derive(Clone, Copy)]
pub struct Remap {
    pub entry: usize,
    pub value: u32,
}

pub struct Soc {
    pub regs: Registers,
    pub interrupts: Interrupts,
    pub clock: Clock,
    pub spi2: Spi2,
    pub flash: Option<Flash>,
    pub modem: Modem,
    dma: Dma,
    crypto: Crypto,
    pub sram: Memory,
    pub uart: Vec<u8>,
    pub usb: Vec<u8>,
    usb_fifo: Vec<u8>,
    next_sof: u64,
    units: [Counter; 2],
    /// Armed comparator deadlines in unit ticks.
    targets: [Option<u64>; 3],
    timers: [Counter; 2],
    watchdogs: [Watchdog; 2],
    mmu: [u32; MMU_ENTRIES],
    pub remaps: Vec<Remap>,
    random: u64,
    /// Next scheduled device event.
    pub deadline: u64,
}

impl Soc {
    pub fn new(sram: Memory, flash: Option<Flash>, identity: Identity) -> Self {
        let mut regs = Registers::default();
        // eFuse block 1: MAC in network order from the top, chip v1.0.
        let [a, b, c, d, e, f] = identity.mac;
        regs.set(EFUSE + 0x44, u32::from_be_bytes([c, d, e, f]));
        regs.set(EFUSE + 0x48, u32::from_be_bytes([0xff, 0xfe, a, b]));
        // WAFER_VERSION_MAJOR 1, BLK_VERSION_MINOR 2.
        regs.set(EFUSE + 0x4c, 1 << 4 | 2 << 8);
        // Power-on reset cause.
        regs.set(LP_CLKRST + 0x10, regs.get(LP_CLKRST + 0x10) | 1);
        // Strapping: boot from SPI flash (GPIO27, GPIO28 high).
        regs.set(0x6009_1000, 0x1c);
        regs.set(MMU_CONTENT, 0);
        // PCR_CLK_XTAL_FREQ reports the board's crystal.
        regs.set(
            PCR + 0x110,
            regs.get(PCR + 0x110) & !(0x7f << 24) | (MHZ_XTAL as u32) << 24,
        );
        let mut soc = Self {
            regs,
            interrupts: Interrupts::default(),
            clock: Clock {
                retired: 0,
                ns: 0,
                mhz: MHZ_XTAL,
            },
            spi2: Spi2::default(),
            flash,
            modem: Modem::default(),
            dma: Dma::default(),
            crypto: Crypto::default(),
            sram,
            uart: Vec::new(),
            usb: Vec::new(),
            usb_fifo: Vec::new(),
            next_sof: SOF_NS,
            units: [
                Counter {
                    running: true,
                    ..Counter::default()
                },
                Counter::default(),
            ],
            targets: [None; 3],
            timers: [Counter::default(); 2],
            watchdogs: [Watchdog::default(); 2],
            mmu: [0; MMU_ENTRIES],
            remaps: Vec::new(),
            random: identity.seed | 1,
            deadline: u64::MAX,
        };
        // Both groups come out of reset calibrating continuously.
        for (group, base) in TIMG.into_iter().enumerate() {
            let config = soc.regs.get(base + 0x68);
            soc.calibrate(group, config);
        }
        soc
    }

    pub fn now(&self, lines: &Lines) -> u64 {
        self.clock.at(lines.retired())
    }

    fn random(&mut self) -> u32 {
        // xorshift64*: a reproducible stand-in for the thermal noise source.
        self.random ^= self.random >> 12;
        self.random ^= self.random << 25;
        self.random ^= self.random >> 27;
        (self.random.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 32) as u32
    }

    // --- system timer: two 16 MHz counters, three comparators

    fn unit(&self, unit: usize, now: u64) -> u64 {
        self.units[unit].at(now, 16, 1000) & ((1 << 52) - 1)
    }

    fn systimer_write(&mut self, offset: u32, now: u64) {
        match offset {
            0x00 => {
                let conf = self.regs.get(SYSTIMER);
                for unit in 0..2 {
                    let running = conf & 1 << (30 - unit) != 0;
                    if running != self.units[unit].running {
                        self.units[unit] = Counter {
                            value: self.unit(unit, now),
                            since: now,
                            running,
                        };
                    }
                }
            }
            0x04 | 0x08 => {
                let unit = (offset as usize - 4) / 4;
                let value = self.unit(unit, now);
                self.regs
                    .set(SYSTIMER + 0x40 + 8 * unit as u32, (value >> 32) as u32);
                self.regs
                    .set(SYSTIMER + 0x44 + 8 * unit as u32, value as u32);
                self.regs.bits(SYSTIMER + offset, 1 << 29, true);
            }
            0x5c | 0x60 => {
                let unit = (offset as usize - 0x5c) / 4;
                let load = SYSTIMER + 0x0c + 8 * unit as u32;
                let value =
                    u64::from(self.regs.get(load)) << 32 | u64::from(self.regs.get(load + 4));
                self.units[unit] = Counter {
                    value,
                    since: now,
                    ..self.units[unit]
                };
            }
            0x50 | 0x54 | 0x58 => self.arm_target((offset as usize - 0x50) / 4, now),
            _ => {}
        }
    }

    fn target_conf(&self, target: usize) -> (usize, Option<u64>) {
        let conf = self.regs.get(SYSTIMER + 0x34 + 4 * target as u32);
        let period = u64::from(conf & 0x3ff_ffff);
        (
            (conf >> 31) as usize,
            (conf & 1 << 30 != 0).then_some(period),
        )
    }

    fn arm_target(&mut self, target: usize, now: u64) {
        let (unit, period) = self.target_conf(target);
        let at = SYSTIMER + 0x1c + 8 * target as u32;
        self.targets[target] = Some(match period {
            Some(period) => self.unit(unit, now) + period,
            None => u64::from(self.regs.get(at)) << 32 | u64::from(self.regs.get(at + 4)),
        });
    }

    fn systimer_deadline(&self, target: usize, now: u64) -> Option<u64> {
        let enabled = self.regs.get(SYSTIMER) & 1 << (24 - target) != 0;
        let at = self.targets[target].filter(|_| enabled)?;
        let (unit, _) = self.target_conf(target);
        if !self.units[unit].running {
            return None;
        }
        let left = at.saturating_sub(self.unit(unit, now));
        Some(now + ns_for(left, 16, 1000))
    }

    // --- timer groups: T0, the watchdog and slow-clock calibration

    fn timer_rate(&self, group: usize) -> (u64, u64) {
        let divider = u64::from(self.regs.get(TIMG[group]) >> 13 & 0xffff);
        (
            MHZ_XTAL,
            1000 * if divider == 0 { 0x1_0000 } else { divider },
        )
    }

    fn timg_write(&mut self, group: usize, offset: u32, now: u64) -> Result<(), String> {
        let base = TIMG[group];
        match offset {
            0x00 => {
                let config = self.regs.get(base);
                if config & 1 << 31 != 0 && config & 1 << 30 == 0 {
                    return Err("timer group T0 counting down is not modeled".into());
                }
                let (num, den) = self.timer_rate(group);
                let value = self.timers[group].at(now, num, den);
                self.timers[group] = Counter {
                    value,
                    since: now,
                    running: config >> 31 != 0,
                };
            }
            0x0c => {
                let (num, den) = self.timer_rate(group);
                let value = self.timers[group].at(now, num, den);
                self.regs.set(base + 0x04, value as u32);
                self.regs.set(base + 0x08, (value >> 32) as u32);
                self.regs.bits(base + 0x0c, 1 << 31, false);
            }
            0x20 => {
                let value = u64::from(self.regs.get(base + 0x1c)) << 32
                    | u64::from(self.regs.get(base + 0x18));
                self.timers[group] = Counter {
                    value,
                    since: now,
                    ..self.timers[group]
                };
            }
            0x48 => {
                let enabled = self.regs.get(base + 0x48) >> 31 != 0;
                let running = self.watchdogs[group].running;
                self.watchdogs[group].running = enabled.then(|| running.unwrap_or((0, now)));
            }
            0x60 => {
                if let Some(state) = &mut self.watchdogs[group].running {
                    *state = (0, now);
                }
            }
            0x68 => {
                let config = self.regs.get(base + 0x68);
                if config & (1 << 31 | 1 << 12) != 0 {
                    self.calibrate(group, config);
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Count crystal ticks over cycles of the clock PCR_CTRL_32K_CONF selects.
    fn calibrate(&mut self, group: usize, config: u32) {
        let base = TIMG[group];
        let select = self.regs.get(PCR + 0x130);
        let hz = match select & 7 {
            0 => SLOW_HZ,
            4 => FAST_HZ / (u64::from(select >> 8 & 0xff) + 1),
            // No 32 kHz crystal is fitted: the measurement times out.
            _ => {
                self.regs.bits(base + 0x80, 1, true);
                return;
            }
        };
        let ticks = u64::from(config >> 16 & 0x7fff) * MHZ_XTAL * 1_000_000 / hz;
        self.regs.set(base + 0x6c, (ticks as u32) << 7 | 1);
        self.regs.bits(base + 0x68, 1 << 15, true);
        self.regs.bits(base + 0x80, 1, false);
    }

    fn watchdog_deadline(&self, group: usize) -> Option<u64> {
        let (stage, since) = self.watchdogs[group].running?;
        let base = TIMG[group];
        let hold = u64::from(self.regs.get(base + 0x50 + 4 * u32::from(stage)));
        let prescale = u64::from(self.regs.get(base + 0x4c) >> 16).max(1);
        Some(since + ns_for(hold * prescale, MHZ_XTAL, 1000))
    }

    fn timer_deadline(&self, group: usize, now: u64) -> Option<u64> {
        let base = TIMG[group];
        if !self.timers[group].running || self.regs.get(base) & 1 << 10 == 0 {
            return None;
        }
        let alarm =
            u64::from(self.regs.get(base + 0x14)) << 32 | u64::from(self.regs.get(base + 0x10));
        let (num, den) = self.timer_rate(group);
        let left = alarm.saturating_sub(self.timers[group].at(now, num, den));
        Some(now + ns_for(left, num, den))
    }

    // --- the scheduler's view

    /// Run every device event due at `now`, then find the next one.
    pub fn advance(&mut self, now: u64, lines: &mut Lines) -> Result<(), String> {
        for target in 0..3 {
            if self
                .systimer_deadline(target, now)
                .is_some_and(|at| at <= now)
            {
                self.regs.bits(SYSTIMER + 0x68, 1 << target, true);
                let (_, period) = self.target_conf(target);
                self.targets[target] = match (period, self.targets[target]) {
                    (Some(period), Some(at)) if period != 0 => Some(at + period),
                    _ => None,
                };
            }
        }
        for group in 0..2 {
            let base = TIMG[group];
            if self.timer_deadline(group, now).is_some_and(|at| at <= now) {
                self.regs.bits(base + 0x74, 1, true);
                self.regs.bits(base, 1 << 10, false);
                if self.regs.get(base) & 1 << 29 != 0 {
                    self.timg_write(group, 0x20, now)?;
                }
            }
            if self.watchdog_deadline(group).is_some_and(|at| at <= now) {
                let (stage, _) = self.watchdogs[group].running.unwrap_or_default();
                // wdt stage actions: 0 off, 1 interrupt, 2 CPU, 3 system reset.
                match self.regs.get(base + 0x48) >> (29 - 2 * stage) & 3 {
                    0 => {}
                    1 => self.regs.bits(base + 0x74, 1 << 2, true),
                    _ => return Err(format!("timer group {group} watchdog reset")),
                }
                self.watchdogs[group].running = Some(((stage + 1) % 4, now));
            }
        }
        if self.next_sof <= now {
            self.regs.bits(USB + 0x08, 1 << 1, true);
            self.next_sof = now - now % SOF_NS + SOF_NS;
        }
        let space = Space {
            sram: &self.sram,
            flash: self.flash.as_ref(),
            mmu: &self.mmu,
        };
        self.modem.advance(now, &mut self.regs, &space)?;
        self.schedule(now);
        self.present(lines)
    }

    /// Recompute the next event after registers changed.
    fn schedule(&mut self, now: u64) {
        let mut next = self.modem.deadline().unwrap_or(u64::MAX);
        for target in 0..3 {
            next = next.min(self.systimer_deadline(target, now).unwrap_or(u64::MAX));
        }
        for group in 0..2 {
            next = next.min(self.timer_deadline(group, now).unwrap_or(u64::MAX));
            next = next.min(self.watchdog_deadline(group).unwrap_or(u64::MAX));
        }
        if self.regs.get(USB + 0x10) & 1 << 1 != 0 {
            next = next.min(self.next_sof);
        }
        self.deadline = next;
    }

    /// Drive each group's source from its raw and enable registers.
    fn present(&mut self, lines: &mut Lines) -> Result<(), String> {
        for &(raw, _, enable, _, source) in GROUPS {
            let status = self.regs.get(raw) & self.regs.get(enable);
            match source {
                TG_SOURCE | 59 => {
                    self.interrupts.drive(source, status & 1 != 0);
                    self.interrupts.drive(source + 1, status & 4 != 0);
                }
                SYSTIMER_SOURCE => {
                    for target in 0..3 {
                        self.interrupts
                            .drive(source + target, status & 1 << target != 0);
                    }
                }
                _ => self.interrupts.drive(source, status != 0),
            }
        }
        for (source, level) in self.crypto.sources(&self.regs) {
            self.interrupts.drive(source, level);
        }
        for (source, level) in self.modem.sources(&self.regs) {
            self.interrupts.drive(source, level);
        }
        self.interrupts.present(lines)
    }

    // --- documented registers

    fn register_read(&mut self, address: u32, now: u64) -> Result<u32, String> {
        for &(raw, status, enable, _, _) in GROUPS {
            if address == status {
                return Ok(self.regs.get(raw) & self.regs.get(enable));
            }
        }
        if Crypto::is_memory(address) {
            return Ok(self.regs.get(address));
        }
        if let Some(value) = Crypto::read(address) {
            return Ok(value);
        }
        match address {
            // An idle transmitter with an empty FIFO.
            a if UART.iter().any(|&uart| a == uart + 0x1c) => Ok(0xe000_c000),
            a if a == USB + 0x08 => {
                if self.next_sof <= now {
                    self.regs.bits(a, 1 << 1, true);
                    self.next_sof = now - now % SOF_NS + SOF_NS;
                }
                Ok(self.regs.get(a))
            }
            a if a == USB + 0x24 => Ok((now / SOF_NS) as u32 & 0x7ff),
            MMU_CONTENT => Ok(self.mmu[self.regs.get(MMU_INDEX) as usize % MMU_ENTRIES]),
            a if a == LPPERI + 0x08 || a == LPPERI + 0x28 => Ok(self.random()),
            // Cache operations complete at once: the emulated CPU is coherent.
            a if a == CACHE + 0x94 => Ok(self.regs.get(a) | 1 << 4),
            a if a == CACHE + 0xd4 || a == CACHE + 0x130 => Ok(self.regs.get(a) | 1 << 1),
            a if a == CACHE + 0x28 => {
                let value = self.regs.get(a);
                Ok(value & !(1 << 18) | (value >> 16 & 1) << 18)
            }
            a if (IO_MUX..IO_MUX + 0x100).contains(&a) => Ok(self.regs.get(a)),
            _ => self.regs.guest_read(address),
        }
    }

    fn register_write(
        &mut self,
        address: u32,
        value: u32,
        now: u64,
        lines: &mut Lines,
    ) -> Result<(), String> {
        if (IO_MUX..IO_MUX + 0x100).contains(&address) || Crypto::is_memory(address) {
            // io_mux_reg.h names these per pin; all fields are plain R/W.
            self.regs.set(address, value);
            return Ok(());
        }
        self.regs.guest_write(address, value)?;
        for &(raw, _, _, clear, _) in GROUPS {
            if address == clear {
                self.regs.bits(raw, value, false);
            }
        }
        let page = address & !0xfff;
        match address {
            a if UART.contains(&a) => {
                if a == UART[0] {
                    self.uart.push(value as u8);
                }
                self.regs.bits(a + 0x04, 1 << 1 | 1 << 14, true); // TXFIFO empty, TX done
            }
            a if UART.iter().any(|&uart| a == uart + 0x98) => self.regs.set(a, 0),
            USB => self.usb_fifo.push(value as u8),
            a if a == USB + 0x04 && value & 1 != 0 => {
                self.usb.append(&mut self.usb_fifo);
                self.regs.bits(USB + 0x08, 1 << 3, true);
            }
            MMU_CONTENT => {
                let entry = self.regs.get(MMU_INDEX) as usize;
                if entry >= MMU_ENTRIES {
                    return Err(format!("MMU entry {entry} out of range"));
                }
                if self.mmu[entry] != value {
                    self.mmu[entry] = value;
                    self.remaps.push(Remap { entry, value });
                    lines.yield_now();
                }
            }
            SPI1 => {
                let flash = self.flash.as_mut().ok_or("no flash behind SPI1")?;
                flash.command(&mut self.regs)?;
            }
            a if a == EFUSE + 0x1d8 => self.regs.set(a, 0),
            a if a == LP_TIMER + 0x10 && value & 1 << 27 != 0 => {
                let ticks = (u128::from(now) * u128::from(SLOW_HZ) / 1_000_000_000) as u64;
                for word in 0..2 {
                    let old = self.regs.get(LP_TIMER + 0x14 + 4 * word);
                    self.regs.set(LP_TIMER + 0x1c + 4 * word, old);
                    self.regs
                        .set(LP_TIMER + 0x14 + 4 * word, (ticks >> (32 * word)) as u32);
                }
            }
            a if a == LP_AON + 0x34 && value >> 31 != 0 => {
                return Err("guest requested a system reset".into());
            }
            a if a == LP_AON + 0x38 && value & 1 << 28 != 0 => {
                return Err("guest requested a CPU reset".into());
            }
            a if a == PCR + 0x110 || a == PCR + 0x118 => {
                let source = self.regs.get(PCR + 0x110) >> 16 & 3;
                let divider = u64::from(self.regs.get(PCR + 0x118) & 0xff) + 1;
                // PCR_SOC_CLK_SEL: crystal, fast RC, PLL 160 MHz, PLL 240 MHz.
                let mhz = [MHZ_XTAL, 20, 160, 240][source as usize] / divider;
                self.clock.anchor(lines.retired(), now);
                self.clock.mhz = mhz.max(1);
                lines.yield_now();
            }
            _ if (DMA..DMA + 0x1000).contains(&address)
                || (0x6008_8000..0x6008_c000).contains(&address) =>
            {
                let space = Space {
                    sram: &self.sram,
                    flash: self.flash.as_ref(),
                    mmu: &self.mmu,
                };
                if page == DMA {
                    self.dma.written(address, value, &mut self.regs, &space)?;
                } else {
                    self.crypto
                        .written(address, value, &mut self.regs, &mut self.dma, &space)?;
                }
            }
            _ if page == SYSTIMER => self.systimer_write(address - SYSTIMER, now),
            _ if page == TIMG[0] => self.timg_write(0, address - TIMG[0], now)?,
            _ if page == TIMG[1] => self.timg_write(1, address - TIMG[1], now)?,
            _ => {}
        }
        Ok(())
    }

    /// Resolve an MMU entry to its memory and byte offset.
    pub fn backing(&self, value: u32) -> Option<(&Memory, usize, bool)> {
        let flash = self.flash.as_ref()?;
        let offset = (value & 0x1ff) as usize * MMU_PAGE as usize;
        let psram = value & MMU_PSRAM != 0;
        let memory = if psram { &flash.psram } else { &flash.memory };
        (value & MMU_VALID != 0 && offset < memory.len()).then_some((memory, offset, psram))
    }
}

/// Every MMIO window of the chip, in whole pages.
pub const WINDOWS: &[(u32, u32)] = &[
    (crate::interrupts::CLIC, 0x2000),
    (0x6000_0000, 0x1_b000),
    (0x6008_0000, 0x1_b000),
    (0x600a_0000, 0x1_5000),
    (0x600c_0000, 0x1_0000),
];

impl Bus for Soc {
    fn read(&mut self, address: u32, size: u32, lines: &mut Lines) -> Result<u64, String> {
        if Interrupts::claims(address) {
            return self.interrupts.read(address, size);
        }
        if address & !0xfff == SPI2 {
            return self.spi2.read(address - SPI2, size);
        }
        let now = self.now(lines);
        let word = address & !3;
        let value = if Modem::claims(address) {
            self.modem.read(word, now, &mut self.regs)?
        } else {
            self.register_read(word, now)?
        };
        extract(value, address, size).map(u64::from)
    }

    fn write(
        &mut self,
        address: u32,
        size: u32,
        value: u64,
        lines: &mut Lines,
    ) -> Result<(), String> {
        if Interrupts::claims(address) {
            return self.interrupts.write(address, size, value, lines);
        }
        if address & !0xfff == SPI2 {
            return self.spi2.write(address - SPI2, size, value);
        }
        let now = self.now(lines);
        let word = address & !3;
        let value = merge(self.regs.get(word), address, size, value as u32)?;
        if Modem::claims(address) {
            let space = Space {
                sram: &self.sram,
                flash: self.flash.as_ref(),
                mmu: &self.mmu,
            };
            self.modem.write(word, value, now, &mut self.regs, &space)?;
        } else {
            self.register_write(word, value, now, lines)?;
        }
        let before = self.deadline;
        self.schedule(now);
        if self.deadline < before {
            lines.yield_now();
        }
        self.present(lines)
    }
}
