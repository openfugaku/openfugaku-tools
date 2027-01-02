//! X-Processor Pro H.264 codec at 0xfffcc000: the block whose bitstream the
//! movie writer stores.
//!
//! The driver (X-H1 2.15 0x1796048..0x1799550) initializes the block with
//! +0xc00 bit 11, describes the sequence at +0xe00..+0xea0, gives two bitstream
//! banks at +0x490..+0x49c, and starts each picture with +0xc00 bit 15. The
//! picture at +0x400 is packed 4:2:2 (Y0 Y1 Cb Cr) with no gap between lines, as
//! the live-view output unit leaves it: during a recording the two blocks take
//! turns on three buffers. Width and height are multiples of 16; a 1080-line
//! picture is coded as 1088 lines. +0x404 and +0x408 swap two addresses from
//! picture to picture, the reconstructed and the reference picture; the host
//! encoder keeps its own, so nothing is written there.
//!
//! Notices are bits 8..15 of four words: +0xc24 enables them, +0xc28 reads the
//! enabled ones, +0xc2c reads all of them and +0xc30 clears them. The interrupt
//! handler at 0x179607c serves bit 9 (a bank is full), bit 12 (the picture is
//! encoded) and bit 15 (the sequence is finished); it reads the picture's size
//! in bits from +0xd88/+0xd8c and the write position from +0x4ac, and checks
//! that +0xc20 bits 2..3 name the encoder.
//!
//! The bitstream is Annex B. The parser at 0x1796380 accepts NAL types 1, 5, 7
//! and 8 only and spins on any other; the first picture carries SPS and PPS.
//!
//! +0x4a4 bits 2 and 3 return a bank to the encoder, bit 4 enables the output
//! and bit 5 reads the bank being written.
//!
//! The host encoder is a constrained-baseline one, so the parameter sets name
//! that profile and not the programmed one. It holds reference pictures that
//! cannot be saved: a checkpoint is refused while a sequence is open. Decoding
//! (+0xc00 bit 14) is refused.

use fujimod_emulator_devices::checkpoint::Checkpoint;
use fujimod_emulator_devices::{Cx, Device};
use fujimod_emulator_image_codecs::h264::{self, Direct, DirectConfig};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Register window size in bytes.
pub const WINDOW: u64 = 0x1000;
const PICTURE: u64 = 0x400;
const BANKS: [(u64, u64); 2] = [(0x490, 0x494), (0x498, 0x49c)];
/// Every picture starts at a multiple of this many bytes. The movie writer copies
/// a picture that wraps around its bank memory in two pieces, and the DMA setup
/// (X-H1 2.15 0xc8390c) refuses a second piece that is not aligned to 8; the
/// writer then retries without end. 8 is the least the firmware accepts.
const ALIGNMENT: usize = 8;
const BANK_CONTROL: u64 = 0x4a4;
const CURSOR: u64 = 0x4ac;
const PAUSE: u64 = 0x4fc;
const PAUSE_REQUEST: u32 = 1 << 12;
const PAUSE_ANSWER: u32 = 1 << 15;
const RATE: [u64; 2] = [0xa80, 0xa84];
const COMMAND: u64 = 0xc00;
const COMMAND_LOAD: u32 = 1 << 10;
const COMMAND_INIT: u32 = 1 << 11;
const COMMAND_FINISH: u32 = 1 << 13;
const COMMAND_ENCODE: u32 = 1 << 15;
const MODE: u64 = 0xc20;
const MODE_ENCODE: u32 = 1 << 2;
const ENABLE: u64 = 0xc24;
const STATUS: u64 = 0xc28;
const RAW: u64 = 0xc2c;
const CLEAR: u64 = 0xc30;
const NOTICES: u32 = 0xff00;
const BANK_FULL: u32 = 1 << 9;
const ENCODED: u32 = 1 << 12;
const FINISHED: u32 = 1 << 15;
const BITS: [u64; 2] = [0xd88, 0xd8c];
const WIDTH: u64 = 0xe00;
const HEIGHT: u64 = 0xe04;
const FRAME_RATE: u64 = 0xe0c;
const GOP: u64 = 0xe10;
const LEVEL: u64 = 0xe34;
/// Words of the sequence description that select a form of input or coding
/// this model does not implement, with the only value it accepts.
const FIXED: [(u64, u32); 5] = [
    (0xe18, 0),
    (0xe1c, 0),
    (0xe3c, 0),
    (0xe40, 0),
    (0xe48, 0x400),
];
/// Picture cropping: +0xe38 bit 15 enables it and +0xe44 is the bottom offset
/// in units of two lines. X-H1 2.15 crops the 1088 coded lines of Full HD to
/// 1080 and leaves both words 0 for 3840 x 2160, whose height is a multiple
/// of 16.
const CROP: [u64; 2] = [0xe38, 0xe44];
/// Time for a command that moves no picture, in device ticks.
const COMMAND_TICKS: u64 = 2;
const MAX_PARAMETERS: usize = 96;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Work {
    deadline: u64,
    writes: Vec<(u64, Vec<u8>)>,
    cursor: u32,
    bank: u32,
    bits: u32,
    notices: u32,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    words: BTreeMap<u64, u32>,
    available: [bool; 2],
    work: Option<Work>,
    finish: bool,
    irq_level: bool,
    parameters: Vec<u8>,
    frames: u64,
    output_bytes: u64,
}
pub struct Avc {
    base: u64,
    irq: u32,
    ticks: u64,
    state: State,
    codec: Option<Direct>,
}
impl Avc {
    pub fn new(base: u64, irq: u32, ticks: u64) -> Result<Self, String> {
        if base & 0xfff != 0 || !(32..512).contains(&irq) || ticks == 0 {
            return Err("Invalid X-Processor Pro H.264 codec".into());
        }
        Ok(Self {
            base,
            irq,
            ticks,
            state: State::default(),
            codec: None,
        })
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
    fn valid(offset: u64) -> bool {
        offset & 3 == 0
            && matches!(offset,
                0x400..=0x408 | 0x490..=0x4a4 | 0x4ac..=0x4b8 | 0x4c4 | 0x4c8 | 0x4fc
                | 0xa40..=0xa8c | 0xb00..=0xb08 | 0xb6c | 0xb74..=0xb90 | 0xbd0..=0xbe0
                | 0xc00 | 0xc20..=0xc30 | 0xc40..=0xca8 | 0xcbc | 0xcc4 | 0xd00..=0xd7c
                | 0xd88 | 0xd8c | 0xdc8..=0xde8 | 0xe00..=0xf1c | 0xfc0)
    }
    fn end_sequence(&mut self) {
        self.codec = None;
        self.state.parameters.clear();
    }
    fn configuration(&self) -> Result<DirectConfig, String> {
        for (offset, value) in FIXED {
            if self.word(offset) != value {
                return Err(format!(
                    "H.264 unsupported sequence word {offset:#x}={:#x}",
                    self.word(offset)
                ));
            }
        }
        let (width, height) = (self.word(WIDTH), self.word(HEIGHT));
        if width & !0x1ff0 != 0 || height & !0x1ff0 != 0 {
            return Err(format!("H.264 unsupported picture {width:#x}x{height:#x}"));
        }
        let crop = CROP.map(|offset| self.word(offset));
        if crop != (if height == 1088 { [0x8000, 4] } else { [0, 0] }) {
            return Err(format!(
                "H.264 unsupported cropping {:#x} {:#x} of {height} lines",
                crop[0], crop[1]
            ));
        }
        // The driver's rate table is in units of 1024 bits per second.
        let bitrate = ((self.word(RATE[1]) & 0xf) << 16 | self.word(RATE[0]) & 0xffff)
            .checked_mul(1024)
            .ok_or("H.264 bit rate overflow")?;
        Ok(DirectConfig {
            width: width as usize,
            height: height as usize,
            // 23, 29 and 59 stand for 24, 30 and 60 over 1.001.
            frames_per_second: match self.word(FRAME_RATE) {
                rate @ (23 | 29 | 59) => rate + 1,
                rate => rate,
            },
            bitrate,
            gop: self.word(GOP),
            level_idc: u8::try_from(self.word(LEVEL)).map_err(|_| "H.264 level range")?,
        })
    }
    fn encode(&mut self, cx: &Cx<'_>) -> Result<(), String> {
        if self.word(BANK_CONTROL) & 0x10 == 0 {
            return Err("H.264 bitstream output is disabled".into());
        }
        let config = self.configuration()?;
        if self.codec.as_ref().is_some_and(|c| c.config() != config) {
            return Err("H.264 sequence changed without initialization".into());
        }
        let packed = cx.ram_bytes(
            u64::from(self.word(PICTURE)),
            config.width * config.height * 2,
        )?;
        let planar = h264::planar_420(config.width, config.height, &packed)?;
        if self.codec.is_none() {
            self.codec = Some(Direct::new(config)?);
        }
        let coded = self.codec.as_mut().unwrap().encode_i420(&planar)?;
        let (mut payload, parameters) = h264::transport_frame(&coded, &self.state.parameters)?;
        if parameters.len() > MAX_PARAMETERS {
            return Err("H.264 parameter sets are too long".into());
        }
        let bits = u32::try_from(payload.len() * 8).map_err(|_| "H.264 picture size overflow")?;
        payload.resize(payload.len().next_multiple_of(ALIGNMENT), 0);
        let mut bank = (self.word(BANK_CONTROL) >> 5 & 1) as usize;
        let mut cursor = u64::from(self.word(CURSOR));
        let mut available = self.state.available;
        let mut writes = Vec::new();
        let mut notices = ENCODED;
        let mut rest = payload.as_slice();
        while !rest.is_empty() {
            let (base, size) = BANKS[bank];
            let size = u64::from(self.word(size));
            if cursor >= size || size % ALIGNMENT as u64 != 0 {
                return Err("H.264 write position is outside its bank".into());
            }
            if !available[bank] {
                return Err("H.264 bitstream bank has not been returned".into());
            }
            let n = rest.len().min((size - cursor) as usize);
            let address = u64::from(self.word(base)) + cursor;
            // Refuse an unmapped destination before accepting the work.
            cx.ram_bytes(address, n)?;
            writes.push((address, rest[..n].to_vec()));
            rest = &rest[n..];
            cursor += n as u64;
            if cursor == size {
                available[bank] = false;
                bank ^= 1;
                cursor = 0;
                notices |= BANK_FULL;
            }
        }
        self.state.work = Some(Work {
            deadline: cx
                .now()
                .checked_add(self.ticks)
                .ok_or("H.264 deadline overflow")?,
            writes,
            cursor: cursor as u32,
            bank: bank as u32,
            bits,
            notices,
        });
        self.state.available = available;
        self.state.parameters = parameters;
        Ok(())
    }
    fn finish(&mut self, now: u64) -> Result<(), String> {
        self.state.work = Some(Work {
            deadline: now
                .checked_add(COMMAND_TICKS)
                .ok_or("H.264 deadline overflow")?,
            writes: Vec::new(),
            cursor: self.word(CURSOR),
            bank: self.word(BANK_CONTROL) >> 5 & 1,
            bits: 0,
            notices: FINISHED,
        });
        Ok(())
    }
    fn command(&mut self, cx: &Cx<'_>, value: u32) -> Result<(), String> {
        match value {
            0 | COMMAND_LOAD => Ok(()),
            COMMAND_INIT => {
                self.end_sequence();
                self.state.work = None;
                self.state.finish = false;
                self.state.available = [false; 2];
                for offset in [CURSOR, RAW, PAUSE, BITS[0], BITS[1]] {
                    self.set(offset, 0);
                }
                self.set(BANK_CONTROL, self.word(BANK_CONTROL) & !0x20);
                self.set(MODE, MODE_ENCODE);
                Ok(())
            }
            COMMAND_ENCODE if self.state.work.is_some() => {
                Err("H.264 picture started while busy".into())
            }
            COMMAND_ENCODE => self.encode(cx),
            COMMAND_FINISH if self.state.work.is_some() => {
                self.state.finish = true;
                Ok(())
            }
            COMMAND_FINISH => self.finish(cx.now()),
            _ => Err(format!("H.264 unsupported command {value:#x}")),
        }
    }
    fn publish(&mut self, cx: &mut Cx<'_>) {
        let high = self.word(RAW) & self.word(ENABLE) != 0;
        if high != self.state.irq_level {
            self.state.irq_level = high;
            cx.set_irq(self.irq, high);
        }
    }
    fn decoded(&self, saved: &Checkpoint) -> Result<State, String> {
        let state: State = saved.decode(self.name())?;
        if !saved.blobs().is_empty()
            || !state.parameters.is_empty()
            || state
                .words
                .iter()
                .any(|(&offset, &value)| offset >= WINDOW || !Self::valid(offset) || value == 0)
            || state.work.as_ref().is_some_and(|work| {
                !work.writes.is_empty() || work.bank > 1 || work.notices & !NOTICES != 0
            })
        {
            return Err("H.264 checkpoint differs".into());
        }
        Ok(state)
    }
}
impl Device for Avc {
    fn name(&self) -> &'static str {
        "xpp-avc-codec"
    }
    fn read(&mut self, cx: &mut Cx<'_>, address: u64, size: u8) -> u64 {
        let offset = address.wrapping_sub(self.base);
        if size != 4 || offset >= WINDOW || !Self::valid(offset) {
            cx.unmodeled();
            return 0;
        }
        u64::from(match offset {
            STATUS => self.word(RAW) & self.word(ENABLE),
            _ => self.word(offset),
        })
    }
    fn write(&mut self, cx: &mut Cx<'_>, address: u64, size: u8, value: u64) {
        let offset = address.wrapping_sub(self.base);
        let Ok(value) = u32::try_from(value) else {
            return cx.unmodeled();
        };
        if size != 4 || offset >= WINDOW || !Self::valid(offset) {
            return cx.unmodeled();
        }
        match offset {
            COMMAND => {
                if let Err(error) = self.command(cx, value) {
                    return cx.fail(error);
                }
                self.publish(cx);
            }
            ENABLE => {
                self.set(ENABLE, value & NOTICES);
                self.publish(cx);
            }
            CLEAR => {
                self.set(RAW, self.word(RAW) & !value);
                self.publish(cx);
            }
            MODE | STATUS | RAW => cx.unsupported("H.264 status word is read-only"),
            BANK_CONTROL => {
                if value & !0x3f != 0 {
                    return cx.fail("H.264 unsupported bank control bits");
                }
                // A set bit returns that bank; a clear one does not take it back.
                for (index, available) in self.state.available.iter_mut().enumerate() {
                    *available |= value & (4 << index) != 0;
                }
                self.set(offset, value & !0x20 | self.word(offset) & 0x20);
            }
            PAUSE => {
                // The driver stops a sequence by asking for a pause, waiting for
                // the answer and initializing the block.
                let answer = if value & PAUSE_REQUEST != 0 {
                    self.state.work = None;
                    PAUSE_ANSWER
                } else {
                    0
                };
                self.set(offset, value & !PAUSE_ANSWER | answer);
            }
            _ => self.set(offset, value),
        }
    }
    fn advance(&mut self, cx: &mut Cx<'_>) {
        if !self
            .state
            .work
            .as_ref()
            .is_some_and(|w| cx.now() >= w.deadline)
        {
            return;
        }
        let work = self.state.work.take().unwrap();
        for (address, bytes) in &work.writes {
            if let Err(error) = cx.ram_write(*address, bytes) {
                return cx.fail(error);
            }
        }
        if work.notices & ENCODED != 0 {
            self.state.frames += 1;
            self.state.output_bytes += u64::from(work.bits / 8);
            self.set(BITS[0], work.bits & 0xffff);
            self.set(BITS[1], work.bits >> 16);
            self.set(CURSOR, work.cursor);
            self.set(
                BANK_CONTROL,
                self.word(BANK_CONTROL) & !0x20 | work.bank << 5,
            );
        }
        if work.notices & FINISHED != 0 {
            self.end_sequence();
        }
        self.set(RAW, self.word(RAW) | work.notices);
        self.publish(cx);
        if std::mem::take(&mut self.state.finish)
            && let Err(error) = self.finish(cx.now())
        {
            cx.fail(error);
        }
    }
    fn next_deadline(&self, _now: u64) -> Option<u64> {
        self.state.work.as_ref().map(|w| w.deadline)
    }
    fn save(&self) -> Value {
        json!({
            "frames": self.state.frames,
            "output_bytes": self.state.output_bytes,
            "sequence_open": self.codec.is_some(),
            "busy": self.state.work.is_some(),
            "registers": self.state.words.iter()
                .map(|(offset, value)| (format!("{offset:#05x}"), json!(value)))
                .collect::<serde_json::Map<_, _>>(),
        })
    }
    fn checkpoint(&self) -> Result<Checkpoint, String> {
        if self.codec.is_some() {
            return Err("An open H.264 sequence cannot be saved; stop the recording first".into());
        }
        Checkpoint::encode(self.name(), &self.state)
    }
    fn validate_checkpoint(&self, saved: &Checkpoint) -> Result<(), String> {
        self.decoded(saved).map(|_| ())
    }
    fn restore_checkpoint(&mut self, saved: &Checkpoint) -> Result<(), String> {
        self.state = self.decoded(saved)?;
        self.codec = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fujimod_emulator_devices::Host;
    use fujimod_emulator_devices::test_host::{TestHost, advance, read, write};

    const BASE: u64 = 0xfffc_c000;
    const LINE: u32 = 137;

    /// An open sequence of 32x16 pictures: a dark left half and a bright right
    /// half, with one chroma color.
    fn configured(h: &mut TestHost, bank: u32) -> Avc {
        let mut d = Avc::new(BASE, LINE, 10).unwrap();
        let packed: Vec<u8> = (0..16 * 16)
            .flat_map(|i| {
                let y = if i % 16 < 8 { 40 } else { 200 };
                [y, y, 96, 160]
            })
            .collect();
        h.ram_write(0x1000, &packed).unwrap();
        for (offset, value) in [
            (COMMAND, COMMAND_INIT),
            (COMMAND, COMMAND_LOAD),
            (WIDTH, 32),
            (HEIGHT, 16),
            (FRAME_RATE, 59),
            (GOP, 30),
            (LEVEL, 42),
            (0xe48, 0x400),
            (RATE[0], 0x8400),
            (RATE[1], 1),
            (BANKS[0].0, 0x4000),
            (BANKS[0].1, bank),
            (BANKS[1].0, 0x8000),
            (BANKS[1].1, bank),
            (BANK_CONTROL, 0x1e),
            (ENABLE, 0xd600),
            (PICTURE, 0x1000),
        ] {
            write(&mut d, h, BASE + offset, value);
        }
        d
    }

    #[test]
    fn a_sequence_writes_parameter_sets_then_pictures_into_the_first_bank() {
        let mut h = TestHost::new();
        let mut d = configured(&mut h, 0x1000);
        write(&mut d, &mut h, BASE + COMMAND, COMMAND_ENCODE);
        assert_eq!(read(&mut d, &mut h, BASE + STATUS), 0);
        advance(&mut d, &mut h, 10);
        assert_eq!(read(&mut d, &mut h, BASE + STATUS), u64::from(ENCODED));
        assert!(d.state.irq_level);
        assert_eq!(read(&mut d, &mut h, BASE + MODE) >> 2 & 3, 1);
        let bits = read(&mut d, &mut h, BASE + BITS[0]) as usize;
        let cursor = read(&mut d, &mut h, BASE + CURSOR) as usize;
        assert_eq!(cursor, (bits / 8).next_multiple_of(ALIGNMENT));
        let first = h.ram[0x4000..0x4000 + bits / 8].to_vec();
        let kinds = |stream: &[u8]| {
            stream
                .windows(5)
                .filter(|w| w[..4] == [0, 0, 0, 1])
                .map(|w| w[4] & 31)
                .collect::<Vec<_>>()
        };
        assert_eq!(kinds(&first), [7, 8, 5]);
        let mut decoder = h264::decode::Decoder::new(&[]).unwrap();
        let picture = decoder.decode(&first).unwrap();
        assert_eq!((picture.sequence.width, picture.sequence.height), (32, 16));

        write(&mut d, &mut h, BASE + CLEAR, ENCODED);
        assert_eq!(read(&mut d, &mut h, BASE + RAW), 0);
        assert!(!d.state.irq_level);
        write(&mut d, &mut h, BASE + COMMAND, COMMAND_ENCODE);
        advance(&mut d, &mut h, 20);
        let bits = read(&mut d, &mut h, BASE + BITS[0]) as usize;
        assert_eq!(kinds(&h.ram[0x4000 + cursor..][..bits / 8]), [1]);
    }

    #[test]
    fn every_picture_starts_where_the_writer_can_split_it() {
        let mut h = TestHost::new();
        let mut d = configured(&mut h, 0x1000);
        let mut lengths = Vec::new();
        for picture in 0..16_u64 {
            // New content each time, so that the coded lengths differ.
            for (i, byte) in h.ram[0x1000..0x1400].iter_mut().enumerate() {
                *byte = ((i as u64 * (picture * 37 + 11)) >> 3) as u8;
            }
            write(&mut d, &mut h, BASE + COMMAND, COMMAND_ENCODE);
            advance(&mut d, &mut h, (picture + 1) * 10);
            lengths.push(read(&mut d, &mut h, BASE + BITS[0]) / 8);
            assert_eq!(read(&mut d, &mut h, BASE + CURSOR) % 8, 0);
            write(&mut d, &mut h, BASE + CLEAR, ENCODED | BANK_FULL);
            write(&mut d, &mut h, BASE + BANK_CONTROL, 0x1e);
        }
        assert!(
            lengths.iter().any(|n| (1..=4).contains(&(n % 8))),
            "{lengths:?}"
        );
    }

    #[test]
    fn a_full_bank_continues_in_the_other_and_waits_for_its_return() {
        let mut h = TestHost::new();
        let mut d = configured(&mut h, 0x20);
        write(&mut d, &mut h, BASE + COMMAND, COMMAND_ENCODE);
        advance(&mut d, &mut h, 10);
        assert_eq!(
            read(&mut d, &mut h, BASE + RAW),
            u64::from(ENCODED | BANK_FULL)
        );
        assert_eq!(read(&mut d, &mut h, BASE + BANK_CONTROL) & 0x20, 0x20);
        assert!(!d.state.available[0] && d.state.available[1]);
        write(&mut d, &mut h, BASE + BANK_CONTROL, 0x14);
        assert!(d.state.available[0]);
        assert_eq!(read(&mut d, &mut h, BASE + BANK_CONTROL) & 0x20, 0x20);
    }

    #[test]
    fn finishing_closes_the_sequence_and_allows_a_checkpoint() {
        let mut h = TestHost::new();
        let mut d = configured(&mut h, 0x1000);
        write(&mut d, &mut h, BASE + COMMAND, COMMAND_ENCODE);
        assert!(d.checkpoint().is_err());
        // A finish asked for while a picture is encoded follows that picture.
        write(&mut d, &mut h, BASE + COMMAND, COMMAND_FINISH);
        advance(&mut d, &mut h, 10);
        assert_eq!(read(&mut d, &mut h, BASE + RAW), u64::from(ENCODED));
        advance(&mut d, &mut h, 12);
        assert_eq!(
            read(&mut d, &mut h, BASE + RAW),
            u64::from(ENCODED | FINISHED)
        );
        let saved = d.checkpoint().unwrap();
        d.restore_checkpoint(&saved).unwrap();
        assert_eq!(d.save()["frames"], 1);
    }

    #[test]
    fn a_pause_request_is_answered_and_drops_the_picture() {
        let mut h = TestHost::new();
        let mut d = configured(&mut h, 0x1000);
        write(&mut d, &mut h, BASE + COMMAND, COMMAND_ENCODE);
        write(&mut d, &mut h, BASE + PAUSE, PAUSE_REQUEST);
        assert_ne!(
            read(&mut d, &mut h, BASE + PAUSE) & u64::from(PAUSE_ANSWER),
            0
        );
        assert_eq!(d.next_deadline(0), None);
    }

    #[test]
    fn decoding_and_other_input_forms_are_refused() {
        for (offset, value) in [
            (COMMAND, 1_u64 << 14),
            (0xe18, 1),
            (HEIGHT, 0x2010),
            // Full HD without its crop, and a crop of any other height.
            (HEIGHT, 1088),
            (CROP[0], 0x8000),
        ] {
            let mut h = TestHost::new();
            let mut d = configured(&mut h, 0x1000);
            let mut cx = h.cx();
            d.write(&mut cx, BASE + offset, 4, value);
            if offset != COMMAND {
                d.write(&mut cx, BASE + COMMAND, 4, u64::from(COMMAND_ENCODE));
            }
            assert!(cx.refusal().is_some(), "{offset:#x}");
        }
    }
}
