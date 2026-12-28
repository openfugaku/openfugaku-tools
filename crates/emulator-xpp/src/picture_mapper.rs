//! X-Processor Pro picture mapper at 0xfffd4000.
//!
//! The block reads a packed 4:2:2 picture, maps every output sample to a
//! source position around the two pictures' centers, and stores the result.
//! X-Pro2 5.11 drives it from 0x1435df4 (set up and start), 0x1435f34
//! (interrupt source 0x42, GIC line 142) and 0x1435f74 (stop); X-T20 2.11 has
//! the same driver from 0x155d0ec. On entering movie mode the X-Pro2 reduces
//! a 960x540 live picture to 640x360 with it. The picture sequencer holds
//! back the half press, and so the recording, until that job's interrupt.
//!
//! | Offset       | Modeled meaning                                          |
//! | ------------ | -------------------------------------------------------- |
//! | `00` bit 0   | Written as zero to stop; reads set when stopped          |
//! | `04` bit 0   | Start                                                    |
//! | `08`         | Mapping mode: 0 (movie), 3 (AUTO), both packed 4:2:2    |
//! | `10`, `20`   | Source and destination                                   |
//! | `14`, `24`   | Samples from one line to the next                        |
//! | `18`, `28`   | Samples in a line (low half) and lines (high half)       |
//! | `48`, `5c`   | Horizontal and vertical step, signed 19 bits, 1/65536    |
//! | `68`, `6c`   | Source and output center: x (low half) and y (high half) |
//! | `80`, `84`   | Memory port setup, stored only                           |
//! | `88`         | Port status; bits 0 and 16 read idle                     |
//! | `90`, `94`   | Events; clears the events written as ones                |
//! | `98`         | Event enable                                             |
//!
//! The driver fills `40`, `44`, `4c`..`58`, `60` and `64` from the rest of its
//! mapping record. The observed jobs leave these words and `2c` zero. The
//! X-T20 AUTO lever also starts a 40x30 to 20x15 reduction with `08` set to
//! 3 (0x16b1e08). Its consumer at 0x1804e8c reads pairs of luma bytes at
//! +0/+1 and shares +2/+3 between them, interpolating chroma for the odd
//! pixel. Differences in filtering between the two modes are unknown.
//! The driver enables six events and its handler takes them all alike;
//! which of them ends a job is not known, and the model raises bit 0.
//! Samples between source positions are interpolated linearly, which is
//! declared, not measured. The time of a job is the profile's.

use fujimod_emulator_devices::checkpoint::Checkpoint;
use fujimod_emulator_devices::{Cx, Device, state};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Register window size in bytes.
pub const WINDOW: u64 = 0x1000;
const STOP: u64 = 0x00;
const START: u64 = 0x04;
const FORMAT: u64 = 0x08;
const SOURCE: u64 = 0x10;
const SOURCE_PITCH: u64 = 0x14;
const SOURCE_SIZE: u64 = 0x18;
const OUTPUT: u64 = 0x20;
const OUTPUT_PITCH: u64 = 0x24;
const OUTPUT_SIZE: u64 = 0x28;
const STEP_X: u64 = 0x48;
const STEP_Y: u64 = 0x5c;
const SOURCE_CENTER: u64 = 0x68;
const OUTPUT_CENTER: u64 = 0x6c;
const PORTS: u64 = 0x88;
const EVENTS: u64 = 0x90;
const EVENT_CLEAR: u64 = 0x94;
const EVENT_ENABLE: u64 = 0x98;
/// Words of the setup whose nonzero values are not modeled.
const UNMODELED: [u64; 9] = [0x2c, 0x40, 0x44, 0x4c, 0x50, 0x54, 0x58, 0x60, 0x64];
const PORTS_IDLE: u32 = 1 << 16 | 1;
const DONE: u32 = 1;
/// The six events of the driver.
const EVENT_BITS: u32 = 0x1331;
/// One in the step words.
const UNIT: i64 = 1 << 16;
const SAMPLE_BYTES: usize = 2;
const MAX_FIELD: usize = 0x3fff;
/// Bound both DMA spans, including padding, before allocating either picture.
const MAX_SAMPLES: usize = 8192 * 4096;

/// A mapped picture waiting for its completion time: `lines` of `line`
/// bytes, `stride` bytes apart.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    deadline: u64,
    destination: u64,
    line: usize,
    stride: usize,
    lines: usize,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    /// Stored registers; a zero word is absent.
    words: BTreeMap<u64, u32>,
    events: u32,
    irq_level: bool,
    pending: Option<Pending>,
    jobs: u64,
}
pub struct Mapper {
    base: u64,
    irq: u32,
    samples_per_tick: u64,
    state: State,
    /// The mapped lines of the job in flight.
    output: Arc<[u8]>,
}

/// Size, pitch and center of one side of a job, in samples.
#[derive(Clone, Copy)]
struct Side {
    address: u64,
    width: usize,
    lines: usize,
    pitch: usize,
    center: [i64; 2],
}
impl Side {
    fn bytes(self) -> usize {
        (self.pitch * (self.lines - 1) + self.width) * SAMPLE_BYTES
    }
}

/// Source position of every output index on one axis: the lower sample and
/// the weight of the next one.
fn positions(
    count: usize,
    limit: usize,
    step: i64,
    source: i64,
    output: i64,
) -> Result<Vec<(usize, i64)>, String> {
    (0..count as i64)
        .map(|at| {
            let position = source * UNIT + (at - output) * step;
            if position < 0 || position > (limit as i64 - 1) * UNIT {
                return Err(format!(
                    "picture mapper position {position:#x} leaves a source of {limit}"
                ));
            }
            Ok(((position / UNIT) as usize, position % UNIT))
        })
        .collect()
}

impl Mapper {
    pub fn new(base: u64, irq: u32, samples_per_tick: u64) -> Result<Self, String> {
        if base & 0xfff != 0 || !(32..512).contains(&irq) || samples_per_tick == 0 {
            return Err("Invalid X-Processor Pro picture mapper".into());
        }
        Ok(Self {
            base,
            irq,
            samples_per_tick,
            state: State::default(),
            output: Arc::from([]),
        })
    }
    fn valid(offset: u64) -> bool {
        matches!(offset, 0x00..=0x08 | 0x10..=0x18 | 0x20..=0x2c | 0x40..=0x6c | 0x80..=0x88 | 0x90..=0x98)
    }
    fn stored(offset: u64) -> bool {
        Self::valid(offset) && !matches!(offset, STOP | PORTS | EVENTS | EVENT_CLEAR)
    }
    fn word(&self, offset: u64) -> u32 {
        self.state.words.get(&offset).copied().unwrap_or(0)
    }
    fn set(&mut self, offset: u64, value: u32) {
        if value == 0 {
            self.state.words.remove(&offset);
        } else {
            self.state.words.insert(offset, value);
        }
    }
    fn update_line(&mut self, cx: &mut Cx<'_>) {
        let high = self.state.events & self.word(EVENT_ENABLE) != 0;
        if high != self.state.irq_level {
            self.state.irq_level = high;
            cx.set_irq(self.irq, high);
        }
    }
    fn halves(&self, offset: u64) -> [usize; 2] {
        let word = self.word(offset) as usize;
        [word & 0xffff, word >> 16]
    }
    fn side(&self, address: u64, pitch: u64, size: u64, center: u64) -> Result<Side, String> {
        let [width, lines] = self.halves(size);
        let pitch = self.word(pitch) as usize;
        if width == 0
            || lines == 0
            || !width.is_multiple_of(2)
            || width > MAX_FIELD
            || lines > MAX_FIELD
            || pitch < width
            || pitch > MAX_SAMPLES / lines
            || !pitch.is_multiple_of(4)
        {
            return Err(format!(
                "picture mapper geometry {width}x{lines}, pitch {pitch}"
            ));
        }
        Ok(Side {
            address: u64::from(self.word(address)),
            width,
            lines,
            pitch,
            center: self.halves(center).map(|half| half as i64),
        })
    }
    /// The signed 19-bit step at `offset`.
    fn step(&self, offset: u64) -> Result<i64, String> {
        let step = i64::from(((self.word(offset) << 13) as i32) >> 13);
        if step <= 0 {
            return Err(format!("picture mapper step {step:#x} is not modeled"));
        }
        Ok(step)
    }
    fn start(&mut self, cx: &mut Cx<'_>) -> Result<(), String> {
        if !matches!(self.word(FORMAT), 0 | 3) {
            return Err(format!(
                "picture mapper mode +0x8 = {:#x} is not modeled",
                self.word(FORMAT)
            ));
        }
        if let Some(offset) = UNMODELED.into_iter().find(|&offset| self.word(offset) != 0) {
            return Err(format!(
                "picture mapper setup +{offset:#x} = {:#x} is not modeled",
                self.word(offset)
            ));
        }
        let source = self.side(SOURCE, SOURCE_PITCH, SOURCE_SIZE, SOURCE_CENTER)?;
        let output = self.side(OUTPUT, OUTPUT_PITCH, OUTPUT_SIZE, OUTPUT_CENTER)?;
        let axis = |step, axis: usize, count, limit| {
            positions(
                count,
                limit,
                self.step(step)?,
                source.center[axis],
                output.center[axis],
            )
        };
        let columns = axis(STEP_X, 0, output.width, source.width)?;
        let rows = axis(STEP_Y, 1, output.lines, source.lines)?;
        // Refuse an unmapped destination before accepting the work.
        cx.ram_bytes(output.address, output.bytes())?;
        let pixels = mapped(
            &cx.ram_bytes(source.address, source.bytes())?,
            source,
            &columns,
            &rows,
        );
        let samples = (output.width * output.lines) as u64;
        self.state.pending = Some(Pending {
            deadline: cx
                .now()
                .checked_add(samples.div_ceil(self.samples_per_tick))
                .ok_or("picture mapper deadline overflow")?,
            destination: output.address,
            line: output.width * SAMPLE_BYTES,
            stride: output.pitch * SAMPLE_BYTES,
            lines: output.lines,
        });
        self.output = pixels.into();
        Ok(())
    }
    fn decoded(&self, saved: &Checkpoint) -> Result<State, String> {
        let state: State = saved.decode(self.name())?;
        let enable = state.words.get(&EVENT_ENABLE).copied().unwrap_or(0);
        if saved.blobs().len() != 1
            || state.pending.is_some_and(|p| {
                p.line == 0
                    || p.line > MAX_FIELD * SAMPLE_BYTES
                    || p.lines == 0
                    || p.lines > MAX_FIELD
                    || p.stride < p.line
                    || !p.line.is_multiple_of(2 * SAMPLE_BYTES)
                    || !p.stride.is_multiple_of(4 * SAMPLE_BYTES)
                    || p.stride > MAX_SAMPLES * SAMPLE_BYTES / p.lines
                    || p.destination > u64::from(u32::MAX)
            })
            || saved.blobs()[0].len() != state.pending.map_or(0, |p| p.line * p.lines)
            || state
                .words
                .iter()
                .any(|(&offset, &value)| offset & 3 != 0 || !Self::stored(offset) || value == 0)
            || (enable | state.events) & !EVENT_BITS != 0
            || state.irq_level != (state.events & enable != 0)
        {
            return Err("picture mapper checkpoint differs".into());
        }
        Ok(state)
    }
}

/// Packed `Y0 Y1 Cb Cr` sampled at `columns` and `rows`. An output pair takes
/// its chroma from the source pairs around its first sample.
fn mapped(input: &[u8], source: Side, columns: &[(usize, i64)], rows: &[(usize, i64)]) -> Vec<u8> {
    let stride = source.pitch * SAMPLE_BYTES;
    let blend = |a: i64, b: i64, weight: i64| a * (UNIT - weight) + b * weight;
    let last_pair = source.width / 2 - 1;
    let mut output = Vec::with_capacity(columns.len() * rows.len() * SAMPLE_BYTES);
    for &(row, down) in rows {
        let upper = &input[row * stride..];
        let lower = &input[(row + 1).min(source.lines - 1) * stride..];
        let at = |near: usize, far: usize, across: i64| {
            let line = |line: &[u8]| blend(i64::from(line[near]), i64::from(line[far]), across);
            let sum = blend(line(upper), line(lower), down);
            ((sum + UNIT * UNIT / 2) / (UNIT * UNIT)) as u8
        };
        let luma = |(column, across): (usize, i64)| {
            let byte = |sample: usize| sample / 2 * 4 + sample % 2;
            at(
                byte(column),
                byte((column + 1).min(source.width - 1)),
                across,
            )
        };
        for pair in columns.as_chunks::<2>().0 {
            let (column, across) = pair[0];
            let near = column / 2;
            let far = (near + 1).min(last_pair);
            let across = ((column % 2) as i64 * UNIT + across) / 2;
            output.extend_from_slice(&[
                luma(pair[0]),
                luma(pair[1]),
                at(near * 4 + 2, far * 4 + 2, across),
                at(near * 4 + 3, far * 4 + 3, across),
            ]);
        }
    }
    output
}

impl Device for Mapper {
    fn name(&self) -> &'static str {
        "xpp-picture-mapper"
    }
    fn read(&mut self, cx: &mut Cx<'_>, address: u64, size: u8) -> u64 {
        let offset = address.wrapping_sub(self.base);
        if size != 4 || offset & 3 != 0 || !Self::valid(offset) {
            cx.unmodeled();
            return 0;
        }
        u64::from(match offset {
            STOP => u32::from(self.state.pending.is_none()),
            PORTS => PORTS_IDLE,
            EVENTS => self.state.events,
            EVENT_CLEAR => 0,
            _ => self.word(offset),
        })
    }
    fn write(&mut self, cx: &mut Cx<'_>, address: u64, size: u8, value: u64) {
        let offset = address.wrapping_sub(self.base);
        let Ok(value) = u32::try_from(value) else {
            return cx.unmodeled();
        };
        if size != 4 || offset & 3 != 0 || !Self::valid(offset) {
            return cx.unmodeled();
        }
        match offset {
            STOP if value == 0 => {
                // A stop drops the job and keeps the setup.
                self.state.pending = None;
                self.output = Arc::from([]);
                self.set(START, 0);
            }
            STOP => cx.unsupported("picture mapper stop word takes only zero"),
            PORTS | EVENTS => cx.unsupported("picture mapper status word is read-only"),
            EVENT_CLEAR => {
                self.state.events &= !value;
                self.update_line(cx);
            }
            EVENT_ENABLE => {
                if value & !EVENT_BITS != 0 {
                    return cx.unsupported("picture mapper event enable has unknown bits");
                }
                self.set(EVENT_ENABLE, value);
                self.update_line(cx);
            }
            START if value > 1 => cx.unsupported("picture mapper start word has unknown bits"),
            START if value == 1 && self.state.pending.is_some() => {
                cx.fail("picture mapper started while a job runs");
            }
            START => {
                self.set(START, value);
                if value == 1
                    && let Err(error) = self.start(cx)
                {
                    cx.fail(error);
                }
            }
            _ => self.set(offset, value),
        }
    }
    fn advance(&mut self, cx: &mut Cx<'_>) {
        let Some(pending) = self.state.pending.filter(|p| cx.now() >= p.deadline) else {
            return;
        };
        self.state.pending = None;
        self.set(START, 0);
        let output = std::mem::replace(&mut self.output, Arc::from([]));
        for (n, line) in (0..).zip(output.chunks_exact(pending.line)) {
            if let Err(error) = cx.ram_write(pending.destination + n * pending.stride as u64, line)
            {
                return cx.fail(format!("picture mapper write failed: {error}"));
            }
        }
        self.state.jobs += 1;
        self.state.events |= DONE;
        self.update_line(cx);
    }
    fn next_deadline(&self, _now: u64) -> Option<u64> {
        self.state.pending.map(|p| p.deadline)
    }
    fn save(&self) -> Value {
        json!({
            "registers": self.state.words,
            "events": self.state.events,
            "irq": self.state.irq_level,
            "pending": self.state.pending,
            "jobs": self.state.jobs,
        })
    }
    fn checkpoint(&self) -> Result<Checkpoint, String> {
        Ok(Checkpoint::encode(self.name(), &self.state)?.with_blobs(vec![self.output.clone()]))
    }
    fn validate_checkpoint(&self, saved: &Checkpoint) -> Result<(), String> {
        self.decoded(saved).map(|_| ())
    }
    fn restore_checkpoint(&mut self, saved: &Checkpoint) -> Result<(), String> {
        self.state = self.decoded(saved)?;
        self.output = saved.blobs()[0].clone();
        Ok(())
    }
    fn fingerprint(&self) -> Result<Value, String> {
        Ok(json!({"state": self.state, "output": state::bytes(&self.output)}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fujimod_emulator_devices::test_host::{TestHost, advance, read, write};

    const BASE: u64 = 0xfffd_4000;
    const LINE: u32 = 142;
    const FROM: u64 = 0x1000;
    const TO: u64 = 0x8000;

    /// The driver's order: stop, setup, events, and then the pictures.
    fn configured(h: &mut TestHost, setup: &[(u64, u32)]) -> Mapper {
        let mut d = Mapper::new(BASE, LINE, 16).unwrap();
        write(&mut d, h, BASE, 0);
        assert_eq!(read(&mut d, h, BASE) & 1, 1, "the stop is done");
        assert_eq!(read(&mut d, h, BASE + PORTS) as u32, PORTS_IDLE);
        write(&mut d, h, BASE + EVENT_CLEAR, EVENT_BITS);
        write(&mut d, h, BASE + EVENT_ENABLE, EVENT_BITS);
        for &(offset, value) in setup {
            write(&mut d, h, BASE + offset, value);
        }
        d
    }
    fn line(h: &TestHost) -> bool {
        h.levels.get(&(0, LINE)).copied().unwrap_or(false)
    }
    /// An 8x4 source with a pitch of 12 samples whose luma is 10 x + 20 y.
    fn ramp(h: &mut TestHost) {
        for y in 0..4_u8 {
            let row: Vec<u8> = (0..4_u8)
                .flat_map(|pair| {
                    [
                        20 * pair + 20 * y,
                        20 * pair + 10 + 20 * y,
                        100 + 8 * pair,
                        200 - 8 * pair,
                    ]
                })
                .collect();
            h.cx().ram_write(FROM + 24 * u64::from(y), &row).unwrap();
        }
    }
    fn reduction(step: u32) -> Vec<(u64, u32)> {
        vec![
            (SOURCE, FROM as u32),
            (SOURCE_PITCH, 12),
            (SOURCE_SIZE, 4 << 16 | 8),
            (OUTPUT, TO as u32),
            (OUTPUT_PITCH, 8),
            (OUTPUT_SIZE, 2 << 16 | 4),
            (STEP_X, step),
            (STEP_Y, step),
            (SOURCE_CENTER, 2 << 16 | 4),
            (OUTPUT_CENTER, 1 << 16 | 2),
        ]
    }

    #[test]
    fn a_reduction_samples_around_the_centers_and_raises_its_line_until_cleared() {
        let mut h = TestHost::new();
        ramp(&mut h);
        h.cx().ram_write(TO, &[0xee; 32]).unwrap();
        let mut d = configured(&mut h, &reduction(3 << 15));
        write(&mut d, &mut h, BASE + START, 1);
        assert_eq!(read(&mut d, &mut h, BASE) & 1, 0, "a job runs");
        let deadline = d.next_deadline(0).unwrap();
        assert!(!line(&h));
        advance(&mut d, &mut h, deadline);
        // Columns 1, 2.5, 4 and 5.5; rows 0.5 and 2.
        assert_eq!(
            h.cx().ram_bytes(TO, 8).unwrap(),
            [20, 35, 104, 196, 50, 65, 116, 184]
        );
        assert_eq!(
            h.cx().ram_bytes(TO + 16, 8).unwrap(),
            [50, 65, 104, 196, 80, 95, 116, 184]
        );
        assert_eq!(
            h.cx().ram_bytes(TO + 8, 8).unwrap(),
            [0xee; 8],
            "the pitch gap keeps its bytes"
        );
        assert!(line(&h));
        let events = read(&mut d, &mut h, BASE + EVENTS);
        assert_eq!(events as u32, DONE);
        write(&mut d, &mut h, BASE + EVENT_CLEAR, events as u32);
        assert!(!line(&h));
        assert_eq!(read(&mut d, &mut h, BASE + START), 0);
        assert!(d.next_deadline(deadline).is_none());
    }

    #[test]
    fn auto_mode_reduces_a_packed_picture_with_an_odd_number_of_output_lines() {
        let mut h = TestHost::new();
        h.cx()
            .ram_write(FROM, &[73, 73, 114, 138].repeat(40 * 30 / 2))
            .unwrap();
        h.cx().ram_write(TO, &[0xee; 604]).unwrap();
        let mut d = configured(
            &mut h,
            &[
                (FORMAT, 3),
                (SOURCE, FROM as u32),
                (SOURCE_PITCH, 40),
                (SOURCE_SIZE, 30 << 16 | 40),
                (OUTPUT, TO as u32),
                (OUTPUT_PITCH, 20),
                (OUTPUT_SIZE, 15 << 16 | 20),
                (STEP_X, 0x1f333),
                (STEP_Y, 0x1aaaa),
                (SOURCE_CENTER, 15 << 16 | 20),
                (OUTPUT_CENTER, 7 << 16 | 10),
            ],
        );
        write(&mut d, &mut h, BASE + START, 1);
        let due = d.next_deadline(0).unwrap();
        advance(&mut d, &mut h, due);
        assert!(line(&h));
        assert_eq!(
            h.cx().ram_bytes(TO, 600).unwrap(),
            [73, 73, 114, 138].repeat(150)
        );
        assert_eq!(h.cx().ram_bytes(TO + 600, 4).unwrap(), [0xee; 4]);
    }

    #[test]
    fn a_step_of_one_copies_the_picture() {
        let mut h = TestHost::new();
        ramp(&mut h);
        let mut setup = reduction(1 << 16);
        setup.extend([(OUTPUT_SIZE, 4 << 16 | 8), (OUTPUT_CENTER, 2 << 16 | 4)]);
        let mut d = configured(&mut h, &setup);
        write(&mut d, &mut h, BASE + START, 1);
        let deadline = d.next_deadline(0).unwrap();
        advance(&mut d, &mut h, deadline);
        for y in 0..4 {
            let from = h.cx().ram_bytes(FROM + 24 * y, 16).unwrap().to_vec();
            assert_eq!(h.cx().ram_bytes(TO + 16 * y, 16).unwrap(), from, "line {y}");
        }
    }

    #[test]
    fn a_stop_drops_the_job_and_a_checkpoint_keeps_it() {
        let mut h = TestHost::new();
        ramp(&mut h);
        let mut d = configured(&mut h, &reduction(3 << 15));
        write(&mut d, &mut h, BASE + START, 1);
        let deadline = d.next_deadline(0).unwrap();
        let saved = d.checkpoint().unwrap();
        write(&mut d, &mut h, BASE, 0);
        assert!(d.next_deadline(0).is_none());
        advance(&mut d, &mut h, deadline);
        assert!(!line(&h), "a stopped job raises nothing");
        let mut restored = Mapper::new(BASE, LINE, 16).unwrap();
        restored.restore_checkpoint(&saved).unwrap();
        advance(&mut restored, &mut h, deadline);
        assert!(line(&h));
        assert_eq!(h.cx().ram_bytes(TO, 2).unwrap(), [20, 35]);
        let mut short = saved.clone();
        short = short.with_blobs(vec![Arc::from([0_u8; 3])]);
        assert!(restored.restore_checkpoint(&short).is_err());
    }

    #[test]
    fn unknown_setups_refuse_to_start() {
        let cases: [(&str, Vec<(u64, u32)>); 6] = [
            ("+0x4c", vec![(0x4c, 1)]),
            ("+0x8", vec![(0x08, 1)]),
            ("leaves a source", vec![(STEP_X, 3 << 16)]),
            ("step", vec![(STEP_Y, 0x4_0000)]),
            ("geometry", vec![(SOURCE_PITCH, 4)]),
            ("geometry", vec![(OUTPUT_PITCH, 0xffff_fffc)]),
        ];
        for (reason, change) in cases {
            let mut h = TestHost::new();
            ramp(&mut h);
            let mut setup = reduction(3 << 15);
            setup.extend(change);
            let mut d = configured(&mut h, &setup);
            let error = d.start(&mut h.cx()).unwrap_err();
            assert!(error.contains(reason), "{error}");
        }
    }
}
