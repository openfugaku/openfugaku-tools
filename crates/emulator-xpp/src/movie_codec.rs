//! X-Processor Pro movie codec at 0xfffcc000: playback and recording.
//!
//! This is the EXR II AVC codec 0xfff60000 (`avc.md` of
//! `fujimod-emulator-exr2-isp-output`) one generation later. The picture
//! addresses, stream windows, commands, frame slots and event bits keep their
//! offsets and meanings; the event word is split into enable, status and clear
//! registers, and the streams are High profile. X-T20 2.11 drives it from the
//! library 0x1553900..0x1556f00, interrupt source 0x3e, GIC line 137.
//!
//! | Offset               | Modeled meaning                                              |
//! | -------------------- | ------------------------------------------------------------ |
//! | `400 + 4*i`          | Picture buffer `i`                                           |
//! | `490/494`, `498/49c` | Base and size of stream windows 0 and 1                      |
//! | `4a4` bits 2/3       | Releases window 0 or 1 to the codec                          |
//! | `4a4` bit 4          | Stream enable                                                |
//! | `4a4` bit 5          | Current window, read-only                                    |
//! | `4ac`                | Byte offset in the current window, read-only                 |
//! | `4b8`                | Address of the encoder's table                               |
//! | `4fc` bit 12 / 15    | Halt request; reads halted once no picture is in flight      |
//! | `c00`                | Command: `400` load the table, `800` initialize, `1000`      |
//! |                      | pause, `2000` finish, `4000` decode, `8000` encode           |
//! | `c20` bits 2-3 / 4   | Mode (1 encode, 2 decode); the table load is running         |
//! | `c24`, `c28`, `c2c`  | Event enable, enabled events, raw events                     |
//! | `c30`                | Clears the events written as ones                            |
//! | `d88`, `d8c`         | Low and high half of an encoded picture's bit count          |
//! | `e00`, `e04`         | Coded width and height of an encode                          |
//! | `e0c`, `e14`         | Frame rate (23, 29, 59 for 24, 30, 60); IDR interval         |
//! | `e20`                | Target rate, modeled in decimal kilobytes per second         |
//! | `e30`, `e34`         | H.264 `profile_idc` and `level_idc`                          |
//! | `f1c` bits 0-3       | Number of picture buffers a decode rotates through           |
//! | `fc0`                | Index of the buffer that holds the decoded picture           |
//!
//! Events: bit 9 or 10, the codec used up stream window 0 or 1; bit 11, a
//! picture is decoded; bit 12, a picture is encoded; bit 13 or 14, a decode
//! session failed (the library then only closes it); bit 14, an encode session
//! paused; bit 15, an encode session finished. The library reads
//! `c28`, clears one event through `c30`, then waits for it to read clear in
//! `c2c`. The line is high while an enabled event is pending.
//!
//! A pause between two pictures raises no event and takes the stream back to
//! the start of window 0. To change its playing speed, the player fills that
//! window from its start (with every sync picture ahead for fast forward, every
//! one behind for rewind), also while the codec reads window 1. It then pauses
//! through 0x15555a0 and starts the next picture without waiting and without a
//! release; an event 14 there ends the playback with "READ ERROR". Pausing a
//! picture in flight refuses.
//!
//! A decode takes one picture of an Annex B stream from the windows, starting
//! where the last picture ended, and moves to the other window when it reaches
//! the end of one. A window that is not released yet holds the decode until
//! the CPU releases it. When both windows name one address, as the player does
//! for a movie's first picture, the stream ends with the window. The decoded
//! picture is written in its coded size: 1920x1088 for a 1920x1080 movie.
//!
//! Declared, not measured: the picture is tightly packed I420, which only the
//! converter 0xfffd5000 reads ([`crate::image_converter`]); the padding below
//! the cropped picture repeats its last line; slots rotate in order; a picture
//! takes the profile's time. A malformed stream refuses.
//!
//! An encode reads one packed 4:2:2 picture, `Y0 Y1 Cb Cr` with two bytes a
//! sample and no gap between lines, from the first picture address. X-Pro2 5.11
//! shows the layout: before the first encode of a 1920x1080 movie it fills the
//! eight lines below the picture, 3840 bytes each from line 1080, with
//! `00 00 80 80`, which is black in that order. The access unit goes to the
//! stream windows where the last one ended, padded with zeros to a word; `4ac`
//! then holds the next one's offset. The library reads `4ac` before each start,
//! and the unit's length, parameter sets included, from `d88` and `d8c`. Only
//! a session's first picture carries parameter sets.
//!
//! X-T20 2.11 and X-E3 1.32 write 30 at `e10` and 60 at `e14` for 59.94 fps.
//! The MOV sync samples are 1, 61, ... so the model takes the IDR interval
//! from `e14`. The software High-profile encoder uses its own rate control,
//! so sizes and bytes differ from a camera's. The second picture address and
//! `e10` are stored only.

mod encode;

use encode::{ENCODE_MODE, Session};
use fujimod_emulator_devices::checkpoint::Checkpoint;
use fujimod_emulator_devices::{Cx, Device, state};
use fujimod_emulator_image_codecs::h264::decode::{self as avc, Bounds, Decoder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Register window size in bytes.
pub const WINDOW: u64 = 0x1000;
const PICTURE: u64 = 0x400;
const STREAM: [(u64, u64); 2] = [(0x490, 0x494), (0x498, 0x49c)];
const STREAM_CONTROL: u64 = 0x4a4;
const STREAM_OFFSET: u64 = 0x4ac;
const TABLE: u64 = 0x4b8;
const HALT: u64 = 0x4fc;
const COMMAND: u64 = 0xc00;
const STATE: u64 = 0xc20;
const EVENT_ENABLE: u64 = 0xc24;
const EVENT_STATUS: u64 = 0xc28;
const EVENT_RAW: u64 = 0xc2c;
const EVENT_CLEAR: u64 = 0xc30;
const CODED_BITS: [u64; 2] = [0xd88, 0xd8c];
const BUFFER_COUNT: u64 = 0xf1c;
const DECODED_BUFFER: u64 = 0xfc0;

const RELEASE: [u32; 2] = [1 << 2, 1 << 3];
const STREAM_ENABLE: u32 = 1 << 4;
const CURRENT_WINDOW: u32 = 1 << 5;
const HALT_REQUEST: u32 = 1 << 12;
const HALTED: u32 = 1 << 15;
const BUSY: u32 = 1 << 4;
const DECODE_MODE: u32 = 2;

const WINDOW_USED: [u32; 2] = [1 << 9, 1 << 10];
const PICTURE_DECODED: u32 = 1 << 11;
/// The event bits the library enables, clears and polls.
const EVENTS: u32 = 0xff00;

/// Ticks of a table load: the EXR II model's setup time.
const SETUP_TICKS: u64 = 2;
/// Bytes read from a window at a time while looking for the picture's end.
const FETCH: u64 = 256 * 1024;
/// Largest coded picture accepted.
const MAX_CODED: usize = 4 * 1024 * 1024;
/// Largest parameter sets [`avc::parameter_sets`] returns.
const MAX_PARAMETERS: usize = 128;
/// Bounds of the coded pictures kept since the last IDR for a checkpoint.
const MAX_HISTORY: usize = 300;
const MAX_HISTORY_BYTES: usize = 256 * 1024 * 1024;

/// A decoded picture waiting for its completion time.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    deadline: u64,
    destination: u64,
    buffer: u32,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    /// Stored registers; a zero word is absent.
    words: BTreeMap<u64, u32>,
    events: u32,
    irq_level: bool,
    mode: u32,
    /// Current stream window, the offset in it, and which windows are released.
    window: usize,
    offset: u64,
    released: [bool; 2],
    /// Windows used up by the decode in flight, reported with its picture.
    used: u32,
    /// A decode waits for its next window.
    waiting: bool,
    table_due: Option<u64>,
    pending: Option<Pending>,
    next_buffer: u32,
    pictures: u64,
    stream_bytes: u64,
    /// Lengths of the checkpoint blobs.
    carried_len: usize,
    parameters_len: usize,
    picture_len: usize,
    history_lengths: Vec<usize>,
    /// The coded pictures since the last IDR outgrew the checkpoint bounds.
    history_truncated: bool,
    #[serde(default)]
    session: Session,
}
pub struct Codec {
    base: u64,
    irq: u32,
    samples_per_tick: u64,
    state: State,
    /// Stream bytes read and not decoded: the start of a picture that
    /// continues in the next window, or the zeros that close the last one.
    carried: Arc<[u8]>,
    /// Parameter sets of the session; a decode prepends them to an IDR that
    /// has none.
    parameters: Arc<[u8]>,
    /// The picture in flight: decoded samples, or an encode's access unit.
    picture: Arc<[u8]>,
    /// Coded pictures since the last IDR. Decoding them again rebuilds the
    /// host decoder after a restore; an encode keeps its planar inputs instead.
    history: Vec<Arc<[u8]>>,
    decoder: Option<Decoder>,
    encoder: Option<fujimod_emulator_image_codecs::h264::Codec>,
}

/// Length of the first picture in `stream`, without its trailing zeros. `None`
/// when the stream ends before the picture does.
fn picture_end(stream: &[u8]) -> Result<Option<usize>, String> {
    // The next start code, or the end of `stream` when only zeros are left.
    let start_code = |mut at: usize| -> Option<usize> {
        while stream.get(at) == Some(&0) {
            at += 1;
        }
        if at == stream.len() {
            return Some(at);
        }
        (at >= 2 && stream[at] == 1 && stream[at - 2..at] == [0, 0]).then_some(at + 1)
    };
    let mut at = start_code(0).ok_or("movie stream has no start code")?;
    let mut end = None;
    loop {
        // A slice and its first syntax element, first_mb_in_slice, need two bytes.
        let Some(&[header, first]) = stream.get(at..at + 2) else {
            return Ok(end);
        };
        if header & 0x80 != 0 {
            return Err("movie stream has a damaged NAL header".into());
        }
        let slice = matches!(header & 31, 1 | 5);
        // Anything but a later slice of the same picture starts the next one.
        if end.is_some() && !(slice && first & 0x80 == 0) {
            return Ok(end);
        }
        // H.264 Annex B, B.1.1: a NAL ends at 000000 or 000001.
        let Some(length) = stream[at..]
            .windows(3)
            .position(|bytes| bytes[..2] == [0, 0] && bytes[2] <= 1)
        else {
            return Ok(None);
        };
        if slice {
            end = Some(at + length);
        }
        match start_code(at + length) {
            Some(next) => at = next,
            None if end.is_some() => return Ok(end),
            None => return Err("movie stream has no start code after a NAL".into()),
        }
    }
}

/// Whether an Annex B picture holds a NAL of `kind`.
fn has_nal(picture: &[u8], kind: u8) -> bool {
    picture
        .windows(4)
        .any(|bytes| bytes[..3] == [0, 0, 1] && bytes[3] & 31 == kind)
}

/// Pad a cropped I420 picture to its coded size, repeating the last sample of
/// each line and the last line of each plane.
fn coded_i420(picture: &avc::Picture) -> Vec<u8> {
    let sequence = picture.sequence;
    let mut out = Vec::with_capacity(sequence.coded_width * sequence.coded_height * 3 / 2);
    let mut plane = |source: &[u8], width: usize, coded_width: usize, coded_height: usize| {
        let start = out.len();
        for line in source.chunks_exact(width) {
            out.extend_from_slice(line);
            out.resize(out.len() + coded_width - width, line[width - 1]);
        }
        let last = out.len() - coded_width;
        while out.len() < start + coded_width * coded_height {
            out.extend_from_within(last..last + coded_width);
        }
    };
    let luma = sequence.width * sequence.height;
    let (y, chroma) = picture.i420.split_at(luma);
    let (cb, cr) = chroma.split_at(luma / 4);
    plane(
        y,
        sequence.width,
        sequence.coded_width,
        sequence.coded_height,
    );
    for source in [cb, cr] {
        plane(
            source,
            sequence.width / 2,
            sequence.coded_width / 2,
            sequence.coded_height / 2,
        );
    }
    out
}

impl Codec {
    pub fn new(base: u64, irq: u32, samples_per_tick: u64) -> Result<Self, String> {
        if base & 0xfff != 0 || !(32..512).contains(&irq) || samples_per_tick == 0 {
            return Err("Invalid X-Processor Pro movie codec".into());
        }
        Ok(Self {
            base,
            irq,
            samples_per_tick,
            state: State::default(),
            carried: Arc::from([]),
            parameters: Arc::from([]),
            picture: Arc::from([]),
            history: Vec::new(),
            decoder: None,
            encoder: None,
        })
    }
    /// The registers the library uses.
    fn valid(offset: u64) -> bool {
        matches!(offset,
            0x400..=0x4a0 | 0x4a4 | 0x4ac..=0x4b8 | 0x4c4 | 0x4c8 | 0x4fc |
            0xa40..=0xa8c | 0xb90 | 0xbd0..=0xbe0 |
            0xc00 | 0xc20..=0xc30 | 0xc40..=0xc7c | 0xc80..=0xc88 | 0xcc4 |
            0xd88 | 0xd8c | 0xde8 |
            0xe00 | 0xe04 | 0xe0c..=0xe20 | 0xe30..=0xe48 | 0xe58 | 0xe5c |
            0xe68..=0xe88 | 0xe94 | 0xea0 |
            0xf14 | 0xf18 | 0xf1c | 0xfc0)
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
    fn raise(&mut self, cx: &mut Cx<'_>, events: u32) {
        self.state.events |= events;
        self.update_line(cx);
    }
    /// Drop the work in flight.
    fn abandon(&mut self) {
        self.state.pending = None;
        self.state.waiting = false;
        self.state.used = 0;
        self.picture = Arc::from([]);
    }
    fn initialize(&mut self, cx: &mut Cx<'_>) {
        self.abandon();
        self.reset_encode();
        self.state.table_due = None;
        self.state.mode = 0;
        self.state.window = 0;
        self.state.offset = 0;
        self.state.released = [false; 2];
        self.state.next_buffer = 0;
        self.carried = Arc::from([]);
        self.decoder = None;
        self.set(HALT, 0);
        self.set(DECODED_BUFFER, 0);
        self.state.events = 0;
        self.update_line(cx);
    }
    fn command(&mut self, cx: &mut Cx<'_>, value: u32) -> Result<(), String> {
        let now = cx.now();
        match value {
            0x400 => {
                cx.ram_bytes(u64::from(self.word(TABLE)), 4)?;
                self.state.table_due = Some(
                    now.checked_add(SETUP_TICKS)
                        .ok_or("movie codec deadline overflow")?,
                );
                Ok(())
            }
            0x800 => {
                self.initialize(cx);
                Ok(())
            }
            0x1000 if self.state.mode == ENCODE_MODE => self.pause_encode(cx),
            0x1000 if self.state.pending.is_none() && !self.state.waiting => {
                self.state.window = 0;
                self.state.offset = 0;
                self.state.released = [true; 2];
                self.carried = Arc::from([]);
                Ok(())
            }
            0x1000 => {
                cx.unsupported("pausing a movie picture in flight is not modeled");
                Ok(())
            }
            0x4000 => self.start_decode(cx),
            0x2000 => self.finish_encode(cx),
            0x8000 => self.start_encode(cx),
            _ => Err(format!("movie codec command {value:#x} is unknown")),
        }
    }
    fn start_decode(&mut self, cx: &mut Cx<'_>) -> Result<(), String> {
        if self.state.mode == ENCODE_MODE {
            return Err("movie decode started in an encode session".into());
        }
        if self.state.pending.is_some() || self.state.waiting {
            return Err("movie decode started while a picture is in flight".into());
        }
        if self.word(HALT) & HALT_REQUEST != 0 {
            return Err("movie decode started while the codec is halted".into());
        }
        if self.word(STREAM_CONTROL) & STREAM_ENABLE == 0 {
            return Err("movie decode started without its stream".into());
        }
        self.state.mode = DECODE_MODE;
        self.state.waiting = true;
        self.fetch(cx)
    }
    /// Read the stream up to the end of its next picture and decode it, or
    /// stop at a window the CPU has not released.
    fn fetch(&mut self, cx: &mut Cx<'_>) -> Result<(), String> {
        let windows = STREAM.map(|(base, size)| {
            (
                u64::from(self.word(base)),
                u64::from(self.word(size)) & 0xfff_ffff,
            )
        });
        let mut stream = self.carried.to_vec();
        loop {
            let window = self.state.window;
            let (base, size) = windows[window];
            if !self.state.released[window] {
                // The CPU refills a window once it is told that it is used up.
                let used = std::mem::take(&mut self.state.used);
                self.raise(cx, used);
                self.carried = stream.into();
                return Ok(());
            }
            if size == 0 || self.state.offset >= size {
                return Err("movie stream window is empty".into());
            }
            let length = (size - self.state.offset).min(FETCH);
            let known = stream.len();
            stream.extend_from_slice(&cx.ram_bytes(base + self.state.offset, length as usize)?);
            if let Some(end) = picture_end(&stream)? {
                // Zeros before this read stay carried: they can belong to the
                // next start code.
                let read = end.max(known);
                self.advance_stream((read - known) as u64, size);
                self.carried = stream[end..read].into();
                stream.truncate(end);
                return self.decode(cx, stream);
            }
            self.advance_stream(length, size);
            if stream.len() > MAX_CODED {
                return Err("movie picture exceeds the largest coded size".into());
            }
            if self.state.window != window && windows[0].0 == windows[1].0 {
                self.carried = Arc::from([]);
                return self.decode(cx, stream);
            }
        }
    }
    /// Move the stream position within or past the end of the current window.
    fn advance_stream(&mut self, bytes: u64, size: u64) {
        self.state.offset += bytes;
        if self.state.offset == size {
            let window = self.state.window;
            self.state.released[window] = false;
            self.state.used |= WINDOW_USED[window];
            self.state.window ^= 1;
            self.state.offset = 0;
        }
    }
    fn decode(&mut self, cx: &mut Cx<'_>, mut coded: Vec<u8>) -> Result<(), String> {
        self.state.waiting = false;
        self.state.stream_bytes += coded.len() as u64;
        let parameters = avc::parameter_sets(&coded)?;
        let own_parameters = !parameters.is_empty();
        if own_parameters {
            self.parameters = parameters.into();
        }
        if has_nal(&coded, 5) {
            if !own_parameters {
                coded.splice(0..0, self.parameters.iter().copied());
            }
            self.history.clear();
            self.state.history_truncated = false;
            self.decoder = None;
        }
        if self.decoder.is_none() {
            let mut decoder = Decoder::new_movie_bounded(&[], Bounds::UHD)?;
            for picture in &self.history {
                decoder.decode_movie_unit(picture)?;
            }
            self.decoder = Some(decoder);
        }
        let decoder = self.decoder.as_mut().unwrap();
        let picture = decoder.decode_movie_unit(&coded).map_err(|error| {
            let number = self.state.pictures + 1;
            format!("movie picture {number} of {} bytes: {error}", coded.len())
        })?;
        let picture = coded_i420(&picture);
        self.remember(coded.into());
        let buffers = self.word(BUFFER_COUNT) & 0xf;
        if buffers == 0 {
            return Err("movie decode has no picture buffers".into());
        }
        let buffer = self.state.next_buffer % buffers;
        let destination = u64::from(self.word(PICTURE + 4 * u64::from(buffer)));
        // Refuse an unmapped destination before accepting the work.
        cx.ram_bytes(destination, picture.len())?;
        let samples = picture.len() as u64 * 2 / 3;
        self.state.pending = Some(Pending {
            deadline: cx
                .now()
                .checked_add(samples.div_ceil(self.samples_per_tick))
                .ok_or("movie codec deadline overflow")?,
            destination,
            buffer,
        });
        self.state.next_buffer = (buffer + 1) % buffers;
        self.picture = picture.into();
        Ok(())
    }
    fn remember(&mut self, coded: Arc<[u8]>) {
        let bytes: usize = self.history.iter().map(|picture| picture.len()).sum();
        if self.history.len() >= MAX_HISTORY || bytes + coded.len() > MAX_HISTORY_BYTES {
            self.state.history_truncated = true;
        }
        if self.state.history_truncated {
            self.history.clear();
        } else {
            self.history.push(coded);
        }
    }
    fn snapshot(&self) -> State {
        State {
            carried_len: self.carried.len(),
            parameters_len: self.parameters.len(),
            picture_len: self.picture.len(),
            history_lengths: self.history.iter().map(|picture| picture.len()).collect(),
            ..self.state.clone()
        }
    }
    fn decoded(&self, saved: &Checkpoint) -> Result<State, String> {
        let state: State = saved.decode(self.name())?;
        let lengths = [state.carried_len, state.parameters_len, state.picture_len]
            .into_iter()
            .chain(state.history_lengths.iter().copied());
        if !saved.blobs().iter().map(|blob| blob.len()).eq(lengths) {
            return Err("movie codec checkpoint blob sizes differ".into());
        }
        let window = |base: u64| u64::from(state.words.get(&base).copied().unwrap_or(0));
        let enable = state.words.get(&EVENT_ENABLE).copied().unwrap_or(0);
        if state
            .words
            .iter()
            .any(|(&offset, &value)| offset & 3 != 0 || !Self::valid(offset) || value == 0)
            || state.events & !EVENTS != 0
            || state.irq_level != (state.events & enable != 0)
            || !matches!(state.mode, 0 | ENCODE_MODE | DECODE_MODE)
            || state.window > 1
            || state.used & !(WINDOW_USED[0] | WINDOW_USED[1]) != 0
            || state.offset != 0 && state.offset >= window(STREAM[state.window].1) & 0xfff_ffff
            || state.history_truncated
            || state.history_lengths.len() > MAX_HISTORY
            || state.history_lengths.iter().sum::<usize>() > MAX_HISTORY_BYTES
            || state.parameters_len > MAX_PARAMETERS
            || state.carried_len > MAX_CODED + FETCH as usize
            || (state.pending.is_some() || state.session.coded.is_some())
                != (state.picture_len != 0)
            || !state
                .session
                .valid(state.picture_len, &state.history_lengths)
            || state.mode == ENCODE_MODE && (state.pending.is_some() || state.waiting)
            || state.mode != ENCODE_MODE && state.session.config.is_some()
            || state.pending.is_some() && state.waiting
        {
            return Err("movie codec checkpoint state differs".into());
        }
        Ok(state)
    }
}
impl Device for Codec {
    fn name(&self) -> &'static str {
        "xpp-movie-codec"
    }
    fn read(&mut self, cx: &mut Cx<'_>, address: u64, size: u8) -> u64 {
        let offset = address.wrapping_sub(self.base);
        if size != 4 || offset & 3 != 0 || offset >= WINDOW || !Self::valid(offset) {
            cx.unmodeled();
            return 0;
        }
        u64::from(match offset {
            STREAM_CONTROL => {
                self.word(STREAM_CONTROL) & !CURRENT_WINDOW
                    | (self.state.window as u32 * CURRENT_WINDOW)
            }
            STREAM_OFFSET => self.state.offset as u32,
            HALT => {
                let halt = self.word(HALT) & !HALTED;
                if halt & HALT_REQUEST != 0 {
                    halt | HALTED
                } else {
                    halt
                }
            }
            COMMAND | EVENT_CLEAR => 0,
            STATE => (self.state.mode << 2) | (u32::from(self.state.table_due.is_some()) * BUSY),
            EVENT_STATUS => self.state.events & self.word(EVENT_ENABLE),
            EVENT_RAW => self.state.events,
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
            STREAM_CONTROL => {
                self.set(STREAM_CONTROL, value & !CURRENT_WINDOW);
                for (released, bit) in self.state.released.iter_mut().zip(RELEASE) {
                    *released |= value & bit != 0;
                }
                if self.state.waiting
                    && let Err(error) = self.fetch(cx)
                {
                    cx.fail(error);
                }
            }
            HALT => {
                self.set(HALT, value & !HALTED);
                if value & HALT_REQUEST != 0 {
                    self.abandon();
                    if self.state.mode == ENCODE_MODE {
                        self.reset_encode();
                    }
                }
            }
            COMMAND => {
                if let Err(error) = self.command(cx, value) {
                    cx.fail(error);
                }
            }
            EVENT_ENABLE => {
                if value & !EVENTS != 0 {
                    return cx.unsupported("movie codec event enable has unknown bits");
                }
                self.set(EVENT_ENABLE, value);
                self.update_line(cx);
            }
            EVENT_CLEAR => {
                self.state.events &= !value;
                self.update_line(cx);
            }
            STREAM_OFFSET | STATE | EVENT_STATUS | EVENT_RAW | DECODED_BUFFER => {
                cx.unsupported("movie codec status word is read-only");
            }
            _ if CODED_BITS.contains(&offset) => {
                cx.unsupported("movie codec status word is read-only");
            }
            _ => self.set(offset, value),
        }
    }
    fn advance(&mut self, cx: &mut Cx<'_>) {
        let now = cx.now();
        if self.state.table_due.is_some_and(|due| now >= due) {
            self.state.table_due = None;
        }
        if let Some(pending) = self.state.pending.filter(|p| now >= p.deadline) {
            self.state.pending = None;
            let picture = std::mem::replace(&mut self.picture, Arc::from([]));
            if let Err(error) = cx.ram_write(pending.destination, &picture) {
                return cx.fail(format!("movie picture write failed: {error}"));
            }
            self.set(DECODED_BUFFER, pending.buffer);
            self.state.pictures += 1;
            let used = std::mem::take(&mut self.state.used);
            self.raise(cx, PICTURE_DECODED | used);
        }
        self.advance_encode(cx);
    }
    fn next_deadline(&self, _now: u64) -> Option<u64> {
        [
            self.state.table_due,
            self.state.pending.map(|p| p.deadline),
            self.state.session.deadline(),
        ]
        .into_iter()
        .flatten()
        .min()
    }
    fn save(&self) -> Value {
        json!({
            "registers": self.state.words,
            "events": self.state.events,
            "irq": self.state.irq_level,
            "mode": self.state.mode,
            "window": self.state.window,
            "offset": self.state.offset,
            "released": self.state.released,
            "waiting": self.state.waiting,
            "pending": self.state.pending,
            "encode": self.state.session,
            "pictures": self.state.pictures,
            "stream_bytes": self.state.stream_bytes,
        })
    }
    fn checkpoint(&self) -> Result<Checkpoint, String> {
        if self.state.history_truncated {
            return Err("movie sequence is too long for a checkpoint".into());
        }
        let mut blobs: Vec<Arc<[u8]>> = vec![
            self.carried.clone(),
            self.parameters.clone(),
            self.picture.clone(),
        ];
        blobs.extend(self.history.iter().cloned());
        Ok(Checkpoint::encode(self.name(), &self.snapshot())?.with_blobs(blobs))
    }
    fn validate_checkpoint(&self, saved: &Checkpoint) -> Result<(), String> {
        self.decoded(saved).map(|_| ())
    }
    fn restore_checkpoint(&mut self, saved: &Checkpoint) -> Result<(), String> {
        self.state = self.decoded(saved)?;
        self.carried = saved.blobs()[0].clone();
        self.parameters = saved.blobs()[1].clone();
        self.picture = saved.blobs()[2].clone();
        self.history = saved.blobs()[3..].to_vec();
        self.decoder = None;
        self.encoder = None;
        Ok(())
    }
    fn fingerprint(&self) -> Result<Value, String> {
        if self.state.history_truncated {
            return Err("movie sequence is too long for a fingerprint".into());
        }
        Ok(json!({
            "state": self.snapshot(),
            "carried": state::bytes(&self.carried),
            "parameters": state::bytes(&self.parameters),
            "picture": state::bytes(&self.picture),
            "history": self.history.iter().map(|p| state::bytes(p)).collect::<Vec<_>>(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fujimod_emulator_devices::Host;
    use fujimod_emulator_devices::test_host::{
        TestHost, advance, advance_from_checkpoint, read, write,
    };
    use fujimod_emulator_image_codecs::h264::{Direct, DirectConfig};

    const BASE: u64 = 0xfffc_c000;
    const LINE: u32 = 137;
    const WINDOWS: [u64; 2] = [0x8000, 0xa000];
    const BUFFERS: [u64; 3] = [0x1000, 0x2000, 0x3000];
    const WIDTH: usize = 32;
    const HEIGHT: usize = 16;
    const PICTURE_BYTES: usize = WIDTH * HEIGHT * 3 / 2;

    /// A few moving pictures, coded as one IDR and P pictures.
    fn clip(pictures: usize) -> Vec<Vec<u8>> {
        let mut encoder = Direct::new(DirectConfig {
            width: WIDTH,
            height: HEIGHT,
            frames_per_second: 30,
            bitrate: 0,
            gop: 60,
            level_idc: 30,
        })
        .unwrap();
        (0..pictures)
            .map(|n| {
                let mut frame = vec![128; PICTURE_BYTES];
                for (i, luma) in frame[..WIDTH * HEIGHT].iter_mut().enumerate() {
                    *luma = if (i % WIDTH + n * 4) % 16 < 8 {
                        60
                    } else {
                        180
                    };
                }
                encoder.encode_i420(&frame).unwrap()
            })
            .collect()
    }
    /// What the host decoder makes of the same clip.
    fn expected(clip: &[Vec<u8>]) -> Vec<Vec<u8>> {
        let mut decoder = Decoder::new_movie(&[]).unwrap();
        clip.iter()
            .map(|coded| coded_i420(&decoder.decode_movie_unit(coded).unwrap()))
            .collect()
    }
    fn opened(h: &mut TestHost, sizes: [u32; 2]) -> Codec {
        let mut d = Codec::new(BASE, LINE, 64).unwrap();
        write(&mut d, h, BASE + COMMAND, 0x800);
        for (i, buffer) in BUFFERS.iter().enumerate() {
            write(&mut d, h, BASE + PICTURE + 4 * i as u64, *buffer as u32);
        }
        write(&mut d, h, BASE + BUFFER_COUNT, 3);
        for ((registers, window), size) in STREAM.iter().zip(WINDOWS).zip(sizes) {
            write(&mut d, h, BASE + registers.0, window as u32);
            write(&mut d, h, BASE + registers.1, size);
        }
        write(&mut d, h, BASE + STREAM_CONTROL, 0x1e);
        write(&mut d, h, BASE + EVENT_CLEAR, 0xff00);
        write(&mut d, h, BASE + EVENT_ENABLE, 0x6e00);
        d
    }
    fn line(h: &TestHost) -> bool {
        h.levels.get(&(0, LINE)).copied().unwrap_or(false)
    }
    /// Clear one event the way the library's handler does.
    fn acknowledge(d: &mut Codec, h: &mut TestHost, event: u32) {
        assert_ne!(read(d, h, BASE + EVENT_STATUS) as u32 & event, 0);
        write(d, h, BASE + EVENT_CLEAR, event);
        assert_eq!(read(d, h, BASE + EVENT_RAW) as u32 & event, 0);
    }
    fn picture(h: &mut TestHost, buffer: usize) -> Vec<u8> {
        h.cx()
            .ram_bytes(BUFFERS[buffer], PICTURE_BYTES)
            .unwrap()
            .to_vec()
    }

    #[test]
    fn pictures_decode_in_order_into_rotating_buffers() {
        let mut h = TestHost::new();
        let clip = clip(4);
        let expected = expected(&clip);
        h.ram_write(WINDOWS[0], &clip.concat()).unwrap();
        let mut d = opened(&mut h, [0x2000, 0x2000]);
        let mut now = 0;
        for (n, expected) in expected.iter().enumerate() {
            write(&mut d, &mut h, BASE + COMMAND, 0x4000);
            let due = now + (WIDTH * HEIGHT / 64) as u64;
            assert_eq!(d.next_deadline(now), Some(due));
            advance(&mut d, &mut h, due - 1);
            assert!(!line(&h), "picture {n} is not done yet");
            now = due;
            advance_from_checkpoint(&mut d, &mut h, now);
            assert!(line(&h));
            assert_eq!(read(&mut d, &mut h, BASE + STATE), 2 << 2);
            assert_eq!(
                read(&mut d, &mut h, BASE + DECODED_BUFFER),
                (n % 3) as u64,
                "buffer of picture {n}"
            );
            acknowledge(&mut d, &mut h, PICTURE_DECODED);
            assert!(!line(&h));
            assert_eq!(&picture(&mut h, n % 3), expected, "picture {n}");
        }
        assert_eq!(d.save()["pictures"], 4);
        assert_eq!(d.save()["stream_bytes"], clip.concat().len());
    }

    #[test]
    fn a_stream_crosses_windows_and_waits_for_the_released_one() {
        let clip = clip(12);
        let expected = expected(&clip);
        let stream = clip.concat();
        // Windows smaller than the first picture, so pictures and start codes
        // cross at every kind of position.
        for size in [clip[0].len() - 4, 61, 64] {
            let mut h = TestHost::new();
            let mut parts = stream.chunks(size);
            let refill = |h: &mut TestHost, window: usize, part: Option<&[u8]>| {
                let mut bytes = part.unwrap_or(&[]).to_vec();
                bytes.resize(size, 0);
                h.ram_write(WINDOWS[window], &bytes).unwrap();
            };
            refill(&mut h, 0, parts.next());
            refill(&mut h, 1, parts.next());
            let mut d = opened(&mut h, [size as u32; 2]);
            let mut now = 0;
            for (n, expected) in expected.iter().enumerate() {
                write(&mut d, &mut h, BASE + COMMAND, 0x4000);
                loop {
                    let status = read(&mut d, &mut h, BASE + EVENT_STATUS) as u32;
                    if let Some(window) = (0..2).find(|&w| status & WINDOW_USED[w] != 0) {
                        acknowledge(&mut d, &mut h, WINDOW_USED[window]);
                        refill(&mut h, window, parts.next());
                        write(
                            &mut d,
                            &mut h,
                            BASE + STREAM_CONTROL,
                            STREAM_ENABLE | RELEASE[window],
                        );
                    } else if status & PICTURE_DECODED != 0 {
                        acknowledge(&mut d, &mut h, PICTURE_DECODED);
                        break;
                    } else {
                        now = d.next_deadline(now).expect("the decode makes progress");
                        advance_from_checkpoint(&mut d, &mut h, now);
                    }
                }
                assert_eq!(
                    &picture(&mut h, n % 3),
                    expected,
                    "picture {n}, window {size}"
                );
            }
        }
    }

    #[test]
    fn one_aliased_window_ends_its_stream() {
        let mut h = TestHost::new();
        let clip = clip(1);
        let expected = expected(&clip);
        h.ram_write(WINDOWS[0], &clip[0]).unwrap();
        let mut d = opened(&mut h, [clip[0].len() as u32; 2]);
        write(&mut d, &mut h, BASE + STREAM[1].0, WINDOWS[0] as u32);
        write(&mut d, &mut h, BASE + COMMAND, 0x4000);
        advance(&mut d, &mut h, 1000);
        assert_eq!(picture(&mut h, 0), expected[0]);
    }

    #[test]
    fn halting_drops_the_picture_and_initializing_resumes() {
        let mut h = TestHost::new();
        let clip = clip(1);
        h.ram_write(WINDOWS[0], &clip[0]).unwrap();
        let mut d = opened(&mut h, [0x2000, 0x2000]);
        write(&mut d, &mut h, BASE + COMMAND, 0x4000);
        assert_eq!(read(&mut d, &mut h, BASE + HALT), 0);
        write(&mut d, &mut h, BASE + HALT, HALT_REQUEST);
        assert_eq!(
            read(&mut d, &mut h, BASE + HALT) as u32,
            HALT_REQUEST | HALTED
        );
        advance(&mut d, &mut h, 1000);
        assert!(!line(&h));
        assert_eq!(d.save()["pictures"], 0);
        write(&mut d, &mut h, BASE + COMMAND, 0x800);
        assert_eq!(read(&mut d, &mut h, BASE + HALT), 0);
        write(&mut d, &mut h, BASE + STREAM_CONTROL, 0x1e);
        write(&mut d, &mut h, BASE + COMMAND, 0x4000);
        advance(&mut d, &mut h, 2000);
        assert_eq!(d.save()["pictures"], 1);
    }

    #[test]
    fn the_table_load_takes_its_time() {
        let mut h = TestHost::new();
        let mut d = opened(&mut h, [0x2000, 0x2000]);
        write(&mut d, &mut h, BASE + COMMAND, 0x400);
        assert_eq!(read(&mut d, &mut h, BASE + STATE) as u32, BUSY);
        advance(&mut d, &mut h, SETUP_TICKS);
        assert_eq!(read(&mut d, &mut h, BASE + STATE), 0);
    }

    #[test]
    fn a_pause_between_pictures_is_silent_and_restarts_the_stream_in_window_0() {
        let mut h = TestHost::new();
        let clip = clip(3);
        let expected = expected(&clip);
        // The second picture ends in window 1, and window 0 is not released.
        let size = clip[0].len() + 8;
        let stream = clip.concat();
        h.ram_write(WINDOWS[0], &stream[..size]).unwrap();
        h.ram_write(WINDOWS[1], &stream[size..]).unwrap();
        let mut d = opened(&mut h, [size as u32, 0x2000]);
        let decode = |d: &mut Codec, h: &mut TestHost, buffer: usize, n: usize| {
            write(d, h, BASE + COMMAND, 0x4000);
            let done = d.next_deadline(h.now).unwrap();
            advance(d, h, done);
            write(d, h, BASE + EVENT_CLEAR, 0xff00);
            assert_eq!(&picture(h, buffer), &expected[n], "picture {n}");
        };
        decode(&mut d, &mut h, 0, 0);
        decode(&mut d, &mut h, 1, 1);
        assert_ne!(
            read(&mut d, &mut h, BASE + STREAM_CONTROL) as u32 & CURRENT_WINDOW,
            0
        );
        // The player fills window 0 again, pauses and starts at once.
        h.ram_write(WINDOWS[0], &stream[..size]).unwrap();
        write(&mut d, &mut h, BASE + COMMAND, 0x1000);
        assert!(!line(&h));
        assert_eq!(d.next_deadline(h.now), None);
        assert_eq!(read(&mut d, &mut h, BASE + STREAM_OFFSET), 0);
        decode(&mut d, &mut h, 2, 0);
    }

    #[test]
    fn a_picture_ends_at_the_next_picture_and_not_at_its_own_slices() {
        let first: &[u8] = &[0, 0, 0, 1, 0x65, 0x88, 1, 2];
        let more: &[u8] = &[0, 0, 0, 1, 0x65, 0x40, 3];
        let next: &[u8] = &[0, 0, 0, 1, 0x41, 0x9a, 4];
        let end = |parts: &[&[u8]]| picture_end(&parts.concat()).unwrap();
        assert_eq!(end(&[first]), None, "the slice may continue");
        assert_eq!(end(&[first, &[0, 0, 0]]), Some(8));
        assert_eq!(end(&[first, next]), Some(8));
        assert_eq!(end(&[first, more, next]), Some(15));
        assert_eq!(end(&[first, more]), None);
        assert_eq!(end(&[&[0; 9], first, &[0, 0, 0, 7, 7]]), Some(17));
        assert_eq!(end(&[&[0; 9]]), None);
        assert!(picture_end(&[1, 2, 3, 4]).is_err());
    }

    #[test]
    fn unknown_commands_and_unset_encodes_refuse() {
        let mut h = TestHost::new();
        let mut d = opened(&mut h, [0x2000, 0x2000]);
        let refusal = |d: &mut Codec, h: &mut TestHost, value: u64| {
            let mut cx = h.cx();
            d.write(&mut cx, BASE + COMMAND, 4, value);
            cx.take_refusal().unwrap()
        };
        assert!(refusal(&mut d, &mut h, 0x100).contains("unknown"));
        for encoding in [0x2000, 0x8000] {
            assert!(refusal(&mut d, &mut h, encoding).contains("not modeled"));
        }
        for (offset, value) in ENCODE_SETUP {
            write(&mut d, &mut h, BASE + offset, value);
        }
        write(&mut d, &mut h, BASE + 0xe38, 0x9000);
        assert!(refusal(&mut d, &mut h, 0x8000).contains("+0xe38"));
        h.ram_write(WINDOWS[0], &[1, 2, 3, 4]).unwrap();
        assert!(refusal(&mut d, &mut h, 0x4000).contains("no start code"));
    }

    /// The library's setup of an encode, for a 32x16 movie in groups of two.
    const ENCODE_SETUP: [(u64, u32); 12] = [
        (0xe00, WIDTH as u32),
        (0xe04, HEIGHT as u32),
        (0xe0c, 59),
        (0xe10, 1),
        (0xe14, 2),
        (0xe20, 100),
        (0xe30, 100),
        (0xe34, 42),
        (0xe38, 0x8000),
        (0xe44, 4),
        (0xe48, 0x400),
        (0xea0, 0x100),
    ];
    /// A packed picture of blocks, shifted by `n`.
    fn packed(n: usize) -> Vec<u8> {
        (0..WIDTH * HEIGHT / 2)
            .flat_map(|pair| {
                let luma = |x: usize| if (x + 4 * n) % 16 < 8 { 60 } else { 180 };
                let x = pair * 2 % WIDTH;
                [luma(x), luma(x + 1), 100, 160]
            })
            .collect()
    }
    fn recording(h: &mut TestHost, sizes: [u32; 2]) -> Codec {
        let mut d = opened(h, sizes);
        write(&mut d, h, BASE + EVENT_ENABLE, 0xd600);
        for (offset, value) in ENCODE_SETUP {
            write(&mut d, h, BASE + offset, value);
        }
        d
    }
    /// Encode picture `n` and return its bytes in the stream windows.
    fn encoded(d: &mut Codec, h: &mut TestHost, n: usize, sizes: [u32; 2]) -> Vec<u8> {
        h.ram_write(BUFFERS[0], &packed(n)).unwrap();
        let from = read(d, h, BASE + STREAM_OFFSET) as usize;
        let window = usize::from(read(d, h, BASE + STREAM_CONTROL) as u32 & CURRENT_WINDOW != 0);
        write(d, h, BASE + COMMAND, 0x8000);
        assert!(!line(h), "the picture takes time");
        let deadline = d.next_deadline(h.now).unwrap();
        advance(d, h, deadline);
        assert!(line(h));
        let bits = read(d, h, BASE + CODED_BITS[1]) << 16 | read(d, h, BASE + CODED_BITS[0]);
        let length = (bits as usize).div_ceil(8);
        let first = length.min(sizes[window] as usize - from);
        let cx = h.cx();
        let mut bytes = cx
            .ram_bytes(WINDOWS[window] + from as u64, first)
            .unwrap()
            .to_vec();
        bytes.extend_from_slice(&cx.ram_bytes(WINDOWS[window ^ 1], length - first).unwrap());
        bytes
    }

    #[test]
    fn an_encode_writes_pictures_that_decode_and_finishes() {
        let sizes = [0x2000, 0x2000];
        let mut h = TestHost::new();
        let mut d = recording(&mut h, sizes);
        let mut decoder = Decoder::new_movie(&[]).unwrap();
        let mut parameters = Vec::new();
        for n in 0..5 {
            let mut unit = encoded(&mut d, &mut h, n, sizes);
            assert_eq!(has_nal(&unit, 7), n == 0, "only the first has an SPS");
            assert_eq!(has_nal(&unit, 5), n % 2 == 0, "groups of two");
            acknowledge(&mut d, &mut h, 1 << 12);
            assert!(!line(&h));
            if n == 0 {
                parameters = avc::parameter_sets(&unit).unwrap();
                assert_eq!(parameters[5], 100, "High profile SPS");
                assert_eq!(parameters[7], 42, "level from the encoder setup");
            } else if n % 2 == 0 {
                unit.splice(0..0, parameters.iter().copied());
            }
            let shown = decoder.decode_movie_unit(&unit).unwrap();
            assert_eq!(
                (shown.sequence.width, shown.sequence.height),
                (WIDTH, HEIGHT)
            );
            for (x, luma) in shown.i420[..WIDTH].iter().enumerate() {
                let expected = packed(n)[x / 2 * 4 + x % 2];
                assert!(
                    luma.abs_diff(expected) < 24,
                    "picture {n} sample {x}: {luma}"
                );
            }
            assert!(shown.i420[WIDTH * HEIGHT].abs_diff(100) < 8, "Cb");
            assert!(shown.i420[WIDTH * HEIGHT * 5 / 4].abs_diff(160) < 8, "Cr");
        }
        for (command, event) in [(0x1000, 1 << 14), (0x2000, 1 << 15)] {
            write(&mut d, &mut h, BASE + COMMAND, command);
            let deadline = d.next_deadline(h.now).unwrap();
            advance(&mut d, &mut h, deadline);
            acknowledge(&mut d, &mut h, event);
        }
        assert!(d.next_deadline(h.now).is_none());
    }

    #[test]
    fn an_encode_crosses_windows_and_refuses_one_that_is_not_released() {
        let mut h = TestHost::new();
        let mut d = recording(&mut h, [0x2000, 0x2000]);
        let whole = encoded(&mut d, &mut h, 0, [0x2000, 0x2000]);
        let sizes = [whole.len().next_multiple_of(4) as u32 - 4, 0x2000];
        let mut h = TestHost::new();
        let mut d = recording(&mut h, sizes);
        assert_eq!(encoded(&mut d, &mut h, 0, sizes), whole);
        acknowledge(&mut d, &mut h, 1 << 9);
        acknowledge(&mut d, &mut h, 1 << 12);
        assert_eq!(read(&mut d, &mut h, BASE + STREAM_OFFSET), 4);
        assert_ne!(
            read(&mut d, &mut h, BASE + STREAM_CONTROL) as u32 & CURRENT_WINDOW,
            0
        );
        d.state.released[1] = false;
        let error = d.start_encode(&mut h.cx()).unwrap_err();
        assert!(error.contains("not been released"), "{error}");
    }

    #[test]
    fn a_window_released_during_encode_stays_available_after_dma() {
        let mut h = TestHost::new();
        let mut d = recording(&mut h, [4, 0x2000]);
        h.ram_write(BUFFERS[0], &packed(0)).unwrap();
        write(&mut d, &mut h, BASE + COMMAND, 0x8000);
        assert_eq!(d.state.released, [false, true]);
        write(
            &mut d,
            &mut h,
            BASE + STREAM_CONTROL,
            STREAM_ENABLE | RELEASE[0],
        );
        let deadline = d.next_deadline(h.now).unwrap();
        advance_from_checkpoint(&mut d, &mut h, deadline);
        assert_eq!(d.state.released, [true, true]);
        acknowledge(&mut d, &mut h, 1 << 9);
        acknowledge(&mut d, &mut h, 1 << 12);
    }

    #[test]
    fn interrupted_or_refused_first_picture_cannot_become_a_reference() {
        let sizes = [4, 0x2000];
        let mut h = TestHost::new();
        let mut d = recording(&mut h, sizes);
        let mut fresh = recording(&mut h, sizes);
        let expected = encoded(&mut fresh, &mut h, 1, sizes);
        acknowledge(&mut fresh, &mut h, 1 << 9);
        acknowledge(&mut fresh, &mut h, 1 << 12);
        h.ram_write(BUFFERS[0], &packed(0)).unwrap();
        h.ram_write(WINDOWS[0], &[42; 4]).unwrap();
        write(&mut d, &mut h, BASE + STREAM[1].0, WINDOWS[0] as u32);
        assert!(d.start_encode(&mut h.cx()).unwrap_err().contains("overlap"));
        assert!(d.next_deadline(h.now).is_none());
        assert!(d.history.is_empty());
        write(&mut d, &mut h, BASE + STREAM[1].0, WINDOWS[1] as u32);
        write(&mut d, &mut h, BASE + COMMAND, 0x8000);
        write(&mut d, &mut h, BASE + HALT, HALT_REQUEST);
        advance(&mut d, &mut h, 1000);
        assert_eq!(&h.cx().ram_bytes(WINDOWS[0], 4).unwrap()[..], &[42; 4]);
        assert!(!line(&h));
        write(&mut d, &mut h, BASE + HALT, 0);
        assert_eq!(encoded(&mut d, &mut h, 1, sizes), expected);
    }

    #[test]
    fn a_checkpoint_needs_every_full_picture_of_the_current_group() {
        let mut h = TestHost::new();
        let sizes = [0x2000, 0x2000];
        let mut d = recording(&mut h, sizes);
        encoded(&mut d, &mut h, 0, sizes);
        let saved = d.checkpoint().unwrap();
        let mut state = d.snapshot();
        state.history_lengths.clear();
        let missing = Checkpoint::encode(d.name(), &state)
            .unwrap()
            .with_blobs(saved.blobs()[..3].to_vec());
        assert!(d.validate_checkpoint(&missing).is_err());
        let mut blobs = saved.blobs().to_vec();
        blobs[3] = Arc::from([1u8]);
        state.history_lengths.push(1);
        let short = Checkpoint::encode(d.name(), &state)
            .unwrap()
            .with_blobs(blobs);
        assert!(d.restore_checkpoint(&short).is_err());
        d.validate_checkpoint(&saved).unwrap();
    }

    #[test]
    fn the_higher_rate_setup_uses_the_long_idr_interval() {
        let mut h = TestHost::new();
        let mut d = recording(&mut h, [0x2000, 0x2000]);
        for (offset, word) in [(0xe10, 30), (0xe14, 60), (0xe20, 12417), (0xe34, 50)] {
            write(&mut d, &mut h, BASE + offset, word);
        }
        let unit = encoded(&mut d, &mut h, 0, [0x2000, 0x2000]);
        let config = d.state.session.config.unwrap();
        assert_eq!(config.bitrate, 99_336_000);
        assert_eq!(config.gop, 60);
        assert_eq!(config.frames_per_second, 60);
        assert_eq!(avc::parameter_sets(&unit).unwrap()[7], 50);
    }

    #[test]
    fn finishing_an_in_flight_picture_survives_a_checkpoint() {
        let mut h = TestHost::new();
        let mut d = recording(&mut h, [4, 0x2000]);
        h.ram_write(BUFFERS[0], &packed(0)).unwrap();
        write(&mut d, &mut h, BASE + COMMAND, 0x8000);
        write(&mut d, &mut h, BASE + COMMAND, 0x2000);
        let saved = d.checkpoint().unwrap();
        let mut restored = Codec::new(BASE, LINE, 64).unwrap();
        restored.restore_checkpoint(&saved).unwrap();
        let due = restored.next_deadline(h.now).unwrap();
        advance(&mut restored, &mut h, due - 1);
        assert!(!line(&h));
        advance(&mut restored, &mut h, due);
        assert_eq!(&h.cx().ram_bytes(WINDOWS[0], 4).unwrap()[..], &[0, 0, 0, 1]);
        acknowledge(&mut restored, &mut h, 1 << 9);
        assert!(line(&h));
        acknowledge(&mut restored, &mut h, 1 << 12);
        assert!(!line(&h));
        let finish = restored.next_deadline(h.now).unwrap();
        assert!(finish > due);
        advance(&mut restored, &mut h, finish);
        acknowledge(&mut restored, &mut h, 1 << 15);
        assert!(restored.next_deadline(h.now).is_none());
        assert!(restored.state.session.config.is_none());
        for command in [0x1000, 0x2000] {
            let mut cx = h.cx();
            restored.write(&mut cx, BASE + COMMAND, 4, command);
            assert!(
                cx.take_refusal()
                    .unwrap()
                    .contains("without an encode session")
            );
            restored
                .validate_checkpoint(&restored.checkpoint().unwrap())
                .unwrap();
        }
    }

    #[test]
    fn a_checkpoint_in_a_group_continues_with_the_same_bytes() {
        let sizes = [0x2000, 0x2000];
        let mut h = TestHost::new();
        let mut d = recording(&mut h, sizes);
        write(&mut d, &mut h, BASE + 0xe14, 30);
        for n in 0..2 {
            encoded(&mut d, &mut h, n, sizes);
            acknowledge(&mut d, &mut h, 1 << 12);
        }
        let saved = d.checkpoint().unwrap();
        let mut restored = Codec::new(BASE, LINE, 64).unwrap();
        restored.restore_checkpoint(&saved).unwrap();
        let expected = encoded(&mut d, &mut h, 2, sizes);
        acknowledge(&mut d, &mut h, 1 << 12);
        assert_eq!(encoded(&mut restored, &mut h, 2, sizes), expected);
    }
}
