//! EXR image-input block's sensor side (original X100 2.11): the sensor
//! command transfer, the frame timing and the exposure they set. The rest of
//! the page stays a declared register stand-in.
//!
//! +0x7c bit 0 sends one record when +0x304 bit 0 has armed the transfer;
//! +0x320 selects it (0x80101000), +0x324 is its address and +0x84 its size,
//! records - 1 in bits 24:16 and bytes - 1 in bits 2:0. A record is the
//! sensor's address, a register and a value. +0x70 bits 13:0 hold the line
//! length - 1 in pixel clocks and +0x74 bits 13:0 the lines of a frame - 1.
//!
//! The sensor starts a line's exposure at the line in its shutter register
//! (16 bits, low byte first) and reads it at the end of the frame, so exposure
//! = (frame lines - shutter) x line time. Its four gain registers hold a code
//! c each, gain = full / (full - c); the published gain is their mean.
//! Declared, not measured: registers apply to the frame after the one in
//! which they are written, the interrupts' places in the frame, and the frame
//! length until the firmware sets one. Other sensor registers are stored.
use fujimod_emulator_devices::bus::InterruptLine;
use fujimod_emulator_devices::checkpoint::Checkpoint;
use fujimod_emulator_devices::exr::register_stub::{self, RegisterStub};
use fujimod_emulator_devices::{Cx, Device};
use fujimod_emulator_imaging::exposure::{Exposure, ExposureHandle};
use fujimod_emulator_imaging::scene::{FrameEdge, FramePhases};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const NAME: &str = "exr-sensor-control";
const TRANSFER: u32 = 0x8010_1000;

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sync {
    pub line: InterruptLine,
    /// Place in the frame, in thousandths of its length.
    pub per_mille: u64,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SensorRegisters {
    /// First byte of every record.
    pub address: u8,
    /// Low register of the shutter pair.
    pub shutter: u8,
    /// Low register of each channel's gain pair.
    pub gains: [u8; 4],
    /// Code of infinite gain.
    pub gain_full: u16,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Options {
    /// The page's stand-in; frame interrupts belong to `sync`.
    pub registers: register_stub::Options,
    pub pixel_clock_hz: u64,
    pub ticks_per_second: u64,
    /// Frame length until +0x70 and +0x74 are written.
    pub idle_frame_ticks: u64,
    pub sync: Vec<Sync>,
    pub sensor: SensorRegisters,
}

pub struct Wiring {
    pub exposure: ExposureHandle,
    pub edges: FramePhases,
}

#[derive(Default, Serialize, Deserialize)]
struct State {
    line: u32,
    frame: u32,
    armed: bool,
    transfer: u32,
    address: u32,
    size: u32,
    sensor: BTreeMap<u8, u8>,
    records: u64,
    /// Exposure of the frame being taken.
    exposing: Exposure,
    index: u64,
    next_frame: Option<u64>,
    /// Interrupts of the running frame: (tick, index in `sync`).
    interrupts: Vec<(u64, usize)>,
}

pub struct ExrSensorControl {
    options: Options,
    base: u64,
    registers: RegisterStub,
    wiring: Wiring,
    state: State,
}

impl ExrSensorControl {
    pub fn new(options: Options, wiring: Wiring) -> Result<Self, String> {
        if options.pixel_clock_hz == 0
            || options.ticks_per_second == 0
            || options.idle_frame_ticks == 0
            || options.sensor.gain_full == 0
            || options.sync.iter().any(|s| s.per_mille >= 1000)
        {
            return Err("EXR sensor control requires positive clocks and places in a frame".into());
        }
        if !options.registers.irqs.is_empty() || options.registers.size < 0x330 {
            return Err("EXR sensor control owns its page's frame interrupts".into());
        }
        Ok(Self {
            base: options.registers.base,
            registers: RegisterStub::new(options.registers.clone())?,
            options,
            wiring,
            state: State::default(),
        })
    }

    fn sensor_pair(&self, low: u8) -> u32 {
        let byte = |r: u8| u32::from(self.state.sensor.get(&r).copied().unwrap_or(0));
        byte(low) | byte(low.wrapping_add(1)) << 8
    }

    /// The line time in pixel clocks and the lines of a frame, once set.
    fn timing(&self) -> Option<(u64, u64)> {
        (self.state.line != 0 && self.state.frame != 0).then(|| {
            (
                u64::from(self.state.line & 0x3fff) + 1,
                u64::from(self.state.frame & 0x3fff) + 1,
            )
        })
    }

    fn frame_ticks(&self) -> u64 {
        self.timing()
            .map_or(self.options.idle_frame_ticks, |(line, lines)| {
                (line * lines * self.options.ticks_per_second / self.options.pixel_clock_hz).max(1)
            })
    }

    /// The exposure the registers select, zero until the shutter is set.
    fn exposure(&self) -> Exposure {
        let sensor = &self.options.sensor;
        let Some((line, lines)) = self
            .timing()
            .filter(|_| self.state.sensor.contains_key(&sensor.shutter))
        else {
            return Exposure::default();
        };
        let exposed = lines.saturating_sub(u64::from(self.sensor_pair(sensor.shutter)));
        let full = f64::from(sensor.gain_full);
        let gain = |low: &u8| full / (full - f64::from(self.sensor_pair(*low))).max(1.);
        Exposure {
            seconds: (exposed * line) as f64 / self.options.pixel_clock_hz as f64,
            analog_gain: sensor.gains.iter().map(gain).sum::<f64>() / 4.,
        }
    }

    fn send(&mut self, cx: &Cx<'_>) -> Result<(), String> {
        if !self.state.armed {
            return Err("EXR sensor transfer started without being armed".into());
        }
        if self.state.transfer & 0xbfff_ffff != TRANSFER || self.state.size != 2 {
            return Err("EXR sensor transfer is not one three-byte record".into());
        }
        let mut record = [0; 3];
        cx.ram_read(u64::from(self.state.address & 0x0fff_fffc), &mut record)?;
        let [address, register, value] = record;
        if address != self.options.sensor.address {
            return Err(format!(
                "EXR sensor record for unknown device {address:#04x}"
            ));
        }
        self.state.sensor.insert(register, value);
        self.state.records += 1;
        Ok(())
    }

    fn start_frame(&mut self, tick: u64) -> Result<(), String> {
        let selected = self.exposure();
        let taken = std::mem::replace(&mut self.state.exposing, selected);
        *self
            .wiring
            .exposure
            .lock()
            .map_err(|_| "sensor exposure poisoned")? = taken;
        self.state.index += 1;
        self.wiring
            .edges
            .lock()
            .map_err(|_| "sensor frame edges poisoned")?[0] = Some(FrameEdge {
            index: self.state.index,
            tick,
        });
        let length = self.frame_ticks();
        self.state.next_frame = Some(tick + length);
        self.state.interrupts.extend(
            self.options
                .sync
                .iter()
                .enumerate()
                .map(|(i, s)| (tick + length * s.per_mille / 1000, i)),
        );
        Ok(())
    }

    fn run(&mut self, cx: &mut Cx<'_>) -> Result<(), String> {
        let now = cx.now();
        let due = *self
            .state
            .next_frame
            .get_or_insert(now + self.options.idle_frame_ticks);
        if now >= due {
            self.start_frame(due)?;
        }
        let sync = &self.options.sync;
        let mut raised = Ok(());
        self.state.interrupts.retain(|&(tick, i)| {
            if tick > now || raised.is_err() {
                return true;
            }
            raised = match sync[i].line {
                InterruptLine::Core { core, line } => cx.raise_irq(core, line),
                InterruptLine::Shared(line) => {
                    cx.set_irq(line, true);
                    Ok(())
                }
            };
            false
        });
        raised
    }
}

impl Device for ExrSensorControl {
    fn checkpoint(&self) -> Result<Checkpoint, String> {
        Ok(
            Checkpoint::encode(NAME, &self.state)?
                .with_children(vec![self.registers.checkpoint()?]),
        )
    }

    fn validate_checkpoint(&self, saved: &Checkpoint) -> Result<(), String> {
        let state: State = saved.decode(NAME)?;
        let [registers] = saved.children() else {
            return Err("EXR sensor control checkpoint lacks its registers".into());
        };
        if !saved.blobs().is_empty()
            || state
                .interrupts
                .iter()
                .any(|&(_, i)| i >= self.options.sync.len())
        {
            return Err("EXR sensor control checkpoint configuration differs".into());
        }
        self.registers.validate_checkpoint(registers)
    }

    fn restore_checkpoint(&mut self, saved: &Checkpoint) -> Result<(), String> {
        self.validate_checkpoint(saved)?;
        self.registers.restore_checkpoint(&saved.children()[0])?;
        self.state = saved.decode(NAME)?;
        Ok(())
    }

    fn fingerprint(&self) -> Result<Value, String> {
        Ok(json!({
            "clock": [self.options.pixel_clock_hz, self.options.ticks_per_second],
            "idle_frame_ticks": self.options.idle_frame_ticks,
            "sync": self.options.sync.iter().map(|s| s.per_mille).collect::<Vec<_>>(),
            "state": self.save(),
        }))
    }

    fn name(&self) -> &'static str {
        NAME
    }

    fn read(&mut self, cx: &mut Cx<'_>, address: u64, size: u8) -> u64 {
        self.registers.read(cx, address, size)
    }

    fn write(&mut self, cx: &mut Cx<'_>, address: u64, size: u8, value: u64) {
        self.registers.write(cx, address, size, value);
        let word = value as u32;
        match address.wrapping_sub(self.base) {
            0x70 if size == 4 => self.state.line = word,
            0x74 if size == 4 => self.state.frame = word,
            0x7c if size == 4 && word & 1 != 0 => {
                if let Err(error) = self.send(cx) {
                    cx.unsupported(error);
                }
            }
            0x84 if size == 4 => self.state.size = word,
            0x304 if size == 4 => self.state.armed = word & 1 != 0,
            0x320 if size == 4 => self.state.transfer = word,
            0x324 if size == 4 => self.state.address = word,
            0x70..0x78 | 0x7c..0x80 | 0x84..0x88 | 0x304..0x308 | 0x320..0x328 => {
                cx.unsupported("EXR sensor control registers require whole words");
            }
            _ => {}
        }
    }

    fn next_deadline(&self, now: u64) -> Option<u64> {
        // Due at once until the first frame is scheduled, so its deadline is fixed.
        let frame = self.state.next_frame.unwrap_or(now);
        self.state
            .interrupts
            .iter()
            .map(|&(tick, _)| tick)
            .chain(self.registers.next_deadline(now))
            .chain([frame])
            .min()
    }

    fn advance(&mut self, cx: &mut Cx<'_>) {
        self.registers.advance(cx);
        if let Err(error) = self.run(cx) {
            cx.fail(error);
        }
    }

    fn save(&self) -> Value {
        json!({"state": self.state, "registers": self.registers.save()})
    }

    fn restore(&mut self, value: &Value) -> Result<(), String> {
        self.registers.restore(&value["registers"])?;
        self.state = serde_json::from_value(value["state"].clone())
            .map_err(|error| format!("invalid EXR sensor control state: {error}"))?;
        Ok(())
    }
}
