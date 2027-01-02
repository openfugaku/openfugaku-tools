//! A flash microcontroller in its serial programming mode, as X-H1 2.15's
//! updater programs one (static analysis of the camera side; not measured).
//!
//! The framing and command numbers are those of Renesas' RL78 serial
//! programming protocol, which the updater's requests match; the chip itself
//! is not identified. Reset released while the boot pin is high enters
//! programming mode; reset released while it is low starts the program,
//! which this model does not run.
//!
//! - A command frame is 01, length, command, data, sum, 03; a data frame is
//!   02, length (0 means 256), data, sum, and 03 after the last part of a
//!   block or 17 before it. The sum makes the bytes from the length on add to
//!   zero. Replies are data frames that end in 03.
//! - 9a sets the baud rate (three reply bytes, of which the updater checks
//!   the first), 00 resets, 32 checks a range for blank flash, 22 erases a
//!   1 KiB block, 40 programs and 13 verifies a range. Programming and
//!   verification take the range in 256-byte data frames, each answered with
//!   two status bytes; programming adds one more status frame at the end.
//!
//! A frame with a wrong sum, end or order is refused. The flash starts as
//! zeros, which is not blank, so the first update erases it. Reply delays
//! are declared.
use fujimod_emulator_ip::socionext::gpio::{OutputWatcher, Pins, SharedPins};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

const BLOCK: usize = 0x400;
const PART: usize = 0x100;
const COMMAND: u8 = 1;
const DATA: u8 = 2;
const LAST: u8 = 3;
const MORE: u8 = 0x17;
const ACK: u8 = 6;
const PARAMETER_ERROR: u8 = 5;
const VERIFY_ERROR: u8 = 0x0f;
const NOT_BLANK: u8 = 0x1b;

/// The outputs that hold the chip in reset and select programming mode,
/// as GPIO bank and pin; both act while high.
#[derive(Clone, Copy, Debug)]
pub struct Wiring {
    pub reset: (usize, usize),
    pub boot: (usize, usize),
}
#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub wiring: Wiring,
    /// Flash size in 1 KiB blocks.
    pub blocks: usize,
    /// Ticks from the end of a frame to the start of its reply.
    pub reply_ticks: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    /// The chip runs its own program.
    #[default]
    Running,
    Reset,
    Programming,
}
/// A range the data frames that follow belong to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Range {
    at: usize,
    end: usize,
    verify: bool,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    mode: Mode,
    frame: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    range: Option<Range>,
    flash: Vec<u8>,
}

/// One frame of `kind` around `data`.
pub fn frame(kind: u8, data: &[u8], end: u8) -> Vec<u8> {
    let mut out = vec![kind, data.len() as u8];
    out.extend_from_slice(data);
    let sum = out[1..].iter().fold(0u8, |sum, b| sum.wrapping_sub(*b));
    out.extend([sum, end]);
    out
}

pub struct Programmer {
    options: Options,
    state: State,
}
impl Programmer {
    /// Connects the chip's reset and boot pins to the GPIO banks.
    pub fn connect(pins: &SharedPins, options: Options) -> Result<Arc<Mutex<Self>>, String> {
        let Wiring { reset, boot } = options.wiring;
        if reset == boot
            || [reset, boot]
                .iter()
                .any(|(port, pin)| *port >= 16 || *pin >= 16)
            || !(1..=0x4000).contains(&options.blocks)
            || options.reply_ticks == 0
            || options.reply_ticks > 1 << 32
        {
            return Err("Invalid flash microcontroller wiring, size or timing".into());
        }
        let model = Arc::new(Mutex::new(Self {
            options,
            state: State {
                flash: vec![0; options.blocks * BLOCK],
                ..State::default()
            },
        }));
        pins.lock()
            .map_err(|_| "GPIO pins poisoned")?
            .watch(0, model.clone());
        Ok(model)
    }
    pub fn state(&self) -> &State {
        &self.state
    }
    pub fn check(&self, state: &State) -> Result<(), String> {
        let size = self.state.flash.len();
        if state.flash.len() != size
            || state.frame.len() > PART + 4
            || state
                .range
                .is_some_and(|range| range.at >= range.end || range.end > size)
        {
            return Err("Invalid flash microcontroller checkpoint".into());
        }
        Ok(())
    }
    pub fn restore(&mut self, state: State) -> Result<(), String> {
        self.check(&state)?;
        self.state = state;
        Ok(())
    }
    /// One character from the body. Returns the reply and the ticks before
    /// it once the frame is complete.
    pub fn receive(&mut self, byte: u8) -> Result<Option<(u64, Vec<u8>)>, String> {
        if self.state.mode != Mode::Programming {
            return Err("Serial data for a microcontroller outside its programming mode".into());
        }
        self.state.frame.push(byte);
        let Some(&length) = self.state.frame.get(1) else {
            return Ok(None);
        };
        let length = if length == 0 {
            PART
        } else {
            usize::from(length)
        };
        if self.state.frame.len() < length + 4 {
            return Ok(None);
        }
        let packet = std::mem::take(&mut self.state.frame);
        let data = &packet[2..2 + length];
        if packet != frame(packet[0], data, packet[length + 3]) {
            return Err("Serial programming frame with a wrong sum".into());
        }
        let reply = match (packet[0], packet[length + 3]) {
            (COMMAND, LAST) => self.command(data[0], &data[1..])?,
            (DATA, end @ (LAST | MORE)) => self.data(data, end == LAST)?,
            _ => return Err("Serial programming frame with a wrong header or end".into()),
        };
        Ok(Some((self.options.reply_ticks, reply)))
    }
    fn command(&mut self, command: u8, data: &[u8]) -> Result<Vec<u8>, String> {
        if self.state.range.is_some() {
            return Err("Serial programming command inside a data transfer".into());
        }
        let word = |at: usize| {
            usize::from(data[at]) | usize::from(data[at + 1]) << 8 | usize::from(data[at + 2]) << 16
        };
        let size = self.state.flash.len();
        let status = |status: u8| Ok(frame(DATA, &[status], LAST));
        // The range of a command that names one, in whole blocks.
        let range = |bytes: usize| {
            let (at, end) = (
                word(0),
                if bytes == 3 {
                    word(0) + BLOCK
                } else {
                    word(3) + 1
                },
            );
            (at < end && end <= size && at.is_multiple_of(BLOCK) && end.is_multiple_of(BLOCK))
                .then_some((at, end))
        };
        match (command, data.len()) {
            (0x9a, 2) => Ok(frame(DATA, &[ACK, 0, 0], LAST)),
            (0x00, 0) => status(ACK),
            (0x32, 7) => status(match range(6) {
                Some((at, end)) if self.state.flash[at..end].iter().all(|b| *b == 0xff) => ACK,
                Some(_) => NOT_BLANK,
                None => PARAMETER_ERROR,
            }),
            (0x22, 3) => status(match range(3) {
                Some((at, end)) => {
                    self.state.flash[at..end].fill(0xff);
                    ACK
                }
                None => PARAMETER_ERROR,
            }),
            (0x40 | 0x13, 6) => status(match range(6) {
                Some((at, end)) => {
                    self.state.range = Some(Range {
                        at,
                        end,
                        verify: command == 0x13,
                    });
                    ACK
                }
                None => PARAMETER_ERROR,
            }),
            _ => Err(format!(
                "Undeclared serial programming command {command:02x} with {} data bytes",
                data.len()
            )),
        }
    }
    fn data(&mut self, data: &[u8], last: bool) -> Result<Vec<u8>, String> {
        let Some(range) = self.state.range else {
            return Err("Serial programming data without a command".into());
        };
        let end = range.at + data.len();
        if end > range.end || last != (end == range.end) {
            return Err("Serial programming data differs from its range".into());
        }
        let flash = &mut self.state.flash[range.at..end];
        let status = if range.verify {
            if flash == data { ACK } else { VERIFY_ERROR }
        } else if flash.iter().all(|b| *b == 0xff) {
            flash.copy_from_slice(data);
            ACK
        } else {
            return Err("Serial programming over flash that is not erased".into());
        };
        self.state.range = (!last).then_some(Range { at: end, ..range });
        let mut reply = frame(DATA, &[ACK, status], LAST);
        if last && !range.verify {
            reply.extend(frame(DATA, &[ACK], LAST));
        }
        Ok(reply)
    }
}
impl OutputWatcher for Programmer {
    fn output_changed(&mut self, pins: &mut Pins, port: usize, pin: usize, high: bool, _now: u64) {
        let Wiring { reset, boot } = self.options.wiring;
        if (port, pin) != reset {
            return;
        }
        self.state.frame.clear();
        self.state.range = None;
        self.state.mode = if high {
            Mode::Reset
        } else if pins.output(boot.0, boot.1).0 {
            Mode::Programming
        } else {
            Mode::Running
        };
    }
}
