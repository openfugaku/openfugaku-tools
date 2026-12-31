//! A stepper-motor driver IC behind an SPI controller that reports on GPIO
//! input pads: the X100V's leaf-shutter driver and its focus and iris driver.
//!
//! The firmware writes 16-bit words whose top four bits select a register.
//! The driver never answers on its data output (it reads the declared idle
//! level). It reports through output pads wired to GPIO inputs, which the
//! board routes to interrupt inputs:
//!
//! - A move: a word whose register is `register` and whose `count_mask` bits
//!   are non-zero starts a move of that many counts. When it ends, after
//!   `ticks_per_count` per count, the driver pulses its `done` pad for
//!   `pulse_ticks`.
//! - A clock: the first word matching `mask`/`value` with a non-zero
//!   `count_mask` field starts a pad that runs freely from then on, pulsed
//!   for `pulse_ticks` once per `period_ticks`. This is the declared stand-in
//!   for the driver's step-block output while the lens moves; its physical
//!   timing is unmeasured.
//!
//! The driver consumes only the words it receives and guest time.
use crate::spi::Input;
use fujimod_emulator_devices::checkpoint::Checkpoint;
use fujimod_emulator_ip::socionext::gpio::SharedPins;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const KIND: &str = "xp4-motor-driver";
/// Longest declared interval: one virtual second at 1 GHz.
const MAX_TICKS: u64 = 1_000_000_000;

/// A GPIO input pad the driver drives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pad {
    pub port: usize,
    pub pin: usize,
    /// Level of the pad while the driver asserts it.
    pub active_high: bool,
}

/// A counted move that pulses `done` when it ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Move {
    /// Register: the word's top four bits.
    pub register: u8,
    /// The word's count bits.
    pub count_mask: u16,
    pub ticks_per_count: u64,
    pub pulse_ticks: u64,
    pub done: Pad,
}

/// A free-running pad started by the first matching word.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Clock {
    pub mask: u16,
    pub value: u16,
    /// Bits of which at least one must be set to start the clock.
    pub count_mask: u16,
    pub period_ticks: u64,
    pub pulse_ticks: u64,
    pub pad: Pad,
}

/// Declared wiring of one driver.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// SPI controller base.
    pub base: u64,
    /// Data input level; the driver never drives it.
    pub idle: bool,
    #[serde(default)]
    pub moves: Vec<Move>,
    #[serde(default)]
    pub clocks: Vec<Clock>,
}

impl Config {
    fn validate(&self) -> Result<(), String> {
        let pad = |p: &Pad| p.port < 16 && p.pin < 16;
        let ticks = |t: u64| (1..=MAX_TICKS).contains(&t);
        let moves = self.moves.iter().all(|m| {
            m.register < 16
                && m.count_mask != 0
                && m.count_mask & 0xf000 == 0
                && ticks(m.ticks_per_count)
                && ticks(m.pulse_ticks)
                && pad(&m.done)
        });
        let clocks = self.clocks.iter().all(|c| {
            c.value & !c.mask == 0
                && c.count_mask != 0
                && ticks(c.period_ticks)
                && pad(&c.pad)
                && ticks(c.pulse_ticks)
                && c.pulse_ticks < c.period_ticks
        });
        if !moves || !clocks || (self.moves.is_empty() && self.clocks.is_empty()) {
            return Err("invalid XP4 motor driver wiring".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    /// Tick of each clock's next scheduled period, once started.
    next: Vec<Option<u64>>,
}

pub struct MotorDriver {
    config: Config,
    pins: SharedPins,
    state: State,
}

impl MotorDriver {
    pub fn new(pins: SharedPins, config: Config) -> Result<Self, String> {
        config.validate()?;
        let clocks = config.clocks.len();
        Ok(Self {
            config,
            pins,
            state: State {
                next: vec![None; clocks],
            },
        })
    }

    fn drive(&self, at: u64, pad: Pad, asserted: bool) -> Result<(), String> {
        let mut pins = self.pins.lock().map_err(|_| "GPIO pins poisoned")?;
        pins.drive_input(at, pad.port, pad.pin, asserted == pad.active_high)
    }

    /// Schedule clock `index`'s period starting at `at`.
    fn period(&mut self, index: usize, at: u64) -> Result<(), String> {
        let clock = self.config.clocks[index];
        self.drive(at, clock.pad, true)?;
        self.drive(at + clock.pulse_ticks, clock.pad, false)?;
        self.state.next[index] = Some(at + clock.period_ticks);
        Ok(())
    }

    fn word(&mut self, tx: u16, tick: u64) -> Result<(), String> {
        for m in self.config.moves.clone() {
            let count = tx & m.count_mask;
            if (tx >> 12) as u8 == m.register && count != 0 {
                let shift = m.count_mask.trailing_zeros();
                let done = tick + u64::from(count >> shift) * m.ticks_per_count;
                self.drive(done, m.done, true)?;
                self.drive(done + m.pulse_ticks, m.done, false)?;
            }
        }
        for index in 0..self.config.clocks.len() {
            let clock = self.config.clocks[index];
            if self.state.next[index].is_none()
                && tx & clock.mask == clock.value
                && tx & clock.count_mask != 0
            {
                self.period(index, tick + clock.period_ticks)?;
            }
        }
        Ok(())
    }

    fn check(&self, state: &State) -> Result<(), String> {
        if state.next.len() != self.config.clocks.len() {
            return Err("XP4 motor driver state differs from its wiring".into());
        }
        Ok(())
    }
}

impl Input for MotorDriver {
    fn exchange(&mut self, bits: u32, tx: u16, tick: u64) -> Result<u16, String> {
        if bits != 16 {
            return Err("XP4 motor driver requires 16-bit serial words".into());
        }
        self.word(tx, tick)?;
        Ok(if self.config.idle { u16::MAX } else { 0 })
    }
    fn next_deadline(&self) -> Option<u64> {
        self.state.next.iter().flatten().min().copied()
    }
    /// Each clock keeps one period scheduled ahead on the pads.
    fn advance(&mut self, tick: u64) {
        for index in 0..self.config.clocks.len() {
            while let Some(at) = self.state.next[index].filter(|at| *at <= tick) {
                if self.period(index, at).is_err() {
                    self.state.next[index] = None;
                }
            }
        }
    }
    fn checkpoint(&self) -> Result<Checkpoint, String> {
        Checkpoint::encode(KIND, &self.state)
    }
    fn validate_checkpoint(&self, data: &Checkpoint) -> Result<(), String> {
        self.check(&data.decode(KIND)?)
    }
    fn restore_checkpoint(&mut self, data: &Checkpoint) -> Result<(), String> {
        let state: State = data.decode(KIND)?;
        self.check(&state)?;
        self.state = state;
        Ok(())
    }
    fn save(&self) -> Value {
        serde_json::json!({"kind": KIND, "state": self.state})
    }
    fn restore(&mut self, value: &Value) -> Result<(), String> {
        let state: State = serde_json::from_value(value["state"].clone())
            .map_err(|error| format!("XP4 motor driver state: {error}"))?;
        self.check(&state)?;
        self.state = state;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fujimod_emulator_ip::socionext::gpio::Pins;

    fn shutter() -> Config {
        Config {
            base: 0xfff34000,
            idle: false,
            moves: vec![Move {
                register: 0xa,
                count_mask: 0x3ff,
                ticks_per_count: 100,
                pulse_ticks: 10,
                done: Pad {
                    port: 12,
                    pin: 8,
                    active_high: true,
                },
            }],
            clocks: vec![],
        }
    }

    #[test]
    fn a_move_pulses_its_done_pad_when_it_ends() {
        let pins = Pins::new([0; 16]);
        let mut driver = MotorDriver::new(pins.clone(), shutter()).unwrap();
        assert_eq!(driver.exchange(16, 0xa000, 5), Ok(0));
        assert!(pins.lock().unwrap().pending_inputs().is_empty());
        driver.exchange(16, 0xa004, 1000).unwrap();
        let pending = pins.lock().unwrap().pending_inputs().to_vec();
        assert_eq!(
            pending.iter().map(|c| (c.at, c.high)).collect::<Vec<_>>(),
            vec![(1400, true), (1410, false)]
        );
        assert_eq!(
            driver.exchange(8, 0, 0),
            Err("XP4 motor driver requires 16-bit serial words".into())
        );
    }

    #[test]
    fn a_clock_starts_once_and_keeps_one_period_ahead() {
        let pins = Pins::new([0xffff; 16]);
        let mut config = shutter();
        config.moves.clear();
        config.clocks = vec![Clock {
            mask: 0xfe00,
            value: 0x2c00,
            count_mask: 0x1ff,
            period_ticks: 50,
            pulse_ticks: 5,
            pad: Pad {
                port: 7,
                pin: 8,
                active_high: false,
            },
        }];
        let mut driver = MotorDriver::new(pins.clone(), config).unwrap();
        driver.exchange(16, 0x2c00, 0).unwrap();
        assert_eq!(driver.next_deadline(), None);
        driver.exchange(16, 0x2c04, 100).unwrap();
        assert_eq!(driver.next_deadline(), Some(200));
        driver.exchange(16, 0x2c04, 120).unwrap();
        assert_eq!(driver.next_deadline(), Some(200));
        driver.advance(200);
        assert_eq!(driver.next_deadline(), Some(250));
        let changes: Vec<_> = pins
            .lock()
            .unwrap()
            .pending_inputs()
            .iter()
            .map(|c| (c.at, c.high))
            .collect();
        assert_eq!(
            changes,
            vec![(150, false), (155, true), (200, false), (205, true)]
        );
        let saved = driver.checkpoint().unwrap();
        driver.validate_checkpoint(&saved).unwrap();
        driver.restore_checkpoint(&saved).unwrap();
        // The running clocks survive a JSON save; a driver wired with other clocks refuses them.
        let json = driver.save();
        let mut copy = MotorDriver::new(pins.clone(), driver.config.clone()).unwrap();
        copy.restore(&json).unwrap();
        assert_eq!(copy.next_deadline(), Some(250));
        let mut other = MotorDriver::new(pins, shutter()).unwrap();
        assert!(other.validate_checkpoint(&saved).is_err());
        assert!(other.restore_checkpoint(&saved).is_err());
        assert!(other.restore(&json).is_err());
        assert_eq!(other.next_deadline(), None);
    }

    #[test]
    fn wiring_is_validated() {
        let mut bad = shutter();
        bad.moves[0].count_mask = 0xf000;
        assert!(MotorDriver::new(Pins::new([0; 16]), bad).is_err());
        let mut empty = shutter();
        empty.moves.clear();
        assert!(MotorDriver::new(Pins::new([0; 16]), empty).is_err());
    }
}
