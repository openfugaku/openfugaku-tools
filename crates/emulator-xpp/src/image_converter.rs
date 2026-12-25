//! X-Processor Pro image converter at 0xfffd5000.
//!
//! The block reads a picture from memory, changes how its samples are stored,
//! and writes it back. It is the EXR II image transfer 0xfff64000 one
//! generation later. X-T20 2.11 drives it from 0xc542d8 (set up), 0xc54184
//! (start) and 0xc5421c (interrupt source 0x43, GIC line 143); X-T2 4.41 has
//! the same driver. Movie playback stores each decoded picture for the LCD
//! with it, and pictures become textures for the graphics engine.
//!
//! | Offset          | Modeled meaning                                            |
//! | --------------- | ---------------------------------------------------------- |
//! | `00` bit 0      | Start; clears when the job is done                         |
//! | `00` bits 4-5   | Conversion: 0 for 4:2:0 to 4:2:2, 1 for 4:2:2 to RGB       |
//! | `00` bits 8-15  | Columns of `18` samples in a line                          |
//! | `00` bit 31     | Ready; writing it as zero resets the block                 |
//! | `08`, `0c`      | Source and destination                                     |
//! | `10`, `14`      | Samples from one source or destination line to the next    |
//! | `18`            | Samples in a column (low half) and lines (high half)       |
//! | `1c`..`2c`      | Color matrix of conversion 1                               |
//! | `58` bits 0-7   | Alpha of conversion 1                                      |
//! | `60`, `64`      | Events; clears the events written as ones                  |
//! | `68`            | Event enable                                               |
//!
//! Conversion 0 reads planar 4:2:0 (Y, Cb, Cr, as [`crate::movie_codec`]
//! writes it) and stores packed 4:2:2, `Y0 Y1 Cb Cr`, the format 0x333 of the
//! display's video layer. Each chroma line serves two luma lines.
//!
//! Conversion 1 reads packed 4:2:2 and stores 32 bits a sample, `A B G R` in
//! memory: the word 0xRRGGBBAA of a graphics engine texture, which the RAW
//! CONVERSION menu draws. The driver splits a picture into jobs 128 samples
//! wide whose source and destination advance by 0x100 and 0x200 bytes, so a
//! sample takes 2 bytes in and 4 out. Its matrix is JPEG's in signed 13-bit
//! words of 1/1024: `1c` and `20` hold 1.0 for luma, `24` holds Cb for green
//! (-0.344) and blue (1.771), `28` holds Cr for red (1.401) and green (-0.714),
//! and `2c` holds zero.
//!
//! `04` describes the memory bursts and is stored only. Event bits 4 and 8 are
//! failures the model does not raise. The time of a job is the profile's.

use fujimod_emulator_devices::checkpoint::Checkpoint;
use fujimod_emulator_devices::{Cx, Device, state};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Register window size in bytes.
pub const WINDOW: u64 = 0x1000;
const CONTROL: u64 = 0x00;
const SOURCE: u64 = 0x08;
const DESTINATION: u64 = 0x0c;
const SOURCE_PITCH: u64 = 0x10;
const DESTINATION_PITCH: u64 = 0x14;
const GEOMETRY: u64 = 0x18;
const LUMA: u64 = 0x1c;
const LUMA_BLUE: u64 = 0x20;
const FROM_CB: u64 = 0x24;
const FROM_CR: u64 = 0x28;
const OFFSET: u64 = 0x2c;
const ALPHA: u64 = 0x58;
const EVENTS: u64 = 0x60;
const EVENT_CLEAR: u64 = 0x64;
const EVENT_ENABLE: u64 = 0x68;
const START: u32 = 1;
const READY: u32 = 1 << 31;
const DONE: u32 = 1;
/// Done, and the two failures the driver also enables.
const EVENT_BITS: u32 = 0x111;
/// One in the color matrix.
const UNIT: i32 = 1024;

/// A converted picture waiting for its completion time: `lines` of `line`
/// bytes, `stride` bytes apart.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    deadline: u64,
    destination: u64,
    line: usize,
    stride: u64,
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
pub struct Converter {
    base: u64,
    irq: u32,
    samples_per_tick: u64,
    state: State,
    /// The converted lines of the job in flight.
    output: Arc<[u8]>,
}

/// The two signed 13-bit fields of a color matrix word, low first.
fn coefficients(word: u32) -> [i32; 2] {
    [word, word >> 16].map(|field| ((field << 19) as i32) >> 19)
}

impl Converter {
    pub fn new(base: u64, irq: u32, samples_per_tick: u64) -> Result<Self, String> {
        if base & 0xfff != 0 || !(32..512).contains(&irq) || samples_per_tick == 0 {
            return Err("Invalid X-Processor Pro image converter".into());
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
        matches!(offset, 0x00..=0x2c | 0x58 | 0x60..=0x68)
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
    fn start(&mut self, cx: &mut Cx<'_>) -> Result<(), String> {
        let control = self.word(CONTROL);
        let geometry = self.word(GEOMETRY);
        let width = ((control >> 8 & 0xff) * (geometry & 0xffff)) as usize;
        let lines = (geometry >> 16) as usize;
        let source_pitch = self.word(SOURCE_PITCH) as usize;
        let destination_pitch = self.word(DESTINATION_PITCH) as usize;
        if width == 0
            || lines == 0
            || !width.is_multiple_of(2)
            || source_pitch < width
            || destination_pitch < width
            || source_pitch.max(destination_pitch) > 0x7fff
            || lines > 0x3fff
        {
            return Err(format!(
                "image converter geometry {width}x{lines}, pitch {source_pitch} to {destination_pitch}"
            ));
        }
        let source = u64::from(self.word(SOURCE));
        let destination = u64::from(self.word(DESTINATION));
        let (output, sample_bytes) = match control >> 4 & 3 {
            0 => (planar_to_packed(cx, source, source_pitch, width, lines)?, 2),
            1 => (
                self.packed_to_rgb(cx, source, source_pitch, width, lines)?,
                4,
            ),
            conversion => return Err(format!("image converter conversion {conversion}")),
        };
        let stride = destination_pitch * sample_bytes;
        // Refuse an unmapped destination before accepting the work.
        cx.ram_bytes(destination, stride * (lines - 1) + width * sample_bytes)?;
        self.state.pending = Some(Pending {
            deadline: cx
                .now()
                .checked_add(((width * lines) as u64).div_ceil(self.samples_per_tick))
                .ok_or("image converter deadline overflow")?,
            destination,
            line: width * sample_bytes,
            stride: stride as u64,
            lines,
        });
        self.output = output.into();
        Ok(())
    }
    fn packed_to_rgb(
        &self,
        cx: &Cx<'_>,
        source: u64,
        pitch: usize,
        width: usize,
        lines: usize,
    ) -> Result<Vec<u8>, String> {
        let [luma_red, luma_green] = coefficients(self.word(LUMA));
        let [luma_blue, _] = coefficients(self.word(LUMA_BLUE));
        let [cb_green, cb_blue] = coefficients(self.word(FROM_CB));
        let [cr_red, cr_green] = coefficients(self.word(FROM_CR));
        if self.word(OFFSET) & 0x1fff != 0 {
            return Err("image converter color offset is not modeled".into());
        }
        let alpha = self.word(ALPHA) as u8;
        let input = cx.ram_bytes(source, pitch * 2 * (lines - 1) + width * 2)?;
        let level = |sum: i32| ((sum + UNIT / 2) / UNIT).clamp(0, 255) as u8;
        let mut output = Vec::with_capacity(width * lines * 4);
        for line in input.chunks(pitch * 2) {
            for pair in line[..width * 2].as_chunks::<4>().0 {
                let cb = i32::from(pair[2]) - 128;
                let cr = i32::from(pair[3]) - 128;
                for luma in [pair[0], pair[1]].map(i32::from) {
                    output.extend_from_slice(&[
                        alpha,
                        level(luma_blue * luma + cb_blue * cb),
                        level(luma_green * luma + cb_green * cb + cr_green * cr),
                        level(luma_red * luma + cr_red * cr),
                    ]);
                }
            }
        }
        Ok(output)
    }
    fn decoded(&self, saved: &Checkpoint) -> Result<State, String> {
        let state: State = saved.decode(self.name())?;
        let enable = state.words.get(&EVENT_ENABLE).copied().unwrap_or(0);
        let length = state.pending.map_or(0, |p| p.line * p.lines);
        if saved.blobs().len() != 1
            || saved.blobs()[0].len() != length
            || state.pending.is_some_and(|p| {
                p.line == 0 || p.lines == 0 || p.line > 4 * 0x7fff || p.stride < p.line as u64
            })
            || state
                .words
                .iter()
                .any(|(&offset, &value)| offset & 3 != 0 || !Self::valid(offset) || value == 0)
            || state.events & !EVENT_BITS != 0
            || state.irq_level != (state.events & enable != 0)
        {
            return Err("image converter checkpoint differs".into());
        }
        Ok(state)
    }
}

/// Planar Y, Cb, Cr 4:2:0 with a luma pitch, read as packed `Y0 Y1 Cb Cr`.
fn planar_to_packed(
    cx: &Cx<'_>,
    source: u64,
    pitch: usize,
    width: usize,
    lines: usize,
) -> Result<Vec<u8>, String> {
    if !pitch.is_multiple_of(2) || !lines.is_multiple_of(2) {
        return Err("image converter needs an even 4:2:0 picture".into());
    }
    let luma = pitch * lines;
    let input = cx.ram_bytes(source, luma * 3 / 2)?;
    let (y, chroma) = input.split_at(luma);
    let (cb, cr) = chroma.split_at(luma / 4);
    let mut output = Vec::with_capacity(width * lines * 2);
    for line in 0..lines {
        let y = &y[line * pitch..][..width];
        let at = line / 2 * (pitch / 2);
        let (cb, cr) = (&cb[at..], &cr[at..]);
        for (pair, luma) in y.as_chunks::<2>().0.iter().enumerate() {
            output.extend_from_slice(&[luma[0], luma[1], cb[pair], cr[pair]]);
        }
    }
    Ok(output)
}

impl Device for Converter {
    fn name(&self) -> &'static str {
        "xpp-image-converter"
    }
    fn read(&mut self, cx: &mut Cx<'_>, address: u64, size: u8) -> u64 {
        let offset = address.wrapping_sub(self.base);
        if size != 4 || offset & 3 != 0 || offset >= WINDOW || !Self::valid(offset) {
            cx.unmodeled();
            return 0;
        }
        u64::from(match offset {
            CONTROL => self.word(CONTROL) | READY,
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
        if size != 4 || offset & 3 != 0 || offset >= WINDOW || !Self::valid(offset) {
            return cx.unmodeled();
        }
        match offset {
            CONTROL => {
                if value & READY == 0 {
                    // A reset drops the job and keeps the setup.
                    self.state.pending = None;
                    self.output = Arc::from([]);
                    return self.set(CONTROL, value & !START);
                }
                if self.state.pending.is_some() {
                    return cx.fail("image converter control written while a job runs");
                }
                self.set(CONTROL, value & !READY);
                if value & START != 0
                    && let Err(error) = self.start(cx)
                {
                    cx.fail(error);
                }
            }
            EVENTS => cx.unsupported("image converter event word is read-only"),
            EVENT_CLEAR => {
                self.state.events &= !value;
                self.update_line(cx);
            }
            EVENT_ENABLE => {
                if value & !EVENT_BITS != 0 {
                    return cx.unsupported("image converter event enable has unknown bits");
                }
                self.set(EVENT_ENABLE, value);
                self.update_line(cx);
            }
            _ => self.set(offset, value),
        }
    }
    fn advance(&mut self, cx: &mut Cx<'_>) {
        let Some(pending) = self.state.pending.filter(|p| cx.now() >= p.deadline) else {
            return;
        };
        self.state.pending = None;
        let output = std::mem::replace(&mut self.output, Arc::from([]));
        let written = if pending.stride == pending.line as u64 {
            cx.ram_write(pending.destination, &output)
        } else {
            (0..)
                .zip(output.chunks_exact(pending.line))
                .try_for_each(|(n, line)| {
                    cx.ram_write(pending.destination + n * pending.stride, line)
                })
        };
        if let Err(error) = written {
            return cx.fail(format!("image converter write failed: {error}"));
        }
        self.set(CONTROL, self.word(CONTROL) & !START);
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
    use fujimod_emulator_devices::Host;
    use fujimod_emulator_devices::test_host::{
        TestHost, advance, advance_from_checkpoint, read, write,
    };

    const BASE: u64 = 0xfffd_5000;
    const LINE: u32 = 143;
    const FROM: u64 = 0x1000;
    const TO: u64 = 0x8000;

    /// The driver's set up: reset, then the picture's geometry and events.
    fn configured(h: &mut TestHost, columns: u32, setup: &[(u64, u32)]) -> Converter {
        let mut d = Converter::new(BASE, LINE, 16).unwrap();
        let control = read(&mut d, h, BASE) as u32;
        assert_eq!(control, READY);
        write(&mut d, h, BASE, control & !READY);
        let control = read(&mut d, h, BASE) as u32;
        assert_eq!(control & READY, READY, "the reset is done");
        write(&mut d, h, BASE, control | 0x10000);
        write(&mut d, h, BASE + EVENT_ENABLE, EVENT_BITS);
        write(&mut d, h, BASE + SOURCE, FROM as u32);
        write(&mut d, h, BASE + DESTINATION, TO as u32);
        for &(offset, value) in setup {
            write(&mut d, h, BASE + offset, value);
        }
        let control = read(&mut d, h, BASE) as u32;
        write(&mut d, h, BASE, control | columns << 8);
        d
    }
    fn start(d: &mut Converter, h: &mut TestHost) {
        let control = read(d, h, BASE) as u32;
        write(d, h, BASE, control | START);
    }
    fn line(h: &TestHost) -> bool {
        h.levels.get(&(0, LINE)).copied().unwrap_or(false)
    }
    fn output(h: &mut TestHost, address: u64, length: usize) -> Vec<u8> {
        h.cx().ram_bytes(address, length).unwrap().to_vec()
    }

    #[test]
    fn a_decoded_picture_becomes_packed_422_with_its_own_pitch() {
        let mut h = TestHost::new();
        // 8x4 samples in lines of 16: Y counts up, Cb and Cr name their place.
        let mut picture: Vec<u8> = (0..64).collect();
        picture.extend((0..16).map(|n| 100 + n));
        picture.extend((0..16).map(|n| 200 + n));
        h.ram_write(FROM, &picture).unwrap();
        let mut d = configured(
            &mut h,
            2,
            &[
                (SOURCE_PITCH, 16),
                (DESTINATION_PITCH, 12),
                (GEOMETRY, 4 << 16 | 4),
            ],
        );
        start(&mut d, &mut h);
        assert_eq!(read(&mut d, &mut h, BASE) as u32 & START, START);
        assert_eq!(d.next_deadline(0), Some(2));
        advance(&mut d, &mut h, 1);
        assert!(!line(&h));
        advance_from_checkpoint(&mut d, &mut h, 2);
        assert!(line(&h));
        assert_eq!(read(&mut d, &mut h, BASE) as u32 & START, 0);
        assert_eq!(read(&mut d, &mut h, BASE + EVENTS) as u32, DONE);
        write(&mut d, &mut h, BASE + EVENT_CLEAR, DONE);
        assert!(!line(&h));
        for (n, expected) in [
            [
                0, 1, 100, 200, 2, 3, 101, 201, 4, 5, 102, 202, 6, 7, 103, 203,
            ],
            [
                16, 17, 100, 200, 18, 19, 101, 201, 20, 21, 102, 202, 22, 23, 103, 203,
            ],
            [
                32, 33, 108, 208, 34, 35, 109, 209, 36, 37, 110, 210, 38, 39, 111, 211,
            ],
        ]
        .iter()
        .enumerate()
        {
            assert_eq!(output(&mut h, TO + n as u64 * 24, 16), expected, "line {n}");
        }
        assert_eq!(output(&mut h, TO + 16, 8), [0; 8], "between two lines");
    }

    #[test]
    fn a_picture_becomes_rgb_through_the_programmed_matrix() {
        let mut h = TestHost::new();
        // Gray, then JPEG red, green and blue.
        let colors = [
            [128, 128, 128, 128],
            [76, 76, 85, 255],
            [150, 150, 44, 21],
            [29, 29, 255, 107],
        ];
        h.ram_write(FROM, &colors.concat()).unwrap();
        let mut d = configured(
            &mut h,
            1,
            &[
                (SOURCE_PITCH, 8),
                (DESTINATION_PITCH, 8),
                (GEOMETRY, 1 << 16 | 8),
                (LUMA, 0x0400_0400),
                (LUMA_BLUE, 0x400),
                (FROM_CB, 0x0716_1ea0),
                (FROM_CR, 0x1d25_059b),
                (ALPHA, 0x10ff),
            ],
        );
        let control = read(&mut d, &mut h, BASE) as u32;
        write(&mut d, &mut h, BASE, control | 1 << 4);
        start(&mut d, &mut h);
        advance(&mut d, &mut h, 1);
        let pixels = output(&mut h, TO, 32);
        // Blue, green and red of gray, red, green and blue.
        for (n, expected) in [[128, 128, 128], [0, 0, 254], [1, 255, 0], [254, 0, 0]]
            .iter()
            .enumerate()
        {
            for pixel in [&pixels[n * 8..][..4], &pixels[n * 8 + 4..][..4]] {
                assert_eq!(pixel[0], 0xff);
                for (level, expected) in pixel[1..].iter().zip(expected) {
                    assert!(level.abs_diff(*expected) <= 2, "color {n}: {pixel:?}");
                }
            }
        }
    }

    #[test]
    fn a_reset_drops_the_job_and_bad_setups_refuse() {
        let mut h = TestHost::new();
        let geometry = |lines: u32| (GEOMETRY, lines << 16 | 8);
        let setup = [(SOURCE_PITCH, 8), (DESTINATION_PITCH, 8), geometry(2)];
        let mut d = configured(&mut h, 1, &setup);
        start(&mut d, &mut h);
        let control = read(&mut d, &mut h, BASE) as u32;
        write(&mut d, &mut h, BASE, control & !READY);
        assert_eq!(d.next_deadline(0), None);
        advance(&mut d, &mut h, 100);
        assert!(!line(&h));
        assert_eq!(d.save()["jobs"], 0);

        for (setup, reason) in [
            ([geometry(0), (SOURCE_PITCH, 8)], "geometry"),
            ([geometry(2), (SOURCE_PITCH, 4)], "geometry"),
            ([geometry(3), (SOURCE_PITCH, 8)], "even 4:2:0"),
        ] {
            for (offset, value) in setup {
                write(&mut d, &mut h, BASE + offset, value);
            }
            let control = d.read(&mut h.cx(), BASE, 4);
            let mut cx = h.cx();
            d.write(&mut cx, BASE, 4, control | u64::from(START));
            assert!(cx.take_refusal().unwrap().contains(reason), "{reason}");
        }
    }
}
