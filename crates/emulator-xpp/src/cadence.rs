//! The imaging frame period, shared by every unit that works once per frame.
//!
//! In photo live view the display paces the sensor, and the declared period
//! holds. In movie modes the sensor runs free: the imaging control page then
//! holds the clocks of a line and the lines of a frame, and their product at
//! the sensor clock is the period. X-H1 2.15 programs 660 x 1820 clocks for
//! Full HD 59.94P and 800 x 3750 for 4K 24P, which at 72 MHz are 59.94 and
//! 24.00 frames a second; +0x1cc bit 0 is set in photo live view and clear in
//! both movie modes. Units keep one phase: frames start at the multiples of
//! the current period. Behind its Q menu X-H1 2.15 also clears the bit, with
//! 666 x 1803 clocks, 59.96 frames a second.
//!
//! The frame pulse reaches the sensor through a pad. Switching the pad from
//! its peripheral function to a general-purpose output that is high withholds
//! the pulse, and the sensor keeps exposing until the next one it receives.
//! X-T2 4.41 slows its live view this way: at each sensor frame (0x184affc) it
//! computes the display frames to skip and holds the pad (0x1872f18), the
//! display frame interrupt counts them (0x184fd48), and the last one releases
//! the pad (0x1872f4c). X-H1 2.15 and X-T20 2.11 write the same pad. X-T20
//! cameras run live-view phases of 3 and 6 frame periods. A sensor that runs
//! free of the display takes the pulse in its live view mode only: X-H1 2.15
//! also parks the pad high while it takes a photo, and waits for the frames of
//! a sensor that keeps running.
//!
//! The sensor takes its shutter and gain at a pulse: X-T2 4.41 programs the
//! shutter of a slowed frame during the frame before it. The shutter holds for
//! the frame that starts, the gain already for the one that ended, which is
//! read next: X-H1 2.15 changes the digital gain of a picture and the sensor
//! gain together, and the picture keeps its brightness.
//!
//! A sensor in standby takes no light. X-H1 2.15 shows 5 frames a second in
//! the viewfinder this way: it withholds the pulse for ten periods, sets the
//! standby bit during the second and clears it for the last one, and programs
//! the shutter of a single period.
use crate::imaging::SensorShutter;
use fujimod_emulator_ip::socionext::gpio::SharedPins;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// Device ticks a second.
pub(crate) const TICKS_PER_SECOND: u64 = 48_000_000;
const COUNT_MASK: u32 = 0x3fff;

/// Offsets in the imaging control page of the words that time a free-running
/// sensor, and the clock they count.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FreeRunning {
    /// Bit 0 is set while the display paces the sensor.
    pub synchronize: u16,
    pub line_clocks: u16,
    pub lines: u16,
    pub hertz: u64,
}
impl FreeRunning {
    pub fn valid(&self, window: u64) -> bool {
        self.hertz != 0
            && [self.synchronize, self.line_clocks, self.lines]
                .iter()
                .all(|o| o & 3 == 0 && u64::from(*o) < window)
    }
    /// Period in ticks of the programmed frame, or 0 while the display paces it.
    pub fn period(&self, word: impl Fn(u64) -> u32) -> u64 {
        if word(self.synchronize.into()) & 1 != 0 {
            return 0;
        }
        self.lines_ticks(&word, (word(self.lines.into()) & COUNT_MASK).into())
    }
    /// Ticks the sensor takes for `lines` of its lines.
    pub fn lines_ticks(&self, word: impl Fn(u64) -> u32, lines: u64) -> u64 {
        let clocks = u64::from(word(self.line_clocks.into()) & COUNT_MASK);
        clocks * lines * TICKS_PER_SECOND / self.hertz
    }
}

/// The pad that carries the display's frame pulse to the sensor.
pub struct FramePad {
    pins: SharedPins,
    bank: usize,
    pin: usize,
}
/// General-purpose bank registers that select the function of pins 0..7 and
/// 8..15, two bits a pin; 0 is the general-purpose output.
const FUNCTION: usize = 3;
const PINS_A_FUNCTION_REGISTER: usize = 8;
impl FramePad {
    pub fn new(pins: SharedPins, bank: usize, pin: usize) -> Result<Self, String> {
        if bank >= 16 || pin >= 16 {
            return Err("Invalid sensor frame pulse pad".into());
        }
        Ok(Self { pins, bank, pin })
    }
    /// Whether the pad withholds the pulse from the sensor.
    fn held(&self) -> bool {
        let pins = self.pins.lock().expect("GPIO pins poisoned");
        let function = pins.register(self.bank, FUNCTION + self.pin / PINS_A_FUNCTION_REGISTER)
            >> (2 * (self.pin % PINS_A_FUNCTION_REGISTER));
        function & 3 == 0 && pins.output(self.bank, self.pin).0
    }
}

/// Shutter and gain the firmware programmed for the sensor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Programmed {
    /// The control page's frame length word.
    pub frame: u32,
    pub free_running: bool,
    pub start: u32,
    pub code: u32,
}

/// The sensor frame that ended last and the one it exposes now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Frames {
    /// Tick at which one ended and the other started.
    last: u64,
    /// Display frames the ended one took light for.
    spans: u32,
    /// Whether the sensor is in standby, and the tick it last left it.
    standby: bool,
    woke: u64,
    ended: Option<Programmed>,
    exposing: Option<Programmed>,
}

#[derive(Default)]
struct Shared {
    /// Period of a free-running sensor in ticks; 0 while the declared one holds.
    free: AtomicU64,
    /// The sensor is in its live view mode, which takes the frame pulse.
    live_view: AtomicBool,
    pad: OnceLock<FramePad>,
    frames: Mutex<Frames>,
    shutter: OnceLock<SensorShutter>,
    programmed: Mutex<Option<Programmed>>,
}

/// The sensor's frames, shared by the units that work once per frame.
#[derive(Clone, Default)]
pub struct Cadence(Option<Arc<Shared>>);
impl Cadence {
    pub fn shared() -> Self {
        Self(Some(Arc::default()))
    }
    /// Let `pad` withhold the display's frame pulse.
    pub fn hold_with(&self, pad: FramePad) -> Result<(), String> {
        let shared = self.0.as_ref().ok_or("A frame pulse pad needs a cadence")?;
        shared
            .pad
            .set(pad)
            .map_err(|_| "Repeated sensor frame pulse pad".into())
    }
    /// The free-running period (0 while the display paces the sensor) and
    /// whether the sensor is in its live view mode.
    pub fn set(&self, period: u64, live_view: bool) {
        if let Some(shared) = &self.0 {
            shared.free.store(period, Ordering::Relaxed);
            shared.live_view.store(live_view, Ordering::Relaxed);
        }
    }
    /// Whether the sensor gets no pulse from the frame starting now: it keeps
    /// exposing, and no unit finishes a frame.
    pub fn held(&self) -> bool {
        self.0.as_ref().is_some_and(|shared| {
            (shared.free.load(Ordering::Relaxed) == 0 || shared.live_view.load(Ordering::Relaxed))
                && shared.pad.get().is_some_and(FramePad::held)
        })
    }
    /// A sensor frame ends at `now` and the next one starts. Every unit that
    /// works on the ended one reports it, in any order.
    pub fn frame(&self, declared: u64, now: u64) {
        if let Some(shared) = &self.0 {
            let mut frames = shared.frames.lock().expect("sensor frames poisoned");
            if frames.last != now {
                let spans = match frames.last.max(frames.woke) {
                    0 => 1,
                    start => (now.saturating_sub(start) / self.period(declared)).max(1),
                };
                *frames = Frames {
                    standby: frames.standby,
                    woke: frames.woke,
                    last: now,
                    spans: u32::try_from(spans).unwrap_or(u32::MAX),
                    ended: frames.exposing,
                    exposing: *shared.programmed.lock().expect("exposure poisoned"),
                };
            }
        }
    }
    /// The sensor enters or leaves standby at `now`.
    pub fn standby(&self, standby: bool, now: u64) {
        if let Some(shared) = &self.0 {
            let mut frames = shared.frames.lock().expect("sensor frames poisoned");
            if frames.standby && !standby {
                frames.woke = now;
            }
            frames.standby = standby;
        }
    }
    pub fn frames(&self) -> Frames {
        self.0.as_ref().map_or_else(Frames::default, |shared| {
            *shared.frames.lock().expect("sensor frames poisoned")
        })
    }
    pub fn restore_frames(&self, frames: Frames) {
        if let Some(shared) = &self.0 {
            *shared.frames.lock().expect("sensor frames poisoned") = frames;
        }
    }
    /// The next frame starts with `programmed`, exposed through `shutter`.
    pub fn program(&self, shutter: SensorShutter, programmed: Programmed) {
        if let Some(shared) = &self.0 {
            shared.shutter.get_or_init(|| shutter);
            *shared.programmed.lock().expect("exposure poisoned") = Some(programmed);
        }
    }
    /// Exposure of the frame that ended last, in the units of the published
    /// value; `None` while no sensor frames are counted.
    pub fn exposure(&self) -> Option<u32> {
        let shutter = self.0.as_ref()?.shutter.get()?;
        let frames = self.frames();
        let p = frames.ended?;
        // The gain applies as the frame is read, which starts at its end.
        let code = frames.exposing.map_or(p.code, |next| next.code);
        Some(shutter.exposure(p.frame, p.free_running, frames.spans, p.start, code))
    }
    pub fn period(&self, declared: u64) -> u64 {
        match self
            .0
            .as_ref()
            .map(|shared| shared.free.load(Ordering::Relaxed))
        {
            None | Some(0) => declared,
            Some(free) => free,
        }
    }
    /// The first frame after `at`.
    pub fn after(&self, declared: u64, at: u64) -> Option<u64> {
        let period = self.period(declared);
        (at / period).checked_add(1)?.checked_mul(period)
    }
    /// The first whole frame's end for a unit started at `now`.
    pub fn first_whole(&self, declared: u64, now: u64) -> Option<u64> {
        let period = self.period(declared);
        now.div_ceil(period).checked_add(1)?.checked_mul(period)
    }
    /// Whether a checkpoint may hold `at` as a frame: with a cadence another
    /// device restores the period, so only its presence is checked.
    pub fn holds(&self, declared: u64, at: u64) -> bool {
        at != 0 && (self.0.is_some() || at.is_multiple_of(declared))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_free_running_sensor_sets_the_period_until_the_display_paces_it() {
        let free = FreeRunning {
            synchronize: 0x1cc,
            line_clocks: 0x1d4,
            lines: 0x1dc,
            hertz: 72_000_000,
        };
        assert!(free.valid(0x1000));
        assert!(
            !FreeRunning {
                lines: 0x1000,
                ..free
            }
            .valid(0x1000)
        );
        let period = |synchronize, clocks, lines| {
            free.period(|offset| match offset {
                0x1cc => synchronize,
                0x1d4 => clocks,
                0x1dc => lines,
                _ => unreachable!(),
            })
        };
        assert_eq!(period(1, 0x001b_029a, 0x0002_3fac), 0);
        assert_eq!(period(0, 0x001b_0294, 0x0002_071c), 800_800);
        assert_eq!(period(0, 0x001b_0320, 0x0002_0ea6), 2_000_000);
        assert_eq!(period(0, 0, 0), 0);
        // The 3016 lines X-H1 2.15 reads of a 4K frame leave a fifth of it.
        assert_eq!(free.lines_ticks(|_| 0x001b_0320, 3016), 1_608_533);

        let cadence = Cadence::shared();
        let unit = cadence.clone();
        assert_eq!(unit.after(800, 1600), Some(2400));
        assert_eq!(unit.first_whole(800, 0), Some(800));
        assert_eq!(unit.first_whole(800, 1), Some(1600));
        assert_eq!(unit.first_whole(800, 800), Some(1600));
        cadence.set(2000, false);
        assert_eq!(unit.after(800, 1600), Some(2000));
        assert_eq!(unit.after(800, 2000), Some(4000));
        cadence.set(0, false);
        assert_eq!(unit.period(800), 800);
        assert!(unit.holds(800, 2000));
        assert!(!Cadence::default().holds(800, 2000));
        assert_eq!(Cadence::default().after(800, u64::MAX), None);
    }

    #[test]
    fn a_held_pulse_lengthens_the_sensor_frame_and_its_exposure() {
        use fujimod_emulator_devices::test_host::{TestHost, write};
        use fujimod_emulator_ip::socionext::gpio::{Gpio, Pins};
        const GPIO: u64 = 0xfff0_c000;
        let pins = Pins::new([0; 16]);
        let mut gpio = Gpio::new(GPIO, pins.clone()).unwrap();
        let mut h = TestHost::new();
        let cadence = Cadence::shared();
        assert!(FramePad::new(pins.clone(), 4, 16).is_err());
        let pad = || FramePad::new(pins.clone(), 4, 5).unwrap();
        assert!(Cadence::default().hold_with(pad()).is_err());
        cadence.hold_with(pad()).unwrap();
        assert!(cadence.hold_with(pad()).is_err());
        assert!(!cadence.held());
        // The writes of X-T2 4.41: 0x1872f18 holds the pad, 0x1872f4c gives it
        // back to the display.
        write(&mut gpio, &mut h, GPIO + 0x10c, 0x0c00_0000);
        write(&mut gpio, &mut h, GPIO + 0x100, 0x0020_0020);
        assert!(cadence.held());
        write(&mut gpio, &mut h, GPIO + 0x10c, 0x0c00_0400);
        assert!(!cadence.held());
        write(&mut gpio, &mut h, GPIO + 0x10c, 0x0c00_0000);
        // X-H1 2.15 holds the pad behind its Q menu, where the sensor runs
        // free of the display in its live view mode, and while it takes a
        // photo, where the sensor keeps running.
        cadence.set(2000, true);
        assert!(cadence.held());
        cadence.set(2000, false);
        assert!(!cadence.held());
        cadence.set(0, false);
        assert!(cadence.held());

        let program = |start, code| {
            let shutter = SensorShutter {
                low: 7,
                high: 8,
                synchronized_steps: 902,
                frame_lines: 0x1dc,
            };
            let programmed = Programmed {
                frame: 0x2_3fac,
                free_running: false,
                start,
                code,
            };
            cadence.program(shutter, programmed);
        };
        program(719, 0);
        cadence.frame(800, 800);
        assert_eq!(cadence.exposure(), None);
        cadence.frame(800, 1600);
        assert_eq!(cadence.exposure(), Some(183 * 16));
        // The frame under way keeps the shutter it started with, and is read
        // with the new gain, one stop.
        program(5229, 2048);
        cadence.frame(800, 2400);
        assert_eq!(cadence.exposure(), Some(2 * 183 * 16));
        program(5229, 0);
        // Six display frames, reported by two units: 6 x 902 steps less 5229,
        // what start step 719 leaves of a single frame.
        cadence.frame(800, 7200);
        cadence.frame(800, 7200);
        assert_eq!(cadence.exposure(), Some(183 * 16));
        let saved = cadence.frames();
        // The start step lies past the end of a single display frame.
        cadence.frame(800, 8000);
        assert_eq!(cadence.exposure(), Some(16));
        cadence.restore_frames(saved);
        assert_eq!(cadence.exposure(), Some(183 * 16));
        // X-H1 2.15 in the viewfinder: eleven periods, the sensor in standby
        // from the second until just after the last one starts. Only that one
        // takes light, with the shutter of a single period.
        program(719, 0);
        cadence.frame(800, 8000);
        cadence.standby(true, 9000);
        cadence.standby(false, 16_010);
        cadence.standby(false, 16_020);
        cadence.frame(800, 16_800);
        assert_eq!(cadence.exposure(), Some(183 * 16));
    }
}
