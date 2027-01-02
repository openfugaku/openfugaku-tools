//! JPEG encoder and decoder register blocks of the Fujifilm X-Processor Pro
//! and X-Processor 4 (one register layout, see each body's catalog entry).
//!
//! Encoder. The firmware writes the quantization tables word by word to
//! +0x8c (32 words: luma then chroma, big-endian bytes in zigzag order), the
//! restart interval in MCUs to +0x80, height << 16 | width to +0x44, the
//! packed 4:2:2 source (Y0 Y1 Cb Cr) to +0x100, its line pitch in pixels to
//! +0x130 (a multiple of 8) and the window origin y << 16 | x to +0x12c (x a
//! multiple of 8; a run reads height lines of width pixels from there), the
//! destination to +0x10c and its size limit to +0x110, and starts a run with
//! bit 0 of +0x00 (bit 8 resets; both read clear). +0x24 bit 16 reads set
//! (ready); a finished run sets bit 4, which writing 1 clears, and the level
//! interrupt is high while it is set and not masked. The stream size is read
//! at +0x94. The stream is SOI, DHT, DQT, DRI, SOF0 (4:2:2), SOS, scan and
//! EOI; its SOF dimensions are the +0x44 size. A run whose stream is longer
//! than the limit completes, writes only the limit's bytes and reports the
//! full stream length (a declared approximation: what the hardware writes
//! beyond the limit is not observed).
//!
//! Two register contracts select how the other words behave:
//! [`Registers::LastWrite`] lets every word of the window read back its last
//! write and takes the last 32 table words written before a start (the
//! X-Processor Pro contract); [`Registers::Declared`] accepts only the
//! declared words and bits, loads the tables only while a gate bit is set,
//! masks the interrupt by a declared word and refuses everything else.
//! [`Registers::Wide`] is the X-Processor 5 block (X-T5 4.31 driver
//! 0x2c428b8..0x2c42eac): the same words and sequences as the X-Processor 4
//! driver, with bits 34..32 of the source and destination in +0x140 and
//! +0x14c, bit 32 of the stream size in +0x98 and the interrupt mask in
//! +0x28. Its words read back their last write. It is a bring-up contract:
//! a run always completes with a decodable stream. A size that is not a
//! multiple of 16x8 is padded by edge replication, a source format (+0x40)
//! other than the driver's 1 encodes a flat grey picture, and a run without
//! loaded tables uses flat ones; none of those cases is observed on a camera.
//!
//! Host scene (functional shortcut). An encoder built with
//! [`Encoder::with_scene`] asks its [`SceneSource`] for a packed 4:2:2 picture
//! of the programmed size at each packed 4:2:2 run. When the source returns
//! one, the run writes it into the programmed source window (address, origin,
//! pitch) and encodes it, instead of whatever the firmware's develop chain
//! left there. This bypasses the sensor readout and the develop blocks, which
//! are not modeled; it only puts a host-chosen picture at the right geometry
//! into every encode (main image, thumbnails, ResizeComp). The source is a
//! host input outside the device state and the run definition.
//!
//! Decoder (X-Processor Pro contract). Initialization writes 1 to +0x118 and
//! waits for status bit 16; status +0x04 is write-1-to-clear. A run reads the
//! stream at +0x10c (size +0x110) and writes packed 4:2:2 (Y0 Y1 Cb Cr, lines
//! padded to 16 pixels) to +0x100 (limit +0x104), scaled by
//! 1 / 2^(+0xa0 bits 1..0); with +0x120 bit 0 it first crops to x +0x124 and
//! y +0x128 (start | end << 16, inclusive). A finished run sets status bit 4
//! and the end of the output at +0x108; a failed one sets bit 17. The level
//! interrupt is high while either is set. The stream refill on status bit 24
//! (+0x118 = 4) is not modeled and fails. 4:2:2 output for a 4:2:0 stream is
//! not checked against a camera. [`Decoder::wide`] is the X-Processor 5
//! decoder: the same words with high address words, an interrupt mask and
//! the output pitch its driver's callers assume (see there).
use fujimod_emulator_devices::checkpoint::Checkpoint;
use fujimod_emulator_devices::{Cx, Device};
use fujimod_emulator_image_codecs::jpeg::{Codec, decode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Register window size in bytes.
pub const WINDOW: u64 = 0x1000;
pub const CONTROL: u64 = 0x00;
pub const START: u32 = 1;
pub const RESET: u32 = 1 << 8;
pub const STATUS: u64 = 0x24;
pub const READY: u32 = 1 << 16;
pub const DONE: u32 = 1 << 4;
pub const SIZE: u64 = 0x44;
pub const RESTART: u64 = 0x80;
pub const TABLES: u64 = 0x8c;
pub const STREAM: u64 = 0x94;
pub const WINDOW_ORIGIN: u64 = 0x12c;
pub const PITCH: u64 = 0x130;
pub const SOURCE: u64 = 0x100;
pub const DESTINATION: u64 = 0x10c;
pub const LIMIT: u64 = 0x110;
pub const INTERRUPT_MASK: u64 = 0x28;
pub const FORMAT: u64 = 0x40;
/// The +0x40 value both the X-T3 and X-T5 drivers program: packed 4:2:2.
pub const PACKED_422: u32 = 1;
pub const STREAM_HIGH: u64 = 0x98;
pub const SOURCE_HIGH: u64 = 0x140;
pub const DESTINATION_HIGH: u64 = 0x14c;
const TABLE_WORDS: usize = 32;
/// Offset of the SOF0 marker in a stream: SOI, DHT (420), DQT (134), DRI (6).
const SOF: usize = 2 + 420 + 134 + 6;
const NOTED_FORMAT: u8 = 1;
const NOTED_TABLES: u8 = 2;
const NOTED_SCENE_WRITE: u8 = 4;

/// A host picture for a run of `width` x `height`: packed 4:2:2 lines of
/// `width * 2` bytes, or `None` to encode the source buffer as programmed.
pub type SceneSource = fn(cx: &Cx<'_>, width: usize, height: usize) -> Option<Vec<u8>>;
const MAX_STREAM: usize = 128 * 1024 * 1024;

/// How the encoder treats words other than its run registers.
pub enum Registers {
    /// Every word of the window reads back its last write; a start takes
    /// the last 32 table words written.
    LastWrite,
    /// Only the declared words and bits; everything else refuses.
    Declared(Contract),
    /// Last-write words with the X-Processor 5 high address words and
    /// interrupt mask; runs tolerate sizes, formats and missing tables the
    /// packed 4:2:2 kernel does not take.
    Wide,
}

/// The words a processor's driver uses.
pub struct Contract {
    /// Words the driver writes and the bits it may set in each. Writing
    /// the status word clears the written bits.
    pub writable: Vec<(u64, u32)>,
    /// Words the driver reads.
    pub readable: Vec<u64>,
    /// Word and bit that open table loading: table words are accepted only
    /// while the bit is set, and clearing it latches exactly 32 of them.
    pub table_gate: (u64, u32),
    /// Word whose [`DONE`] bit masks the completion interrupt.
    pub interrupt_mask: u64,
    /// External source high-address word (`PA[33:32]`, bits 1..0).
    pub source_high: Option<u64>,
    /// External destination high-address word (`PA[33:32]`, bits 1..0).
    pub destination_high: Option<u64>,
}

impl Contract {
    /// The internal state offset and external MMIO address of each high word.
    fn external_high_words(&self) -> impl Iterator<Item = (u64, u64)> {
        [
            (SOURCE_HIGH, self.source_high),
            (DESTINATION_HIGH, self.destination_high),
        ]
        .into_iter()
        .filter_map(|(offset, address)| address.map(|address| (offset, address)))
    }

    fn check(&self, base: u64) -> Result<(), String> {
        let offsets: Vec<u64> = self.writable.iter().map(|&(o, _)| o).collect();
        let mut sorted = offsets.clone();
        sorted.sort_unstable();
        sorted.dedup();
        let mask = |offset| {
            self.writable
                .iter()
                .find(|&&(o, _)| o == offset)
                .map(|&(_, m)| m)
        };
        let valid = sorted.len() == offsets.len()
            && offsets
                .iter()
                .chain(&self.readable)
                .all(|o| o & 3 == 0 && *o < WINDOW)
            && [CONTROL, STATUS, SIZE, TABLES, SOURCE, DESTINATION]
                .iter()
                .all(|o| offsets.contains(o))
            && mask(self.table_gate.0).is_some_and(|m| m & self.table_gate.1 != 0)
            && self.table_gate.1.count_ones() == 1
            && mask(self.interrupt_mask).is_some_and(|m| m & DONE != 0)
            && (self.source_high.is_none() || self.source_high != self.destination_high)
            && self.external_high_words().all(|(offset, a)| {
                a & 3 == 0
                    && a <= u64::from(u32::MAX) - 3
                    && !(base..base + WINDOW).contains(&a)
                    && !offsets.contains(&offset)
                    && !self.readable.contains(&offset)
            });
        if valid {
            Ok(())
        } else {
            Err("Invalid JPEG encoder register contract".into())
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    words: BTreeMap<u64, u32>,
    fifo: Vec<u32>,
    tables: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    due: Option<u64>,
    status: u32,
    stream: u32,
    runs: u64,
}
pub struct Encoder {
    name: &'static str,
    base: u64,
    irq: u32,
    ticks: u64,
    registers: Registers,
    /// Host picture source; not part of the device state.
    scene: Option<SceneSource>,
    /// Diagnostics already logged; not part of the device state.
    noted: u8,
    state: State,
}
impl Encoder {
    pub fn new(
        name: &'static str,
        base: u64,
        irq: u32,
        ticks: u64,
        registers: Registers,
    ) -> Result<Self, String> {
        if base & 0xfff != 0 || !(32..512).contains(&irq) || ticks == 0 {
            return Err("Invalid JPEG encoder".into());
        }
        if let Registers::Declared(contract) = &registers {
            contract.check(base)?;
        }
        Ok(Self {
            name,
            base,
            irq,
            ticks,
            registers,
            scene: None,
            noted: 0,
            state: State::default(),
        })
    }
    /// Encodes the picture `scene` gives for each packed 4:2:2 run in place
    /// of the source buffer (see the module notes).
    pub fn with_scene(mut self, scene: SceneSource) -> Self {
        self.scene = Some(scene);
        self
    }
    /// The run's source: the host scene, written into the source window, or
    /// the window as the firmware left it.
    fn scene_or_source(
        &mut self,
        cx: &mut Cx<'_>,
        width: usize,
        height: usize,
    ) -> Result<Vec<u8>, String> {
        let Some(scene) = self
            .scene
            .and_then(|scene| scene(cx, width, height))
            .filter(|scene| scene.len() == width * height * 2)
        else {
            return self.source(cx, width, height);
        };
        let origin = self.word(WINDOW_ORIGIN);
        let (x, y) = ((origin & 0xffff) as usize, (origin >> 16) as usize);
        let pitch = match (self.word(PITCH) & 0xffff) as usize {
            0 => width,
            n => n.max(x + width),
        };
        let base = self.address(SOURCE, SOURCE_HIGH);
        cx.log(&format!(
            "{}: host scene {width}x{height} into source {base:#x} pitch {pitch} at ({x}, {y})",
            self.name
        ));
        let written = scene
            .chunks_exact(width * 2)
            .enumerate()
            .try_for_each(|(line, row)| {
                cx.ram_write(base + (((y + line) * pitch + x) * 2) as u64, row)
            });
        if let Err(error) = written {
            let name = self.name;
            self.note(
                cx,
                NOTED_SCENE_WRITE,
                &format!("{name}: host scene not written to the source buffer ({error}); encoding it anyway"),
            );
        }
        Ok(scene)
    }
    /// The physical windows the encoder owns.
    pub fn windows(&self) -> Vec<(u64, u64)> {
        let mut windows = vec![(self.base, self.base + WINDOW)];
        if let Some(contract) = self.contract() {
            windows.extend(contract.external_high_words().map(|(_, a)| (a, a + 4)));
        }
        windows
    }
    fn word(&self, offset: u64) -> u32 {
        self.state.words.get(&offset).copied().unwrap_or(0)
    }
    fn store_word(&mut self, offset: u64, value: u32) {
        if value == 0 {
            self.state.words.remove(&offset);
        } else {
            self.state.words.insert(offset, value);
        }
    }
    fn contract(&self) -> Option<&Contract> {
        match &self.registers {
            Registers::LastWrite | Registers::Wide => None,
            Registers::Declared(contract) => Some(contract),
        }
    }
    fn external_high_offset(&self, address: u64) -> Option<u64> {
        self.contract()?
            .external_high_words()
            .find_map(|(offset, a)| (a == address).then_some(offset))
    }
    fn wide(&self) -> bool {
        matches!(self.registers, Registers::Wide)
    }
    /// The word whose [`DONE`] bit masks the completion interrupt.
    fn mask_word(&self) -> Option<u64> {
        match &self.registers {
            Registers::LastWrite => None,
            Registers::Declared(contract) => Some(contract.interrupt_mask),
            Registers::Wide => Some(INTERRUPT_MASK),
        }
    }
    fn interrupt(&self) -> bool {
        self.state.status & DONE != 0 && self.mask_word().is_none_or(|o| self.word(o) & DONE == 0)
    }
    /// A buffer address: the low word with the wide (bits 34..32) or declared
    /// external (bits 33..32) high word, if wired.
    fn address(&self, low: u64, high: u64) -> u64 {
        let mask = if self.wide() {
            7
        } else if self
            .contract()
            .is_some_and(|c| c.external_high_words().any(|(offset, _)| offset == high))
        {
            3
        } else {
            0
        };
        u64::from(self.word(high) & mask) << 32 | u64::from(self.word(low))
    }
    fn note(&mut self, cx: &mut Cx<'_>, bit: u8, line: &str) {
        if self.noted & bit == 0 {
            self.noted |= bit;
            cx.log(line);
        }
    }
    /// The wide contract's source: the window padded to a multiple of 16x8
    /// by repeating its last pixel pair and line, or flat grey when the
    /// format is not packed 4:2:2. Returns the padded width and height.
    fn padded_source(
        &mut self,
        cx: &mut Cx<'_>,
        width: usize,
        height: usize,
    ) -> Result<(Vec<u8>, usize, usize), String> {
        if width < 2 || height == 0 {
            return Err(format!("JPEG encoder size {width}x{height} is empty"));
        }
        let (wide, high) = (width.next_multiple_of(16), height.next_multiple_of(8));
        let format = self.word(FORMAT);
        if format != PACKED_422 {
            let name = self.name;
            self.note(
                cx,
                NOTED_FORMAT,
                &format!("{name}: source format {format:#x} is not modeled; encoding flat grey"),
            );
            return Ok((vec![128; wide * high * 2], wide, high));
        }
        let source = self.scene_or_source(cx, width, height)?;
        if (wide, high) == (width, height) {
            return Ok((source, wide, high));
        }
        // Whole pixel pairs (Y0 Y1 Cb Cr) kept from each line.
        let kept = (width & !1) * 2;
        let mut out = Vec::with_capacity(wide * high * 2);
        for line in 0..high {
            let row = &source[line.min(height - 1) * width * 2..][..kept];
            out.extend_from_slice(row);
            for _ in 0..(wide * 2 - kept) / 4 {
                out.extend_from_slice(&row[kept - 4..]);
            }
        }
        Ok((out, wide, high))
    }
    /// The packed source window: `height` lines of `width` pixels from
    /// (x, y) of a picture whose lines are `pitch` pixels apart (0 reads as
    /// `width`).
    fn source(&self, cx: &mut Cx<'_>, width: usize, height: usize) -> Result<Vec<u8>, String> {
        let origin = self.word(WINDOW_ORIGIN);
        let (x, y) = ((origin & 0xffff) as usize, (origin >> 16) as usize);
        let pitch = match (self.word(PITCH) & 0xffff) as usize {
            0 => width,
            n => n,
        };
        let base = self.address(SOURCE, SOURCE_HIGH);
        if pitch == width && x == 0 {
            return cx.ram_bytes(base + (y * pitch * 2) as u64, width * height * 2);
        }
        if x + width > pitch {
            return Err(format!(
                "JPEG encoder window x {x} + width {width} exceeds the pitch {pitch}"
            ));
        }
        let mut source = Vec::with_capacity(width * height * 2);
        for line in 0..height {
            let start = base + (((y + line) * pitch + x) * 2) as u64;
            source.extend_from_slice(&cx.ram_bytes(start, width * 2)?);
        }
        Ok(source)
    }
    fn encode(&mut self, cx: &mut Cx<'_>) -> Result<(), String> {
        let mut codec = Codec::default();
        let loaded = self.state.tables.len() == 4 * TABLE_WORDS && !self.state.tables.contains(&0);
        if self.wide() && !loaded {
            let name = self.name;
            self.note(
                cx,
                NOTED_TABLES,
                &format!("{name}: run without loaded quantization tables; using flat 16"),
            );
            codec.tables(&[16; 4 * TABLE_WORDS])?;
        } else {
            codec.tables(&self.state.tables)?;
        }
        let size = self.word(SIZE);
        let (width, height) = ((size & 0xffff) as usize, (size >> 16) as usize);
        let restart = self.word(RESTART) as u16;
        let limit = match self.word(LIMIT) as usize {
            0 => MAX_STREAM,
            n => n.min(MAX_STREAM),
        };
        let (source, coded_width, coded_height) = if self.wide() {
            self.padded_source(cx, width, height)?
        } else {
            (self.source(cx, width, height)?, width, height)
        };
        let mut body = Vec::new();
        codec.encode(
            &source,
            coded_width,
            coded_height,
            restart,
            &mut body,
            MAX_STREAM - 2,
        )?;
        let mut stream = vec![0xff, 0xd8];
        stream.extend_from_slice(&body);
        if (coded_width, coded_height) != (width, height) {
            // The frame header carries the programmed size; the scan holds
            // the padded MCUs, as a baseline stream does for any size.
            if stream.get(SOF..SOF + 2) != Some(&[0xff, 0xc0]) {
                return Err("JPEG encoder frame header is not where expected".into());
            }
            stream[SOF + 5..SOF + 7].copy_from_slice(&(height as u16).to_be_bytes());
            stream[SOF + 7..SOF + 9].copy_from_slice(&(width as u16).to_be_bytes());
        }
        // Only the programmed limit is written; the reported length tells the
        // firmware the stream overflowed.
        cx.ram_write(
            self.address(DESTINATION, DESTINATION_HIGH),
            &stream[..stream.len().min(limit)],
        )?;
        self.state.stream = stream.len() as u32;
        Ok(())
    }
    /// A write under the declared contract: checks the word and its bits and
    /// applies table loading; `false` when it refused.
    fn declared_write(&mut self, cx: &mut Cx<'_>, offset: u64, value: u32) -> bool {
        let Some(contract) = self.contract() else {
            return true;
        };
        let Some(&(_, mask)) = contract.writable.iter().find(|&&(o, _)| o == offset) else {
            cx.unmodeled();
            return false;
        };
        if value & !mask != 0 {
            cx.fail(format!(
                "JPEG encoder +{offset:#x} write {value:#x} sets bits outside {mask:#x}"
            ));
            return false;
        }
        let (gate, bit) = contract.table_gate;
        let open = self.word(gate) & bit != 0;
        if offset == TABLES && !open {
            cx.fail("JPEG encoder table word written while table loading is closed");
            return false;
        }
        if offset == TABLES && self.state.fifo.len() == TABLE_WORDS {
            cx.fail("JPEG encoder table loading exceeds 32 words");
            return false;
        }
        if offset == gate && !open && value & bit != 0 {
            self.state.fifo.clear();
        }
        if offset == gate && open && value & bit == 0 {
            if self.state.fifo.len() != TABLE_WORDS {
                cx.fail("JPEG encoder table loading closed before 32 words");
                return false;
            }
            self.state.tables = std::mem::take(&mut self.state.fifo)
                .iter()
                .flat_map(|w| w.to_be_bytes())
                .collect();
        }
        true
    }
}
impl Device for Encoder {
    fn future_deadline_is_stable(&self) -> bool {
        true
    }
    fn name(&self) -> &'static str {
        self.name
    }
    fn read(&mut self, cx: &mut Cx<'_>, address: u64, size: u8) -> u64 {
        if size == 4
            && let Some(offset) = self.external_high_offset(address)
        {
            return u64::from(self.word(offset));
        }
        let offset = address.wrapping_sub(self.base);
        if size != 4
            || offset & 3 != 0
            || offset >= WINDOW
            || self
                .contract()
                .is_some_and(|c| !c.readable.contains(&offset))
        {
            cx.unmodeled();
            return 0;
        }
        u64::from(match offset {
            STATUS => self.state.status | READY,
            STREAM => self.state.stream,
            // A stream is at most 128 MiB, so bit 32 of its size is clear.
            STREAM_HIGH if self.wide() => 0,
            CONTROL => self.word(CONTROL) & !(START | RESET),
            o => self.word(o),
        })
    }
    fn write(&mut self, cx: &mut Cx<'_>, address: u64, size: u8, value: u64) {
        let Ok(value) = u32::try_from(value) else {
            return cx.unmodeled();
        };
        if size != 4 {
            return cx.unmodeled();
        }
        if let Some(offset) = self.external_high_offset(address) {
            if value & !3 != 0 {
                cx.fail(format!(
                    "JPEG encoder high address bits {value:#x} at {address:#x} are not modeled"
                ));
            } else {
                self.store_word(offset, value);
            }
            return;
        }
        let offset = address.wrapping_sub(self.base);
        if offset & 3 != 0 || offset >= WINDOW {
            return cx.unmodeled();
        }
        if !self.declared_write(cx, offset, value) {
            return;
        }
        let declared = self.contract().is_some();
        match offset {
            STATUS => {
                self.state.status &= !value;
                let level = self.interrupt();
                cx.set_irq(self.irq, level);
                return;
            }
            TABLES => {
                self.state.fifo.push(value);
                if self.state.fifo.len() > TABLE_WORDS {
                    self.state.fifo.remove(0);
                }
                return;
            }
            CONTROL if value & RESET != 0 && !declared => {
                self.state.fifo.clear();
            }
            CONTROL if value & START != 0 && self.state.due.is_none() => {
                if !declared && self.state.fifo.len() == TABLE_WORDS {
                    self.state.tables = self
                        .state
                        .fifo
                        .iter()
                        .flat_map(|w| w.to_be_bytes())
                        .collect();
                }
                if !declared {
                    self.state.fifo.clear();
                }
                self.state.due = cx.now().checked_add(self.ticks);
                if self.state.due.is_none() {
                    return cx.fail("JPEG encoder deadline overflow");
                }
            }
            _ => {}
        }
        self.store_word(offset, value);
        if self.mask_word() == Some(offset) {
            let level = self.interrupt();
            cx.set_irq(self.irq, level);
        }
    }
    fn advance(&mut self, cx: &mut Cx<'_>) {
        if !self.state.due.is_some_and(|at| at <= cx.now()) {
            return;
        }
        self.state.due = None;
        if let Err(e) = self.encode(cx) {
            return cx.fail(format!("JPEG encoder run failed: {e}"));
        }
        self.state.runs += 1;
        self.state.status |= DONE;
        let level = self.interrupt();
        cx.set_irq(self.irq, level);
    }
    fn next_deadline(&self, _now: u64) -> Option<u64> {
        self.state.due
    }
    fn save(&self) -> Value {
        serde_json::to_value(&self.state).unwrap_or(Value::Null)
    }
    fn restore(&mut self, value: &Value) -> Result<(), String> {
        let state: State = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
        self.check(&state)?;
        self.state = state;
        Ok(())
    }
    fujimod_emulator_devices::checkpoint_state!(state: State, Self::check);
}
impl Encoder {
    fn check(&self, state: &State) -> Result<(), String> {
        let undeclared = |o: &u64, v: &u32| {
            self.contract().is_some_and(|c| {
                if c.external_high_words().any(|(offset, _)| offset == *o) {
                    return v & !3 != 0;
                }
                !c.writable
                    .iter()
                    .any(|&(w, m)| w == *o && v & !m == 0 && w != STATUS && w != TABLES)
            })
        };
        if state
            .words
            .iter()
            .any(|(o, v)| o & 3 != 0 || *o >= WINDOW || *v == 0 || undeclared(o, v))
            || state.fifo.len() > TABLE_WORDS
            || !(state.tables.is_empty() || state.tables.len() == 4 * TABLE_WORDS)
            || state.status & !DONE != 0
        {
            return Err("Invalid JPEG encoder checkpoint".into());
        }
        Ok(())
    }
}

const D_STATUS: u64 = 0x04;
const D_INITIALISED: u32 = 1 << 16;
/// The picture does not fit the output limit. The wide contract's driver can
/// continue the output from here ([`D_CONTINUE`]).
const D_FAILED: u32 = 1 << 17;
/// Wide contract: the decoder wants more stream (refill, +0x118 = 4).
const D_REFILL: u32 = 1 << 24;
const D_SCALE: u64 = 0xa0;
const D_OUTPUT: u64 = 0x100;
const D_LIMIT: u64 = 0x104;
const D_END: u64 = 0x108;
const D_STREAM: u64 = 0x10c;
const D_STREAM_SIZE: u64 = 0x110;
const D_COMMAND: u64 = 0x118;
const D_INITIALISE: u32 = 1;
/// Wide contract: go on writing a run's output at the address now in +0x100.
const D_CONTINUE: u32 = 2;
const D_CROP: u64 = 0x120;
const D_CROP_X: u64 = 0x124;
const D_CROP_Y: u64 = 0x128;
/// Wide contract words (X-Processor 5).
const D_MASK: u64 = 0x08;
const D_STATUS_2: u64 = 0x10;
const D_STATUS_3: u64 = 0x14;
const D_FORMAT: u64 = 0x11c;
const D_OUTPUT_HIGH: u64 = 0x140;
const D_LIMIT_HIGH: u64 = 0x144;
const D_END_HIGH: u64 = 0x148;
const D_STREAM_HIGH: u64 = 0x14c;
/// The largest picture side the decoder accepts. The X-E5 (X-Processor 5) is
/// observed decoding a 15,456 x 10,304 JPEG (a 160 MP pixel-shift merge),
/// whole at 1/2 and as cropped 1:1 windows; no side the hardware refuses has
/// been observed.
const MAX_SIDE: usize = 16_384;

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DecoderState {
    words: BTreeMap<u64, u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    due: Option<u64>,
    status: u32,
    end: u32,
    /// Bits 34..32 of the end of the output (wide contract only).
    #[serde(default, skip_serializing_if = "is_zero")]
    end_high: u32,
    runs: u64,
    /// Output bytes written by a run that waits at its output limit (wide
    /// contract only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    written: Option<u64>,
}
fn is_zero(value: &u32) -> bool {
    *value == 0
}

/// One decoded and packed output picture.
struct Packed {
    bytes: Vec<u8>,
    width: usize,
    height: usize,
}

pub struct Decoder {
    name: &'static str,
    base: u64,
    irq: u32,
    ticks: u64,
    /// The X-Processor 5 register contract (see [`Decoder::wide`]).
    wide: bool,
    /// Diagnostics already logged; not part of the device state.
    noted: bool,
    state: DecoderState,
    /// The whole output of the run that waits, while `state.written` is set;
    /// a blob of the checkpoint.
    waiting: Option<Arc<[u8]>>,
}
impl Decoder {
    pub fn new(name: &'static str, base: u64, irq: u32, ticks: u64) -> Result<Self, String> {
        if base & 0xfff != 0 || !(32..512).contains(&irq) || ticks == 0 {
            return Err("Invalid JPEG decoder".into());
        }
        Ok(Self {
            name,
            base,
            irq,
            ticks,
            wide: false,
            noted: false,
            state: DecoderState::default(),
            waiting: None,
        })
    }
    /// The X-Processor 5 decoder (X-T5 4.31 low driver 0x13c2fcc..0x13c39a8,
    /// mid driver 0x2c41bb0..0x2c428b4). Same words as the X-Processor Pro
    /// block, plus:
    /// - bits 34..32 of the output (+0x140), the stream (+0x14c) and the end
    ///   of the output (+0x148, read), and bits 33..32 of the output limit
    ///   (+0x144), which counts bytes;
    /// - an interrupt mask at +0x08 (a set bit masks that status bit; the
    ///   normal decode leaves bits 4, 17 and 24 clear);
    /// - status bit 24 (stream refill wanted, not modeled: a run always gets
    ///   its whole stream), and two more write-1-to-clear status words at
    ///   +0x10 and +0x14 that this model never sets;
    /// - output in parts: a run that reaches the output limit before the end
    ///   of the picture has written that many bytes, reports their end and
    ///   sets status bit 17. Command 2 (+0x118) then writes the next part, up
    ///   to the limit again, at the output address programmed since. The
    ///   driver's third start (X100VI 1.31 0x2f08cbc, used by RESIZE in the
    ///   playback menu) sets the limit to 8 lines, and its interrupt handler
    ///   0x2f0877c continues each part at the reported end. That handler also
    ///   reads bit 0 of +0x12c and treats it as an error; this model leaves
    ///   it 0, since it refuses a stream it cannot decode;
    /// - an output format word at +0x11c, which the normal decode writes 0
    ///   (packed 4:2:2); other values are refused;
    /// - reset with +0x00 bit 8, which cancels a run and clears the status.
    ///
    /// The output is packed 4:2:2 (Y0 Y1 Cb Cr) with lines of
    /// `round_up(width, 16) >> scale` pixels, the pitch the driver's callers
    /// compute (0x2dd9bec: twice the scaled width); padding pixels repeat the
    /// last column. The line count is the scaled height.
    pub fn wide(name: &'static str, base: u64, irq: u32, ticks: u64) -> Result<Self, String> {
        Ok(Self {
            wide: true,
            ..Self::new(name, base, irq, ticks)?
        })
    }
    fn word(&self, offset: u64) -> u32 {
        self.state.words.get(&offset).copied().unwrap_or(0)
    }
    /// A buffer address: the low word and, under the wide contract, bits
    /// 34..32 from `high`.
    fn address(&self, low: u64, high: u64, bits: u32) -> u64 {
        let high = if self.wide {
            u64::from(self.word(high) & bits) << 32
        } else {
            0
        };
        high | u64::from(self.word(low))
    }
    /// The status bits that raise the interrupt.
    fn pending(&self) -> u32 {
        let raised = self.state.status & (DONE | D_FAILED | D_REFILL);
        if self.wide {
            raised & !self.word(D_MASK)
        } else {
            raised
        }
    }
    fn update_irq(&self, cx: &mut Cx<'_>) {
        cx.set_irq(self.irq, self.pending() != 0);
    }
    fn schedule(&mut self, cx: &mut Cx<'_>) {
        self.state.due = cx.now().checked_add(self.ticks);
        if self.state.due.is_none() {
            cx.fail("JPEG decoder deadline overflow");
        }
    }
    /// Decodes, crops, scales and packs.
    fn decode(&self, cx: &mut Cx<'_>) -> Result<Packed, String> {
        let stream = cx.ram_bytes(
            self.address(D_STREAM, D_STREAM_HIGH, 7),
            self.word(D_STREAM_SIZE) as usize,
        )?;
        let (ycc, width, height) = decode(&stream, MAX_SIDE, MAX_SIDE)?;
        let (mut x0, mut x1, mut y0, mut y1) = (0, width - 1, 0, height - 1);
        if self.word(D_CROP) & 1 != 0 {
            let (x, y) = (self.word(D_CROP_X) as usize, self.word(D_CROP_Y) as usize);
            (x0, x1, y0, y1) = (x & 0xffff, x >> 16, y & 0xffff, y >> 16);
            if x0 > x1 || y0 > y1 || x1 >= width || y1 >= height {
                return Err("JPEG decoder crop outside the picture".into());
            }
        }
        let shift = self.word(D_SCALE) & 3;
        let step = 1usize << shift;
        let (w, h) = ((x1 + 1 - x0) >> shift, (y1 + 1 - y0) >> shift);
        if w == 0 || h == 0 {
            return Err("JPEG decoder output is empty".into());
        }
        // Pixels per output line, and how many of them carry picture.
        let line_pixels = if self.wide {
            (x1 + 1 - x0).next_multiple_of(16) >> shift
        } else {
            w.next_multiple_of(16)
        };
        let stride = line_pixels.next_multiple_of(2) * 2;
        let mut out = vec![0u8; stride * h];
        let n = (step * step) as u32;
        // Scaled pixels of one output line; under the wide contract the
        // padding columns repeat the last picture column.
        let mut pixels = vec![
            [0u8; 3];
            if self.wide {
                line_pixels.next_multiple_of(2)
            } else {
                w
            }
        ];
        let mut sums = vec![[0u32; 3]; w];
        for (y, out) in out.chunks_exact_mut(stride).enumerate() {
            let source = |sy: usize| {
                let at = ((y0 + y * step + sy) * width + x0) * 3;
                &ycc[at..at + w * step * 3]
            };
            if step == 1 {
                for (p, q) in pixels.iter_mut().zip(source(0).as_chunks::<3>().0) {
                    *p = *q;
                }
            } else {
                sums.fill([0; 3]);
                for sy in 0..step {
                    for (i, q) in source(sy).as_chunks::<3>().0.iter().enumerate() {
                        let sum = &mut sums[i >> shift];
                        sum[0] += u32::from(q[0]);
                        sum[1] += u32::from(q[1]);
                        sum[2] += u32::from(q[2]);
                    }
                }
                for (p, sum) in pixels.iter_mut().zip(&sums) {
                    *p = sum.map(|v| ((v + n / 2) / n) as u8);
                }
            }
            let last = pixels[w - 1];
            pixels[w..].fill(last);
            for (quad, pair) in out.as_chunks_mut::<4>().0.iter_mut().zip(pixels.chunks(2)) {
                quad[0] = pair[0][0];
                if let [_, second] = pair {
                    quad[1] = second[0];
                }
                let count = pair.len() as u32;
                for c in 1..3 {
                    let sum: u32 = pair.iter().map(|q| u32::from(q[c])).sum();
                    quad[c + 1] = ((sum + count / 2) / count) as u8;
                }
            }
        }
        Ok(Packed {
            bytes: out,
            width: line_pixels,
            height: h,
        })
    }
    /// One run, or the next part of one that waits at the output limit: the
    /// end of the output written, and whether the picture is complete.
    /// `Ok(None)` when it does not fit and the contract has no parts.
    fn run(&mut self, cx: &mut Cx<'_>) -> Result<Option<(u64, bool)>, String> {
        if self.wide && self.word(D_FORMAT) != 0 {
            return Err(format!(
                "output format word +0x11c = {:#x} is not modeled (only 0, packed 4:2:2)",
                self.word(D_FORMAT)
            ));
        }
        let written = self.state.written.take().unwrap_or(0);
        let waiting = self.waiting.take();
        let mut decoded = Vec::new();
        if waiting.is_none() {
            let packed = self.decode(cx)?;
            if self.wide && !self.noted {
                self.noted = true;
                cx.log(&format!(
                    "{}: decoded {}x{} lines of packed 4:2:2 to {:#x}",
                    self.name,
                    packed.width,
                    packed.height,
                    self.address(D_OUTPUT, D_OUTPUT_HIGH, 7)
                ));
            }
            decoded = packed.bytes;
        }
        let picture = waiting.as_deref().unwrap_or(&decoded);
        let limit = self.limit();
        let rest = &picture[written as usize..];
        let complete = rest.len() as u64 <= limit;
        if !complete && !self.wide {
            return Ok(None);
        }
        let part = if complete {
            rest
        } else {
            &rest[..limit as usize]
        };
        let output = self.address(D_OUTPUT, D_OUTPUT_HIGH, 7);
        cx.ram_write(output, part)?;
        let size = part.len() as u64;
        if !complete {
            self.state.written = Some(written + size);
            self.waiting = Some(waiting.unwrap_or_else(|| decoded.into()));
        }
        Ok(Some((output + size, complete)))
    }
    /// The output limit in bytes.
    fn limit(&self) -> u64 {
        let high = if self.wide {
            u64::from(self.word(D_LIMIT_HIGH) & 3) << 32
        } else {
            0
        };
        high | u64::from(self.word(D_LIMIT))
    }
    /// Forgets a run that waits at its output limit.
    fn drop_waiting(&mut self) {
        self.state.written = None;
        self.waiting = None;
    }
}
impl Device for Decoder {
    fn future_deadline_is_stable(&self) -> bool {
        true
    }
    fn name(&self) -> &'static str {
        self.name
    }
    fn read(&mut self, cx: &mut Cx<'_>, address: u64, size: u8) -> u64 {
        let offset = address.wrapping_sub(self.base);
        if size != 4 || offset & 3 != 0 || offset >= WINDOW {
            cx.unmodeled();
            return 0;
        }
        u64::from(match offset {
            D_STATUS => self.state.status,
            D_END => self.state.end,
            D_END_HIGH if self.wide => self.state.end_high,
            D_STATUS_2 | D_STATUS_3 if self.wide => 0,
            CONTROL => self.word(CONTROL) & !(START | RESET),
            D_COMMAND => 0,
            o => self.word(o),
        })
    }
    fn write(&mut self, cx: &mut Cx<'_>, address: u64, size: u8, value: u64) {
        let offset = address.wrapping_sub(self.base);
        let Ok(value) = u32::try_from(value) else {
            return cx.unmodeled();
        };
        if size != 4 || offset & 3 != 0 || offset >= WINDOW {
            return cx.unmodeled();
        }
        match offset {
            D_STATUS => {
                self.state.status &= !value;
                return self.update_irq(cx);
            }
            D_STATUS_2 | D_STATUS_3 | D_END_HIGH if self.wide => return,
            D_COMMAND if value == D_INITIALISE => {
                self.state.status |= D_INITIALISED;
                return;
            }
            D_COMMAND
                if value == D_CONTINUE
                    && self.state.written.is_some()
                    && self.state.due.is_none()
                    && self.limit() != 0 =>
            {
                return self.schedule(cx);
            }
            D_COMMAND => {
                return cx.fail(format!(
                    "JPEG decoder command {value:#x} (stream refill, or output continue with no output left to write) is not modeled"
                ));
            }
            CONTROL if self.wide && value & RESET != 0 => {
                self.state.due = None;
                self.drop_waiting();
                self.state.status = 0;
                self.update_irq(cx);
            }
            CONTROL if value & START != 0 && self.state.due.is_none() => {
                self.drop_waiting();
                self.schedule(cx);
                if self.state.due.is_none() {
                    return;
                }
            }
            _ => {}
        }
        if value == 0 {
            self.state.words.remove(&offset);
        } else {
            self.state.words.insert(offset, value);
        }
        if self.wide && offset == D_MASK {
            self.update_irq(cx);
        }
    }
    fn advance(&mut self, cx: &mut Cx<'_>) {
        if !self.state.due.is_some_and(|at| at <= cx.now()) {
            return;
        }
        self.state.due = None;
        if self.waiting.is_none() {
            self.state.runs += 1;
        }
        match self.run(cx) {
            Ok(Some((end, complete))) => {
                self.state.end = end as u32;
                self.state.end_high = (end >> 32) as u32 & 7;
                self.state.status |= if complete { DONE } else { D_FAILED };
            }
            Ok(None) => self.state.status |= D_FAILED,
            Err(e) => return cx.fail(format!("JPEG decoder run failed: {e}")),
        }
        self.update_irq(cx);
    }
    fn next_deadline(&self, _now: u64) -> Option<u64> {
        self.state.due
    }
    fn save(&self) -> Value {
        serde_json::to_value(&self.state).unwrap_or(Value::Null)
    }
    fn restore(&mut self, value: &Value) -> Result<(), String> {
        let state: DecoderState =
            serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
        self.check(&state, None)?;
        self.state = state;
        self.waiting = None;
        Ok(())
    }
    fn checkpoint(&self) -> Result<Checkpoint, String> {
        Ok(Checkpoint::encode(self.name, &self.state)?
            .with_blobs(self.waiting.iter().cloned().collect()))
    }
    fn validate_checkpoint(&self, saved: &Checkpoint) -> Result<(), String> {
        if !saved.children().is_empty() || saved.blobs().len() > 1 {
            return Err(format!("{} snapshot has unexpected parts", self.name));
        }
        self.check(&saved.decode(self.name)?, saved.blobs().first())
    }
    fn restore_checkpoint(&mut self, saved: &Checkpoint) -> Result<(), String> {
        self.validate_checkpoint(saved)?;
        self.state = saved.decode(self.name)?;
        self.waiting = saved.blobs().first().cloned();
        Ok(())
    }
    fn fingerprint(&self) -> Result<Value, String> {
        Ok(self.checkpoint()?.state())
    }
}
impl Decoder {
    /// Checks a saved state and the output of its waiting run.
    fn check(&self, state: &DecoderState, waiting: Option<&Arc<[u8]>>) -> Result<(), String> {
        let waits = match (state.written, waiting) {
            (None, None) => true,
            (Some(written), Some(waiting)) => self.wide && written < waiting.len() as u64,
            _ => false,
        };
        let allowed = if self.wide {
            DONE | D_FAILED | D_INITIALISED | D_REFILL
        } else {
            DONE | D_FAILED | D_INITIALISED
        };
        if state
            .words
            .iter()
            .any(|(o, v)| o & 3 != 0 || *o >= WINDOW || *v == 0)
            || state.status & !allowed != 0
            || (!self.wide && state.end_high != 0)
            || !waits
            || state.end_high & !7 != 0
        {
            return Err("Invalid JPEG decoder checkpoint".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fujimod_emulator_devices::Host;
    use fujimod_emulator_devices::test_host::{TestHost, advance, read, write};

    const BASE: u64 = 0xfffc8000;

    #[test]
    fn a_run_encodes_the_source_with_the_uploaded_tables() {
        let mut encoder = Encoder::new("encoder", BASE, 134, 10, Registers::LastWrite).unwrap();
        let mut h = TestHost::new();
        assert_eq!(read(&mut encoder, &mut h, BASE + STATUS), u64::from(READY));
        write(&mut encoder, &mut h, BASE, RESET);
        assert_eq!(read(&mut encoder, &mut h, BASE), 0);
        for _ in 0..TABLE_WORDS {
            write(&mut encoder, &mut h, BASE + TABLES, 0x0303_0303);
        }
        h.ram_write(0x1000, &[128; 32 * 16 * 2]).unwrap();
        write(&mut encoder, &mut h, BASE + SIZE, 16 << 16 | 32);
        write(&mut encoder, &mut h, BASE + SOURCE, 0x1000);
        write(&mut encoder, &mut h, BASE + DESTINATION, 0x4000);
        write(&mut encoder, &mut h, BASE + LIMIT, 0x2000);
        write(&mut encoder, &mut h, BASE, START);
        assert_eq!(read(&mut encoder, &mut h, BASE), 0);
        assert_eq!(encoder.next_deadline(0), Some(10));
        advance(&mut encoder, &mut h, 10);
        assert_eq!(
            read(&mut encoder, &mut h, BASE + STATUS),
            u64::from(READY | DONE)
        );
        let size = read(&mut encoder, &mut h, BASE + STREAM) as usize;
        let mut stream = vec![0; size];
        h.ram_read(0x4000, &mut stream).unwrap();
        assert_eq!(&stream[..4], &[0xff, 0xd8, 0xff, 0xc4]);
        assert_eq!(&stream[size - 2..], &[0xff, 0xd9]);
        let saved = encoder.save();
        write(&mut encoder, &mut h, BASE + STATUS, DONE);
        assert_eq!(read(&mut encoder, &mut h, BASE + STATUS), u64::from(READY));
        let mut other = Encoder::new("encoder", BASE, 134, 10, Registers::LastWrite).unwrap();
        other.restore(&saved).unwrap();
        assert_eq!(read(&mut other, &mut h, BASE + STREAM) as usize, size);
    }

    #[test]
    fn a_stream_longer_than_the_limit_completes_and_reports_its_length() {
        let mut encoder = Encoder::new("encoder", BASE, 134, 10, Registers::LastWrite).unwrap();
        let mut h = TestHost::new();
        for _ in 0..TABLE_WORDS {
            write(&mut encoder, &mut h, BASE + TABLES, 0x0101_0101);
        }
        // A noisy source does not fit in 64 bytes.
        let source: Vec<u8> = (0..32 * 16 * 2).map(|i| (i * 97 % 251) as u8).collect();
        h.ram_write(0x1000, &source).unwrap();
        write(&mut encoder, &mut h, BASE + SIZE, 16 << 16 | 32);
        write(&mut encoder, &mut h, BASE + SOURCE, 0x1000);
        write(&mut encoder, &mut h, BASE + DESTINATION, 0x4000);
        write(&mut encoder, &mut h, BASE + LIMIT, 64);
        write(&mut encoder, &mut h, BASE, START);
        advance(&mut encoder, &mut h, 10);
        assert_eq!(
            read(&mut encoder, &mut h, BASE + STATUS),
            u64::from(READY | DONE)
        );
        let size = read(&mut encoder, &mut h, BASE + STREAM) as usize;
        assert!(size > 64, "{size}");
        let mut written = vec![0; 80];
        h.ram_read(0x4000, &mut written).unwrap();
        assert_eq!(&written[..2], &[0xff, 0xd8]);
        assert!(written[64..].iter().all(|&b| b == 0));
    }

    fn encode_stream(source: &[u8], words: &[(u64, u32)]) -> Vec<u8> {
        let mut encoder = Encoder::new("encoder", BASE, 134, 10, Registers::LastWrite).unwrap();
        let mut h = TestHost::new();
        for _ in 0..TABLE_WORDS {
            write(&mut encoder, &mut h, BASE + TABLES, 0x0303_0303);
        }
        h.ram_write(0x1000, source).unwrap();
        for &(offset, value) in words {
            write(&mut encoder, &mut h, BASE + offset, value);
        }
        write(&mut encoder, &mut h, BASE + SOURCE, 0x1000);
        write(&mut encoder, &mut h, BASE + DESTINATION, 0x20000);
        write(&mut encoder, &mut h, BASE, START);
        advance(&mut encoder, &mut h, 10);
        let size = read(&mut encoder, &mut h, BASE + STREAM) as usize;
        let mut stream = vec![0; size];
        h.ram_read(0x20000, &mut stream).unwrap();
        stream
    }

    #[test]
    fn a_run_reads_the_window_at_the_origin_through_the_pitch() {
        // 48x24 picture; the run encodes its 32x16 window at (8, 4).
        let (pitch, x, y) = (48usize, 8usize, 4usize);
        let picture: Vec<u8> = (0..pitch * 24 * 2).map(|i| (i * 31 % 241) as u8).collect();
        let mut window = Vec::new();
        for line in 0..16 {
            let start = ((y + line) * pitch + x) * 2;
            window.extend_from_slice(&picture[start..start + 32 * 2]);
        }
        let cropped = encode_stream(
            &picture,
            &[
                (SIZE, 16 << 16 | 32),
                (PITCH, pitch as u32),
                (WINDOW_ORIGIN, (y << 16 | x) as u32),
            ],
        );
        let packed = encode_stream(&window, &[(SIZE, 16 << 16 | 32), (PITCH, 32)]);
        assert_eq!(cropped, packed);
        assert_ne!(
            cropped,
            encode_stream(&picture, &[(SIZE, 16 << 16 | 32), (PITCH, pitch as u32)])
        );
    }

    #[test]
    fn a_run_without_tables_fails() {
        let mut encoder = Encoder::new("encoder", BASE, 134, 10, Registers::LastWrite).unwrap();
        let mut h = TestHost::new();
        write(&mut encoder, &mut h, BASE + SIZE, 16 << 16 | 32);
        write(&mut encoder, &mut h, BASE, START);
        h.now = 10;
        let mut cx = h.cx();
        encoder.advance(&mut cx);
        assert!(cx.refusal().is_some());
    }

    #[test]
    fn the_decoder_scales_an_encoded_picture() {
        let mut encoder = Encoder::new("encoder", BASE, 134, 10, Registers::LastWrite).unwrap();
        let mut h = TestHost::new();
        for _ in 0..TABLE_WORDS {
            write(&mut encoder, &mut h, BASE + TABLES, 0x0101_0101);
        }
        // Y rises by 8 per pixel across the 32x16 picture.
        let source: Vec<u8> = (0..32 * 16 / 2)
            .flat_map(|i| {
                let x = (i % 16 * 2) as u8;
                [x * 8, (x + 1) * 8, 100, 160]
            })
            .collect();
        h.ram_write(0x1000, &source).unwrap();
        write(&mut encoder, &mut h, BASE + SIZE, 16 << 16 | 32);
        write(&mut encoder, &mut h, BASE + SOURCE, 0x1000);
        write(&mut encoder, &mut h, BASE + DESTINATION, 0x4000);
        write(&mut encoder, &mut h, BASE, START);
        advance(&mut encoder, &mut h, 10);
        let size = read(&mut encoder, &mut h, BASE + STREAM);

        const D: u64 = 0xfffc9000;
        let mut decoder = Decoder::new("decoder", D, 135, 5).unwrap();
        write(&mut decoder, &mut h, D + D_COMMAND, D_INITIALISE);
        assert_eq!(
            read(&mut decoder, &mut h, D + D_STATUS),
            u64::from(D_INITIALISED)
        );
        write(&mut decoder, &mut h, D + D_STATUS, D_INITIALISED);
        write(&mut decoder, &mut h, D + D_STREAM, 0x4000);
        write(&mut decoder, &mut h, D + D_STREAM_SIZE, size as u32);
        write(&mut decoder, &mut h, D + D_OUTPUT, 0x8000);
        write(&mut decoder, &mut h, D + D_LIMIT, 0x1000);
        write(&mut decoder, &mut h, D + D_SCALE, 1);
        write(&mut decoder, &mut h, D, START);
        advance(&mut decoder, &mut h, 15);
        assert_eq!(read(&mut decoder, &mut h, D + D_STATUS), u64::from(DONE));
        // 16x8 pixels, lines padded to 16 pixels of 2 bytes.
        assert_eq!(read(&mut decoder, &mut h, D + D_END), 0x8000 + 16 * 2 * 8);
        let mut out = vec![0; 16 * 2 * 8];
        h.ram_read(0x8000, &mut out).unwrap();
        for (i, q) in out.chunks(4).enumerate() {
            let x = i % 8 * 2;
            let y = (x * 16 + 4) as i32;
            assert!((i32::from(q[0]) - y).abs() <= 3, "{i} {q:?}");
            assert!((i32::from(q[2]) - 100).abs() <= 3 && (i32::from(q[3]) - 160).abs() <= 3);
        }
        write(&mut decoder, &mut h, D + D_LIMIT, 16);
        write(&mut decoder, &mut h, D, START);
        advance(&mut decoder, &mut h, 20);
        assert_eq!(
            read(&mut decoder, &mut h, D + D_STATUS),
            u64::from(DONE | D_FAILED)
        );
        let saved = decoder.save();
        Decoder::new("decoder", D, 135, 5)
            .unwrap()
            .restore(&saved)
            .unwrap();
    }

    #[test]
    fn the_decoder_handles_medium_format_sides_above_8192() {
        const D: u64 = 0xfffc9000;
        const SRC: u64 = 0x1_0000;
        const STREAM_AT: u64 = 0x10_0000;
        const OUT_AT: u64 = 0x20_0000;

        for (width, height) in [(11_648usize, 16usize), (16usize, 8_736usize)] {
            let mut encoder = Encoder::new("encoder", BASE, 134, 10, Registers::LastWrite).unwrap();
            let mut h = TestHost {
                ram: vec![0; 4 * 1024 * 1024],
                ..TestHost::new()
            };
            for _ in 0..TABLE_WORDS {
                write(&mut encoder, &mut h, BASE + TABLES, 0x0404_0404);
            }
            let source: Vec<u8> = (0..width * height / 2)
                .flat_map(|_| [180u8, 180, 110, 150])
                .collect();
            h.ram_write(SRC, &source).unwrap();
            write(
                &mut encoder,
                &mut h,
                BASE + SIZE,
                ((height as u32) << 16) | (width as u32),
            );
            write(&mut encoder, &mut h, BASE + SOURCE, SRC as u32);
            write(&mut encoder, &mut h, BASE + DESTINATION, STREAM_AT as u32);
            write(&mut encoder, &mut h, BASE + LIMIT, 0x8_0000);
            write(&mut encoder, &mut h, BASE, START);
            advance(&mut encoder, &mut h, 10);
            let stream_size = read(&mut encoder, &mut h, BASE + STREAM);
            assert!(stream_size > 2, "{width}x{height}: {stream_size}");

            let mut decoder = Decoder::new("decoder", D, 135, 5).unwrap();
            write(&mut decoder, &mut h, D + D_COMMAND, D_INITIALISE);
            write(&mut decoder, &mut h, D + D_STATUS, D_INITIALISED);
            write(&mut decoder, &mut h, D + D_STREAM, STREAM_AT as u32);
            write(&mut decoder, &mut h, D + D_STREAM_SIZE, stream_size as u32);
            write(&mut decoder, &mut h, D + D_OUTPUT, OUT_AT as u32);
            write(&mut decoder, &mut h, D + D_LIMIT, 0x10_0000);
            write(&mut decoder, &mut h, D + D_SCALE, 3); // 1/8 downscale
            write(&mut decoder, &mut h, D, START);
            advance(&mut decoder, &mut h, 15);

            assert_eq!(read(&mut decoder, &mut h, D + D_STATUS), u64::from(DONE));
            let out_w = (width >> 3).next_multiple_of(16);
            let out_h = height >> 3;
            let expected_bytes = out_w * 2 * out_h;
            assert_eq!(
                read(&mut decoder, &mut h, D + D_END),
                OUT_AT + expected_bytes as u64
            );
            let mut out = vec![0u8; expected_bytes];
            h.ram_read(OUT_AT, &mut out).unwrap();
            assert!((i32::from(out[0]) - 180).abs() <= 4);
            assert!((i32::from(out[2]) - 110).abs() <= 4);
            assert!((i32::from(out[3]) - 150).abs() <= 4);
        }

        // Dimensions above MAX_SIDE (16,384) remain refused by the decoder.
        let mut codec = Codec::default();
        codec.tables(&[4; 128]).unwrap();
        let mut body = Vec::new();
        codec
            .encode(
                &vec![128u8; 16_400 * 8 * 2],
                16_400,
                8,
                0,
                &mut body,
                4 * 1024 * 1024,
            )
            .unwrap();
        let mut oversized = vec![0xff, 0xd8];
        oversized.extend_from_slice(&body);
        assert!(decode(&oversized, MAX_SIDE, MAX_SIDE).is_err());
    }

    mod wide {
        use super::super::*;
        use fujimod_emulator_devices::test_host::recording::RecordingHost;

        const BASE: u64 = 0xffd1_0000;
        const IRQ: u32 = 207;
        /// Above 4 GiB, so the high address words are needed to reach it.
        const RAM: u64 = 0x1_0000_0000;
        const SOURCE_AT: u64 = RAM + 0x1000;
        const STREAM_AT: u64 = RAM + 0x8_0000;

        fn encoder() -> Encoder {
            Encoder::new("xp5-jpeg-encoder", BASE, IRQ, 10, Registers::Wide).unwrap()
        }
        fn host() -> RecordingHost {
            RecordingHost {
                ram: vec![0; 1 << 20],
                ram_base: RAM,
                ..RecordingHost::default()
            }
        }
        fn write(e: &mut Encoder, h: &mut RecordingHost, offset: u64, value: u32) {
            let mut cx = Cx::new(h, 0, 0, 0);
            e.write(&mut cx, BASE + offset, 4, value.into());
            assert!(cx.refusal().is_none(), "{offset:#x} {value:#x}");
        }
        fn read(e: &mut Encoder, h: &mut RecordingHost, offset: u64) -> u32 {
            let mut cx = Cx::new(h, 0, 0, 0);
            let value = e.read(&mut cx, BASE + offset, 4) as u32;
            assert!(cx.refusal().is_none(), "{offset:#x}");
            value
        }
        /// The X-T5 4.31 reset 0x2c42974 and programmer 0x2c42ae0, in their
        /// write order, for a window of `size` at `origin`.
        fn program(
            e: &mut Encoder,
            h: &mut RecordingHost,
            size: u32,
            origin: u32,
            pitch: u32,
            tables: bool,
        ) {
            write(e, h, 0x118, 1);
            let status = read(e, h, STATUS);
            assert_eq!(status & READY, READY);
            write(e, h, STATUS, status);
            write(e, h, CONTROL, RESET);
            assert_eq!(read(e, h, CONTROL), 0);
            write(e, h, 0x0c, 0x000a_0003);
            write(e, h, INTERRUPT_MASK, 0x00fd_0000);
            write(e, h, FORMAT, PACKED_422);
            write(e, h, PITCH, pitch);
            write(e, h, WINDOW_ORIGIN, origin);
            write(e, h, SIZE, size);
            write(e, h, 0x48, 0);
            write(e, h, RESTART, 0);
            write(e, h, SOURCE_HIGH, (SOURCE_AT >> 32) as u32);
            write(e, h, SOURCE, SOURCE_AT as u32);
            write(e, h, DESTINATION_HIGH, (STREAM_AT >> 32) as u32);
            write(e, h, DESTINATION, STREAM_AT as u32);
            write(e, h, LIMIT, 0x4_0000);
            write(e, h, 0x11c, 1);
            write(e, h, 0x120, 0);
            write(e, h, 0x84, u32::from(tables) << 8);
            if tables {
                for _ in 0..TABLE_WORDS {
                    write(e, h, TABLES, 0x0202_0202);
                }
            }
            write(e, h, 0x84, u32::from(tables));
        }
        /// Starts as 0x2c42a30 does and returns the stream of the finished run.
        fn run(e: &mut Encoder, h: &mut RecordingHost) -> Vec<u8> {
            let control = read(e, h, CONTROL);
            write(e, h, CONTROL, control | START);
            let due = e.next_deadline(h.now).unwrap();
            h.now = due;
            let mut cx = Cx::new(h, 0, 0, 0);
            e.advance(&mut cx);
            assert_eq!(cx.refusal(), None);
            assert_eq!(read(e, h, STATUS), READY | DONE);
            assert_eq!(read(e, h, STREAM_HIGH), 0);
            let size = read(e, h, STREAM) as usize;
            let stream = h.bytes(STREAM_AT, size).unwrap();
            assert_eq!(&stream[..2], &[0xff, 0xd8]);
            assert_eq!(&stream[size - 2..], &[0xff, 0xd9]);
            stream
        }
        /// Packed 4:2:2 lines of `pitch` pixels: luma 200 inside the window
        /// `w`x`h` at (`x`, `y`), 20 outside; Cb 100, Cr 160.
        fn picture(pitch: usize, lines: usize, x: usize, y: usize, w: usize, h: usize) -> Vec<u8> {
            (0..pitch * lines / 2)
                .flat_map(|i| {
                    let (px, py) = (i * 2 % pitch, i * 2 / pitch);
                    let inside = (x..x + w).contains(&px) && (y..y + h).contains(&py);
                    let luma = if inside { 200 } else { 20 };
                    [luma, luma, 100, 160]
                })
                .collect()
        }

        #[test]
        fn the_driver_sequence_encodes_the_window_and_interrupts() {
            let mut e = encoder();
            let mut h = host();
            let source = picture(48, 32, 8, 4, 32, 16);
            h.ram[0x1000..0x1000 + source.len()].copy_from_slice(&source);
            program(&mut e, &mut h, 16 << 16 | 32, 4 << 16 | 8, 48, true);
            let stream = run(&mut e, &mut h);
            assert_eq!(h.irqs.last(), Some(&(IRQ, true)));
            let (ycc, width, height) = decode(&stream, 64, 64).unwrap();
            assert_eq!((width, height), (32, 16));
            for pixel in ycc.chunks(3) {
                assert!(pixel[0].abs_diff(200) <= 3, "{pixel:?}");
                assert!(pixel[1].abs_diff(100) <= 3 && pixel[2].abs_diff(160) <= 3);
            }
            // The handler 0x2c428b8 writes the status back.
            let status = read(&mut e, &mut h, STATUS);
            write(&mut e, &mut h, STATUS, status);
            assert_eq!(read(&mut e, &mut h, STATUS), READY);
            assert_eq!(h.irqs.last(), Some(&(IRQ, false)));
            let saved = e.save();
            let mut other = encoder();
            other.restore(&saved).unwrap();
            assert_eq!(read(&mut other, &mut h, STREAM) as usize, stream.len());
        }

        #[test]
        fn the_mask_word_holds_the_interrupt_low() {
            let mut e = encoder();
            let mut h = host();
            let source = picture(32, 16, 0, 0, 32, 16);
            h.ram[0x1000..0x1000 + source.len()].copy_from_slice(&source);
            program(&mut e, &mut h, 16 << 16 | 32, 0, 32, true);
            write(&mut e, &mut h, INTERRUPT_MASK, 0x00fd_0000 | DONE);
            run(&mut e, &mut h);
            assert!(h.irqs.iter().all(|&(_, level)| !level));
            write(&mut e, &mut h, INTERRUPT_MASK, 0x00fd_0000);
            assert_eq!(h.irqs.last(), Some(&(IRQ, true)));
        }

        #[test]
        fn a_size_off_the_block_grid_keeps_its_frame_size() {
            let mut e = encoder();
            let mut h = host();
            let source = picture(40, 20, 0, 0, 40, 20);
            h.ram[0x1000..0x1000 + source.len()].copy_from_slice(&source);
            program(&mut e, &mut h, 20 << 16 | 40, 0, 40, true);
            let stream = run(&mut e, &mut h);
            let (ycc, width, height) = decode(&stream, 64, 64).unwrap();
            assert_eq!((width, height), (40, 20));
            assert!(
                ycc.chunks(3).all(|p| p[0].abs_diff(200) <= 3),
                "padding leaked"
            );
        }

        #[test]
        fn an_unknown_format_or_missing_tables_still_gives_a_stream() {
            let mut e = encoder();
            let mut h = host();
            // No table load, and a format the driver never programs. The
            // source address is outside RAM, so a read of it would fail.
            program(&mut e, &mut h, 16 << 16 | 32, 0, 32, false);
            write(&mut e, &mut h, FORMAT, 2);
            write(&mut e, &mut h, SOURCE_HIGH, 7);
            let stream = run(&mut e, &mut h);
            let (ycc, width, height) = decode(&stream, 64, 64).unwrap();
            assert_eq!((width, height), (32, 16));
            assert!(ycc.iter().all(|&v| v.abs_diff(128) <= 1));
        }

        #[test]
        fn a_stream_longer_than_the_limit_reports_its_length() {
            let mut e = encoder();
            let mut h = host();
            let source: Vec<u8> = (0..32 * 16 * 2).map(|i| (i * 97 % 251) as u8).collect();
            h.ram[0x1000..0x1000 + source.len()].copy_from_slice(&source);
            program(&mut e, &mut h, 16 << 16 | 32, 0, 32, true);
            write(&mut e, &mut h, LIMIT, 0x40);
            let control = read(&mut e, &mut h, CONTROL);
            write(&mut e, &mut h, CONTROL, control | START);
            h.now = 10;
            let mut cx = Cx::new(&mut h, 0, 0, 0);
            e.advance(&mut cx);
            assert_eq!(cx.refusal(), None);
            assert!(read(&mut e, &mut h, STREAM) > 0x40);
            assert!(
                h.bytes(STREAM_AT + 0x40, 16)
                    .unwrap()
                    .iter()
                    .all(|&b| b == 0)
            );
        }
    }

    mod wide_decoder {
        use super::super::*;
        use fujimod_emulator_devices::Host;
        use fujimod_emulator_devices::test_host::recording::RecordingHost;

        const ENCODER: u64 = 0xffd1_0000;
        const BASE: u64 = 0xffd1_1000;
        const IRQ: u32 = 208;
        /// Above 4 GiB, so the high address words are needed to reach it.
        const RAM: u64 = 0x1_0000_0000;
        const SOURCE_AT: u64 = RAM + 0x1000;
        const STREAM_AT: u64 = RAM + 0x4_0000;
        const OUTPUT_AT: u64 = RAM + 0x8_0000;
        /// The interrupt mask the X-T5 4.31 normal decode programs
        /// (0x2c42164..0x2c42194 through 0x13c339c): bits 5, 16 and
        /// 18..23 masked; done (4), error (17) and refill (24) open.
        const NORMAL_MASK: u32 = 1 << 5 | 1 << 16 | 0x3f << 18;

        fn host() -> RecordingHost {
            RecordingHost {
                ram: vec![0; 1 << 20],
                ram_base: RAM,
                ..RecordingHost::default()
            }
        }
        fn write(d: &mut dyn Device, h: &mut RecordingHost, address: u64, value: u32) {
            let mut cx = Cx::new(h, 0, 0, 0);
            d.write(&mut cx, address, 4, value.into());
            assert!(cx.refusal().is_none(), "{address:#x} {value:#x}");
        }
        fn read(d: &mut dyn Device, h: &mut RecordingHost, address: u64) -> u32 {
            let mut cx = Cx::new(h, 0, 0, 0);
            let value = d.read(&mut cx, address, 4) as u32;
            assert!(cx.refusal().is_none(), "{address:#x}");
            value
        }
        fn finish(d: &mut dyn Device, h: &mut RecordingHost) {
            h.now = d.next_deadline(h.now).expect("a run is due");
            let mut cx = Cx::new(h, 0, 0, 0);
            d.advance(&mut cx);
            assert_eq!(cx.refusal(), None);
        }
        /// A `width` x `height` 4:2:2 stream at STREAM_AT whose luma rises
        /// by 4 per column, with Cb 90 and Cr 170; returns its size.
        fn stream(h: &mut RecordingHost, width: usize, height: usize) -> u32 {
            stream_of(h, width, height, |x, _| x as u8 * 4)
        }
        /// [`stream`] with the luma `luma(x, y)`.
        fn stream_of(
            h: &mut RecordingHost,
            width: usize,
            height: usize,
            luma: impl Fn(usize, usize) -> u8,
        ) -> u32 {
            let source: Vec<u8> = (0..width * height / 2)
                .flat_map(|i| {
                    let (x, y) = (i % (width / 2) * 2, i / (width / 2));
                    [luma(x, y), luma(x + 1, y), 90, 170]
                })
                .collect();
            h.ram_write(SOURCE_AT, &source).unwrap();
            let mut e =
                Encoder::new("xp5-jpeg-encoder", ENCODER, 207, 10, Registers::Wide).unwrap();
            for _ in 0..TABLE_WORDS {
                write(&mut e, h, ENCODER + TABLES, 0x0101_0101);
            }
            write(&mut e, h, ENCODER + FORMAT, PACKED_422);
            write(&mut e, h, ENCODER + SIZE, (height << 16 | width) as u32);
            write(&mut e, h, ENCODER + SOURCE_HIGH, (SOURCE_AT >> 32) as u32);
            write(&mut e, h, ENCODER + SOURCE, SOURCE_AT as u32);
            write(
                &mut e,
                h,
                ENCODER + DESTINATION_HIGH,
                (STREAM_AT >> 32) as u32,
            );
            write(&mut e, h, ENCODER + DESTINATION, STREAM_AT as u32);
            write(&mut e, h, ENCODER + LIMIT, 0x4_0000);
            write(&mut e, h, ENCODER, START);
            finish(&mut e, h);
            read(&mut e, h, ENCODER + STREAM)
        }
        /// The X-T5 4.31 initialisation 0x13c3120 and programmer 0x13c339c,
        /// in their write order, then the start 0x13c3190.
        fn program(d: &mut Decoder, h: &mut RecordingHost, size: u32, scale: u32, limit: u64) {
            program_at(d, h, STREAM_AT, size, scale, limit);
        }
        /// [`program`] with the stream at `stream_at`.
        fn program_at(
            d: &mut Decoder,
            h: &mut RecordingHost,
            stream_at: u64,
            size: u32,
            scale: u32,
            limit: u64,
        ) {
            write(d, h, BASE + D_COMMAND, D_INITIALISE);
            let status = read(d, h, BASE + D_STATUS);
            assert_eq!(status & D_INITIALISED, D_INITIALISED);
            write(d, h, BASE + D_STATUS, status);
            write(d, h, BASE + CONTROL, RESET);
            assert_eq!(read(d, h, BASE + CONTROL) & RESET, 0);
            write(d, h, BASE + D_MASK, NORMAL_MASK);
            write(d, h, BASE + D_SCALE, scale);
            write(d, h, BASE + D_OUTPUT_HIGH, (OUTPUT_AT >> 32) as u32 & 7);
            write(d, h, BASE + D_OUTPUT, OUTPUT_AT as u32);
            write(d, h, BASE + D_LIMIT_HIGH, (limit >> 32) as u32 & 3);
            write(d, h, BASE + D_LIMIT, limit as u32);
            write(d, h, BASE + D_STREAM_HIGH, (stream_at >> 32) as u32 & 7);
            write(d, h, BASE + D_STREAM, stream_at as u32);
            write(d, h, BASE + D_STREAM_SIZE, size);
            write(d, h, BASE + D_FORMAT, 0);
            write(d, h, BASE + D_CROP, 0);
            write(d, h, BASE + D_CROP_X, 0);
            write(d, h, BASE + D_CROP_Y, 0);
            let control = read(d, h, BASE + CONTROL);
            write(d, h, BASE + CONTROL, control | START);
        }

        /// The X100VI 1.31 handler 0x2f0877c: clear the status, continue a run that stopped at
        /// the limit at `next`.
        fn continue_at(d: &mut Decoder, h: &mut RecordingHost, next: u64) {
            let status = read(d, h, BASE + D_STATUS);
            assert_eq!(status, D_FAILED);
            write(d, h, BASE + D_STATUS, status);
            assert!(!h.irq);
            write(d, h, BASE + D_OUTPUT_HIGH, (next >> 32) as u32 & 7);
            write(d, h, BASE + D_OUTPUT, next as u32);
            write(d, h, BASE + D_COMMAND, D_CONTINUE);
        }
        fn end(d: &mut Decoder, h: &mut RecordingHost) -> u64 {
            u64::from(read(d, h, BASE + D_END_HIGH)) << 32 | u64::from(read(d, h, BASE + D_END))
        }

        /// Three parts of eight lines, each of its own brightness, and the picture decoded
        /// at once.
        fn three_parts(h: &mut RecordingHost, d: &mut Decoder) -> (u32, Vec<u8>) {
            let size = stream_of(h, 32, 24, |x, y| (x * 2 + y / 8 * 60) as u8);
            program(d, h, size, 0, 3 * PART);
            finish(d, h);
            assert_eq!(read(d, h, BASE + D_STATUS), DONE);
            let whole = h.bytes(OUTPUT_AT, 3 * PART as usize).unwrap();
            h.ram[(OUTPUT_AT - RAM) as usize..].fill(0xee);
            (size, whole)
        }
        const PART: u64 = 32 * 8 * 2;

        #[test]
        fn a_run_continues_past_its_output_limit() {
            let mut h = host();
            let mut d = Decoder::wide("xp5-jpeg-decoder", BASE, IRQ, 10).unwrap();
            let (size, whole) = three_parts(&mut h, &mut d);
            // The first two parts end to end, the last elsewhere.
            program(&mut d, &mut h, size, 0, PART);
            finish(&mut d, &mut h);
            assert!(h.irq);
            assert_eq!(end(&mut d, &mut h), OUTPUT_AT + PART);
            assert_eq!(h.bytes(OUTPUT_AT + PART, 1).unwrap(), [0xee]);
            continue_at(&mut d, &mut h, OUTPUT_AT + PART);
            finish(&mut d, &mut h);
            assert_eq!(end(&mut d, &mut h), OUTPUT_AT + 2 * PART);
            let elsewhere = OUTPUT_AT + 0x1_0000;
            continue_at(&mut d, &mut h, elsewhere);
            finish(&mut d, &mut h);
            assert_eq!(read(&mut d, &mut h, BASE + D_STATUS), DONE);
            assert_eq!(end(&mut d, &mut h), elsewhere + PART);
            let mut parts = h.bytes(OUTPUT_AT, 2 * PART as usize).unwrap();
            parts.extend(h.bytes(elsewhere, PART as usize).unwrap());
            assert_eq!(parts, whole);
        }

        #[test]
        fn a_snapshot_keeps_the_output_of_a_waiting_run() {
            let mut h = host();
            let wide = || Decoder::wide("xp5-jpeg-decoder", BASE, IRQ, 10).unwrap();
            let mut d = wide();
            let (size, whole) = three_parts(&mut h, &mut d);
            // The last part is half as long: a limit of ten lines leaves four.
            let limit = PART / 8 * 10;
            program(&mut d, &mut h, size, 0, limit);
            finish(&mut d, &mut h);
            let saved = d.checkpoint().unwrap();
            // The stream is gone by the time the restored run goes on.
            h.ram[(STREAM_AT - RAM) as usize..][..size as usize].fill(0);
            d = wide();
            d.restore_checkpoint(&saved).unwrap();
            for part in 1..3 {
                continue_at(&mut d, &mut h, OUTPUT_AT + part * limit);
                finish(&mut d, &mut h);
            }
            assert_eq!(read(&mut d, &mut h, BASE + D_STATUS), DONE);
            assert_eq!(end(&mut d, &mut h), OUTPUT_AT + 3 * PART);
            assert_eq!(h.bytes(OUTPUT_AT, whole.len()).unwrap(), whole);

            // A waiting run without its output, or with one it has already written, is refused.
            let short = vec![0u8; limit as usize].into();
            for blobs in [vec![], vec![short]] {
                let damaged = saved.clone().with_blobs(blobs);
                assert!(wide().validate_checkpoint(&damaged).is_err());
            }
            let mut narrow = Decoder::new("xp5-jpeg-decoder", BASE, IRQ, 10).unwrap();
            assert!(narrow.restore_checkpoint(&saved).is_err());
        }

        #[test]
        fn only_a_waiting_run_continues() {
            let mut h = host();
            let mut d = Decoder::wide("xp5-jpeg-decoder", BASE, IRQ, 10).unwrap();
            let (size, whole) = three_parts(&mut h, &mut d);
            let refuses = |d: &mut Decoder, h: &mut RecordingHost| {
                let mut cx = Cx::new(h, 0, 0, 0);
                d.write(&mut cx, BASE + D_COMMAND, 4, D_CONTINUE.into());
                cx.refusal().is_some()
            };
            assert!(refuses(&mut d, &mut h), "after the end");
            program(&mut d, &mut h, size, 0, PART);
            assert!(refuses(&mut d, &mut h), "before the limit");
            finish(&mut d, &mut h);
            // A new start without a reset begins again.
            let control = read(&mut d, &mut h, BASE + CONTROL);
            write(&mut d, &mut h, BASE + CONTROL, control | START);
            assert!(refuses(&mut d, &mut h), "after a new start");
            h.ram[(OUTPUT_AT - RAM) as usize..].fill(0xee);
            finish(&mut d, &mut h);
            assert_eq!(
                h.bytes(OUTPUT_AT, PART as usize).unwrap(),
                whole[..PART as usize]
            );
            write(&mut d, &mut h, BASE + D_LIMIT, 0);
            assert!(refuses(&mut d, &mut h), "with nothing to write");
            write(&mut d, &mut h, BASE + D_LIMIT, PART as u32);
            write(&mut d, &mut h, BASE + CONTROL, RESET);
            assert!(refuses(&mut d, &mut h), "after a reset");
        }

        #[test]
        fn the_driver_sequence_decodes_above_4_gib_and_interrupts() {
            let mut h = host();
            let size = stream(&mut h, 64, 16);
            let mut d = Decoder::wide("xp5-jpeg-decoder", BASE, IRQ, 10).unwrap();
            program(&mut d, &mut h, size, 0, 64 * 16 * 2);
            finish(&mut d, &mut h);
            assert!(h.irq, "done raises INTID 208");
            assert_eq!(h.irqs.last(), Some(&(IRQ, true)));
            // ISR 0x2c41bb0: read and write back +0x04, then +0x14, then the end.
            let status = read(&mut d, &mut h, BASE + D_STATUS);
            assert_eq!(status, DONE);
            write(&mut d, &mut h, BASE + D_STATUS, status);
            assert!(!h.irq);
            let status_3 = read(&mut d, &mut h, BASE + D_STATUS_3);
            write(&mut d, &mut h, BASE + D_STATUS_3, status_3);
            let end = u64::from(read(&mut d, &mut h, BASE + D_END_HIGH)) << 32
                | u64::from(read(&mut d, &mut h, BASE + D_END));
            assert_eq!(end, OUTPUT_AT + 64 * 16 * 2);
            let out = h.bytes(OUTPUT_AT, 64 * 16 * 2).unwrap();
            for (i, q) in out.chunks(4).enumerate() {
                let x = (i % 32 * 2) as i32;
                assert!((i32::from(q[0]) - x * 4).abs() <= 3, "{i} {q:?}");
                assert!((i32::from(q[1]) - (x + 1) * 4).abs() <= 3, "{i} {q:?}");
                assert!((i32::from(q[2]) - 90).abs() <= 3 && (i32::from(q[3]) - 170).abs() <= 3);
            }
            // The checkpoint keeps the end and the status.
            let saved = d.save();
            let mut other = Decoder::wide("xp5-jpeg-decoder", BASE, IRQ, 10).unwrap();
            other.restore(&saved).unwrap();
            assert_eq!(read(&mut other, &mut h, BASE + D_END_HIGH), 1);
            assert!(
                Decoder::new("decoder", BASE, IRQ, 10)
                    .unwrap()
                    .restore(&saved)
                    .is_err()
            );
        }

        #[test]
        fn a_scaled_run_uses_the_callers_pitch_and_repeats_the_last_column() {
            // 40x16 at 1/2: lines of round_up(40, 16) >> 1 = 24 pixels, 20 of picture.
            let mut h = host();
            let size = stream(&mut h, 40, 16);
            let mut d = Decoder::wide("xp5-jpeg-decoder", BASE, IRQ, 10).unwrap();
            program(&mut d, &mut h, size, 1, 48 * 16 * 2);
            finish(&mut d, &mut h);
            assert_eq!(read(&mut d, &mut h, BASE + D_STATUS), DONE);
            assert_eq!(
                read(&mut d, &mut h, BASE + D_END),
                (OUTPUT_AT + 24 * 2 * 8) as u32
            );
            let out = h.bytes(OUTPUT_AT, 24 * 2 * 8).unwrap();
            for line in out.chunks(48) {
                let luma: Vec<i32> = line
                    .chunks(4)
                    .flat_map(|q| [q[0], q[1]])
                    .map(i32::from)
                    .collect();
                for (x, &y) in luma.iter().enumerate().take(20) {
                    assert!((y - (x as i32 * 8 + 2)).abs() <= 3, "{x} {luma:?}");
                }
                assert!(luma[20..].iter().all(|&y| y == luma[19]), "{luma:?}");
            }
        }

        #[test]
        fn the_mask_holds_the_interrupt_and_a_short_limit_stops_the_run() {
            let mut h = host();
            let size = stream(&mut h, 32, 16);
            let mut d = Decoder::wide("xp5-jpeg-decoder", BASE, IRQ, 10).unwrap();
            program(&mut d, &mut h, size, 0, 16);
            write(&mut d, &mut h, BASE + D_MASK, NORMAL_MASK | DONE | D_FAILED);
            finish(&mut d, &mut h);
            assert_eq!(read(&mut d, &mut h, BASE + D_STATUS), D_FAILED);
            assert!(!h.irq);
            write(&mut d, &mut h, BASE + D_MASK, NORMAL_MASK);
            assert!(h.irq);
            // Reset cancels and clears.
            write(&mut d, &mut h, BASE + CONTROL, RESET);
            assert_eq!(read(&mut d, &mut h, BASE + D_STATUS), 0);
            assert!(!h.irq);
        }

        /// The 160 MP pixel-shift merge: 15,456 x 10,304 (a multiple of the
        /// 16 x 8 MCU in both directions).
        const MERGE_W: usize = 15_456;
        const MERGE_H: usize = 10_304;
        /// MCUs per restart interval: 23 intervals per MCU row of 966.
        const INTERVAL: usize = 42;
        /// Picture columns per restart interval.
        const CELL_W: usize = INTERVAL * 16;
        /// Flat Y, Cb, Cr per palette entry.
        const PALETTE: [[u8; 3]; 4] = [
            [30, 100, 160],
            [90, 160, 100],
            [150, 60, 200],
            [220, 200, 60],
        ];
        /// The palette entry of the picture pixel (`x`, `y`): one per restart
        /// interval, `CELL_W` x 8 pixels, shifted by one per MCU row.
        fn merge_colour(x: usize, y: usize) -> [u8; 3] {
            PALETTE[(x / CELL_W + y / 8) % PALETTE.len()]
        }
        /// A baseline 4:2:2 stream of the whole merge, built without
        /// encoding 1.2 M MCUs: every restart interval resets the DC
        /// predictors, so an interval's entropy-coded bytes do not depend on
        /// its place, and the stream is the header of a small encode with the
        /// merge's size and interval, then one coded flat interval per
        /// palette entry, repeated in picture order between restart markers.
        fn merge_stream() -> Vec<u8> {
            let mut codec = Codec::default();
            codec.tables(&[2; 128]).unwrap();
            let mut header = Vec::new();
            let mut intervals = Vec::new();
            for [y, cb, cr] in PALETTE {
                let source: Vec<u8> = (0..CELL_W * 8 / 2).flat_map(|_| [y, y, cb, cr]).collect();
                let mut coded = Vec::new();
                codec
                    .encode(&source, CELL_W, 8, 0, &mut coded, 1 << 16)
                    .unwrap();
                // Walk the marker segments DHT, DQT, DRI, SOF0 to the end of SOS.
                let mut at = 0;
                loop {
                    assert_eq!(coded[at], 0xff);
                    let length = usize::from(u16::from_be_bytes([coded[at + 2], coded[at + 3]]));
                    at += 2 + length;
                    if coded[at - length - 1] == 0xda {
                        break;
                    }
                }
                assert_eq!(&coded[coded.len() - 2..], &[0xff, 0xd9]);
                header = coded[..at].to_vec();
                intervals.push(coded[at..coded.len() - 2].to_vec());
            }
            // DRI and SOF0 of the merge.
            let segment = |header: &[u8], marker: u8| {
                header.windows(2).position(|w| w == [0xff, marker]).unwrap()
            };
            let dri = segment(&header, 0xdd);
            header[dri + 4..dri + 6].copy_from_slice(&(INTERVAL as u16).to_be_bytes());
            let sof = segment(&header, 0xc0);
            header[sof + 5..sof + 7].copy_from_slice(&(MERGE_H as u16).to_be_bytes());
            header[sof + 7..sof + 9].copy_from_slice(&(MERGE_W as u16).to_be_bytes());
            let mut stream = vec![0xff, 0xd8];
            stream.extend_from_slice(&header);
            let per_row = MERGE_W / CELL_W;
            for n in 0..per_row * (MERGE_H / 8) {
                if n != 0 {
                    stream.extend_from_slice(&[0xff, 0xd0 + ((n - 1) % 8) as u8]);
                }
                let colour = merge_colour(n % per_row * CELL_W, n / per_row * 8);
                let entry = PALETTE.iter().position(|&p| p == colour).unwrap();
                stream.extend_from_slice(&intervals[entry]);
            }
            stream.extend_from_slice(&[0xff, 0xd9]);
            stream
        }

        /// Playback of a 160 MP pixel-shift merge (a 15,456 x 10,304 JPEG):
        /// the whole picture at 1/2 (7,728 x 5,152), and a 1:1 window of
        /// 7,728 x 1,888 for zoom. Both decodes are observed on the X-E5.
        #[test]
        fn a_160_mp_merge_decodes_at_half_size_and_as_a_full_size_window() {
            let stream = merge_stream();
            // (scale, origin of the window, its size).
            let whole = (1u32, (0, 0), (MERGE_W, MERGE_H));
            let window = (0u32, (4_001, 3_001), (7_728, 1_888));
            for (scale, (x0, y0), (cw, ch)) in [whole, window] {
                let (w, h) = (cw >> scale, ch >> scale);
                let bytes = w * h * 2;
                // The stream lies above the output.
                let stream_at = OUTPUT_AT + bytes as u64;
                let mut host = RecordingHost {
                    ram: vec![0; (stream_at - RAM) as usize + stream.len()],
                    ram_base: RAM,
                    ..RecordingHost::default()
                };
                host.ram_write(stream_at, &stream).unwrap();
                let mut d = Decoder::wide("xp5-jpeg-decoder", BASE, IRQ, 10).unwrap();
                let size = stream.len() as u32;
                program_at(&mut d, &mut host, stream_at, size, scale, bytes as u64);
                if (cw, ch) != (MERGE_W, MERGE_H) {
                    let (x1, y1) = (x0 + cw - 1, y0 + ch - 1);
                    write(&mut d, &mut host, BASE + D_CROP, 1);
                    write(&mut d, &mut host, BASE + D_CROP_X, (x1 << 16 | x0) as u32);
                    write(&mut d, &mut host, BASE + D_CROP_Y, (y1 << 16 | y0) as u32);
                }
                finish(&mut d, &mut host);
                let case = format!("1/{} {cw}x{ch} at ({x0}, {y0})", 1 << scale);
                assert_eq!(read(&mut d, &mut host, BASE + D_STATUS), DONE, "{case}");
                let end = u64::from(read(&mut d, &mut host, BASE + D_END_HIGH)) << 32
                    | u64::from(read(&mut d, &mut host, BASE + D_END));
                assert_eq!(end, OUTPUT_AT + bytes as u64, "{case}");
                let at = (OUTPUT_AT - RAM) as usize;
                let out = &host.ram[at..at + bytes];
                for (n, q) in out.as_chunks::<4>().0.iter().enumerate() {
                    let x = x0 + ((n * 2 % w) << scale);
                    let y = y0 + ((n * 2 / w) << scale);
                    let [luma, cb, cr] = merge_colour(x, y);
                    // Next to a cell's left or right side the decoder's
                    // chroma upsampling, and the pairing of two output
                    // pixels, blend the neighbouring cell in: there chroma
                    // lies between the two cells' values.
                    let span = 2 << scale;
                    let side = if x % CELL_W < span {
                        x.checked_sub(span)
                    } else if CELL_W - x % CELL_W <= span {
                        Some(x + span).filter(|&x| x < MERGE_W)
                    } else {
                        None
                    };
                    let [_, cb2, cr2] = side.map_or([luma, cb, cr], |x| merge_colour(x, y));
                    let near = |v: u8, a: u8, b: u8| {
                        let (v, a, b) = (i32::from(v), i32::from(a), i32::from(b));
                        a.min(b) - 2 <= v && v <= a.max(b) + 2
                    };
                    let [luma2, ..] = merge_colour(x + (1 << scale), y);
                    let ok = q[0].abs_diff(luma) <= 2
                        && q[1].abs_diff(luma2) <= 2
                        && near(q[2], cb, cb2)
                        && near(q[3], cr, cr2);
                    assert!(
                        ok,
                        "{case}: ({x}, {y}) {q:?}, want {luma} {luma2} {cb} {cr}"
                    );
                }
            }
        }

        /// What a crop at `x0`, `y0` of `cw` x `ch` picture pixels, scaled by
        /// 1/2^`shift`, packs to, computed sample by sample from the decoded
        /// picture: every output pixel is the rounded mean of its `step` x
        /// `step` source block, a line holds the contract's padded pixel
        /// count (the wide contract repeats the last picture pixel there,
        /// the narrow one leaves zeros), and each pair of pixels shares the
        /// rounded mean of its chroma.
        fn packed_reference(
            ycc: &[u8],
            width: usize,
            (x0, y0, cw, ch): (usize, usize, usize, usize),
            shift: u32,
            wide: bool,
        ) -> Vec<u8> {
            let step = 1usize << shift;
            let (w, h) = (cw >> shift, ch >> shift);
            let line = if wide {
                cw.next_multiple_of(16) >> shift
            } else {
                w.next_multiple_of(16)
            };
            let stride = line.next_multiple_of(2) * 2;
            let filled = if wide { line.next_multiple_of(2) } else { w };
            let n = (step * step) as u32;
            let mut out = vec![0u8; stride * h];
            for y in 0..h {
                let pixel = |x: usize| -> [u8; 3] {
                    let x = x.min(w - 1);
                    let mut sum = [0u32; 3];
                    for sy in 0..step {
                        for sx in 0..step {
                            let at = ((y0 + y * step + sy) * width + x0 + x * step + sx) * 3;
                            for (c, s) in sum.iter_mut().enumerate() {
                                *s += u32::from(ycc[at + c]);
                            }
                        }
                    }
                    sum.map(|v| ((v + n / 2) / n) as u8)
                };
                for x in 0..filled {
                    out[y * stride + x / 2 * 4 + x % 2] = pixel(x)[0];
                }
                for first in (0..filled).step_by(2) {
                    let pair: Vec<[u8; 3]> = (first..filled.min(first + 2)).map(pixel).collect();
                    let count = pair.len() as u32;
                    for c in 1..3 {
                        let sum: u32 = pair.iter().map(|p| u32::from(p[c])).sum();
                        out[y * stride + first / 2 * 4 + c + 1] = ((sum + count / 2) / count) as u8;
                    }
                }
            }
            out
        }

        /// Crops whose output width is odd at 1/4 and 1/8 (7, 13 and 1
        /// pixels, from aligned and odd origins and widths that are not a
        /// multiple of the scale), under both register contracts: every
        /// output byte, padding included, equals [`packed_reference`] of the
        /// same decoded picture.
        #[test]
        fn odd_output_widths_at_quarter_and_eighth_scale_pack_like_the_reference() {
            const W: usize = 128;
            const H: usize = 64;
            // Every sample differs from its neighbours, so a pixel taken
            // from the wrong column or block shows.
            let source: Vec<u8> = (0..W * H / 2)
                .flat_map(|i| {
                    let (x, y) = (i % (W / 2) * 2, i / (W / 2));
                    let luma = |x: usize| ((x * 37 + y * 11 + x * y) % 256) as u8;
                    [
                        luma(x),
                        luma(x + 1),
                        ((x * 13 + y * 29) % 256) as u8,
                        ((x * 7 + y * 53 + 100) % 256) as u8,
                    ]
                })
                .collect();
            let mut codec = Codec::default();
            codec.tables(&[1; 128]).unwrap();
            let mut body = Vec::new();
            codec.encode(&source, W, H, 0, &mut body, 1 << 18).unwrap();
            let mut stream = vec![0xff, 0xd8];
            stream.extend_from_slice(&body);
            let (ycc, width, height) = decode(&stream, MAX_SIDE, MAX_SIDE).unwrap();
            assert_eq!((width, height), (W, H));
            // (scale, (x0, y0, width, height) of the crop): output widths
            // 7, 13, 1, 7 and 7 at 1/4, and the same at 1/8.
            let cases = [
                (2, (0, 0, 28, 16)),
                (2, (16, 8, 52, 20)),
                (2, (5, 3, 4, 9)),
                (2, (3, 1, 31, 27)),
                (2, (97, 37, 30, 27)),
                (3, (0, 0, 56, 16)),
                (3, (8, 8, 104, 24)),
                (3, (7, 5, 8, 8)),
                (3, (5, 3, 61, 33)),
                (3, (69, 31, 59, 33)),
            ];
            for wide in [false, true] {
                for (shift, crop) in cases {
                    let (x0, y0, cw, ch) = crop;
                    assert_eq!((cw >> shift) % 2, 1, "{crop:?}");
                    let want = packed_reference(&ycc, width, crop, shift, wide);
                    // The wide decoder reaches above 4 GiB; the narrow one
                    // has 32-bit addresses.
                    let ram = if wide { RAM } else { 0x1000_0000 };
                    let (stream_at, output_at) = (ram + 0x1000, ram + 0x4_0000);
                    let mut h = RecordingHost {
                        ram: vec![0; 1 << 19],
                        ram_base: ram,
                        ..RecordingHost::default()
                    };
                    h.ram_write(stream_at, &stream).unwrap();
                    let mut d = if wide {
                        Decoder::wide("xp5-jpeg-decoder", BASE, IRQ, 10)
                    } else {
                        Decoder::new("jpeg-decoder", BASE, IRQ, 10)
                    }
                    .unwrap();
                    write(&mut d, &mut h, BASE + D_COMMAND, D_INITIALISE);
                    write(&mut d, &mut h, BASE + D_STATUS, D_INITIALISED);
                    if wide {
                        write(&mut d, &mut h, BASE + D_MASK, NORMAL_MASK);
                        write(
                            &mut d,
                            &mut h,
                            BASE + D_OUTPUT_HIGH,
                            (output_at >> 32) as u32,
                        );
                        write(
                            &mut d,
                            &mut h,
                            BASE + D_STREAM_HIGH,
                            (stream_at >> 32) as u32,
                        );
                    }
                    write(&mut d, &mut h, BASE + D_SCALE, shift);
                    write(&mut d, &mut h, BASE + D_OUTPUT, output_at as u32);
                    write(&mut d, &mut h, BASE + D_LIMIT, want.len() as u32);
                    write(&mut d, &mut h, BASE + D_STREAM, stream_at as u32);
                    write(&mut d, &mut h, BASE + D_STREAM_SIZE, stream.len() as u32);
                    write(&mut d, &mut h, BASE + D_CROP, 1);
                    let (x1, y1) = (x0 + cw - 1, y0 + ch - 1);
                    write(&mut d, &mut h, BASE + D_CROP_X, (x1 << 16 | x0) as u32);
                    write(&mut d, &mut h, BASE + D_CROP_Y, (y1 << 16 | y0) as u32);
                    write(&mut d, &mut h, BASE + CONTROL, START);
                    finish(&mut d, &mut h);
                    let case = format!(
                        "{} 1/{} {cw}x{ch} at ({x0}, {y0})",
                        if wide { "wide" } else { "narrow" },
                        1 << shift
                    );
                    assert_eq!(read(&mut d, &mut h, BASE + D_STATUS), DONE, "{case}");
                    let end = u64::from(read(&mut d, &mut h, BASE + D_END));
                    assert_eq!(end, output_at as u32 as u64 + want.len() as u64, "{case}");
                    let got = h.bytes(output_at, want.len()).unwrap();
                    if let Some(at) = (0..want.len()).find(|&i| got[i] != want[i]) {
                        panic!(
                            "{case}: byte {at} is {}, want {} (got {:?}, want {:?})",
                            got[at],
                            want[at],
                            &got[at & !3..(at & !3) + 4],
                            &want[at & !3..(at & !3) + 4]
                        );
                    }
                }
            }
        }

        #[test]
        fn unmodeled_formats_and_commands_are_refused() {
            let mut h = host();
            let size = stream(&mut h, 32, 16);
            let mut d = Decoder::wide("xp5-jpeg-decoder", BASE, IRQ, 10).unwrap();
            program(&mut d, &mut h, size, 0, 0x1000);
            write(&mut d, &mut h, BASE + D_FORMAT, 1);
            h.now = d.next_deadline(h.now).unwrap();
            let mut cx = Cx::new(&mut h, 0, 0, 0);
            d.advance(&mut cx);
            assert!(cx.refusal().is_some_and(|r| r.contains("+0x11c")));
            let mut cx = Cx::new(&mut h, 0, 0, 0);
            d.write(&mut cx, BASE + D_COMMAND, 4, 4);
            assert!(cx.refusal().is_some());
        }
    }
}
