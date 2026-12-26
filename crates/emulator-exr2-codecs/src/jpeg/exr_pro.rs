//! EXR JPEG codec (X-Pro1 3.82, original X100 2.11) at one register page and
//! its two DMA channels at another.
//!
//! Codec page: quantization tables at +0x400 (luma), +0x500 and +0x600
//! (chroma) as 64 words in natural order, Huffman tables at +0x800/+0x880
//! (luma DC/AC) and +0xc00/+0xc80 (chroma DC/AC) as one word per byte (16
//! counts, then values), the restart interval in +0x14/+0x18, the height in
//! +0x1c/+0x20 and the width in +0x24/+0x28 (high byte, low byte). Setting
//! +0x6c bit 7 starts the codec, +0x6c bit 2 resets, +0x6c bit 8 reads busy.
//! +0x00 bit 3 selects a decode; in an encode, +0x6c bit 0 selects a measuring
//! pass, which reports the stream size and writes no stream. The X100 measures
//! a quarter of a large picture: its source program skips every other block
//! and block row, and the codec's size is that of the blocks read.
//! The stream size reads as +0x2c << 16 | +0x30 << 8 | +0x34 and +0x40 bits
//! 0..3 as the error code (0, none).
//!
//! DMA page, channel n at +0x80 n: +0x04 bit 0 arms the channel (reads clear),
//! +0x08 bit 0 is its completion (write 1 to +0x0c acknowledges), +0x10 bits
//! 0..1 read idle and bit 2 reports a stop at the transfer limit, +0x20 bits
//! 12..13 are the mode (1 linear, 2 blocks) and bits 20..22 the size n of a
//! block's line, 4 << n bytes, +0x24 the address and +0x28 the
//! byte count, which reads back as the bytes still to move once the channel
//! has run. Channel 0 reads the packed 4:2:2 source (Y0 Y1 Cb Cr) in blocks:
//! +0x2c + 1 lines of a block, +0x30 + 1 blocks a row, +0x34 the gap after a
//! line, +0x38 the step after a block and +0x3c the step after a row (28-bit
//! signed). Channel 1 writes the stream linearly to its address, bounded by
//! its count. A decode reverses the roles: channel 0 reads the whole file
//! linearly from SOI and channel 1 writes the packed picture in blocks.
//!
//! An encode emits SOI, then the shared baseline kernel's DHT..EOI. The
//! uploaded Huffman tables must be T.81 Annex K's and both chroma quantization
//! tables equal; other configurations refuse. When the stream exceeds channel
//! 1's count the codec stops: channel 1 completes with bit 2 of its +0x10
//! set, its count reads 0, the codec reports the bytes written and channel 0
//! reports the input left in proportion to the stream not written (declared;
//! the hardware's stopping point is not measured). Timing is declared.
//!
//! A decode needs the complete stream in channel 0's count and a picture of
//! the size channel 1's program writes; it completes both channels and then
//! the codec. A stream the shared decoder rejects refuses, because the error
//! codes in +0x40 are not known. Each packed chroma sample is the mean of the
//! two samples the shared decoder returns for its pixel pair.
use fujimod_emulator_devices::exr2::irq_routes::Irq;
use fujimod_emulator_devices::{Cx, Device};
use fujimod_emulator_image_codecs::jpeg::tables::{
    AC_CHROMA_BITS, AC_CHROMA_VALUES, AC_LUMA_BITS, AC_LUMA_VALUES, DC_CHROMA_BITS,
    DC_CHROMA_VALUES, DC_LUMA_BITS, DC_LUMA_VALUES, ZIGZAG,
};
use fujimod_emulator_image_codecs::jpeg::{Codec, OUTPUT_OVERFLOW, decode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const PAGE: u64 = 0x1000;
const CHANNEL: u32 = 0x80;
/// The codec configuration words the still path writes; others refuse.
const SAMPLING: u32 = 0x24;
const SCAN: u32 = 0x3c;
/// The +0x38 word every observed decode writes; others refuse.
const DECODE_SCAN: u32 = 0x60;
/// Bytes a decode's count may run past the end of its image (declared).
const MAX_PADDING: usize = 1024;
/// +0x00: the codec runs a decode.
const DECODE: u32 = 1 << 3;
/// +0x6c: an encode only measures its stream.
const MEASURE: u32 = 1;
const MAX_STREAM: usize = 64 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Options {
    pub codec_base: u64,
    pub dma_base: u64,
    pub codec_irq: Irq,
    pub dma_irq: Irq,
    /// Ticks from a start to its completion (declared, not measured).
    pub completion_ticks: u64,
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct State {
    codec: BTreeMap<u32, u32>,
    dma: BTreeMap<u32, u32>,
    /// Bytes still to move per channel, once the channel has run.
    remaining: [Option<u32>; 2],
    /// Due tick of the running operation.
    pending: Option<u64>,
    encodes: u64,
    measures: u64,
    decodes: u64,
    overflows: u64,
}

pub struct ExrProJpeg {
    options: Options,
    state: State,
}

/// A channel's block program: how a packed 4:2:2 raster lies in memory.
struct Blocks {
    address: i64,
    total: usize,
    lines: usize,
    blocks: usize,
    /// Bytes of one line of a block.
    width: usize,
    gap: i64,
    step: i64,
    row_step: i64,
}

impl Blocks {
    /// Bytes of one picture line.
    fn stride(&self) -> usize {
        self.width * self.blocks
    }

    fn height(&self) -> usize {
        self.total / self.stride()
    }

    /// Visits every block line in transfer order as its memory address and
    /// its offset in the contiguous raster.
    fn visit(&self, mut line: impl FnMut(u64, usize) -> Result<(), String>) -> Result<(), String> {
        let mut at = self.address;
        for row in 0..self.height() / self.lines {
            for block in 0..self.blocks {
                for l in 0..self.lines {
                    let memory = u64::try_from(at)
                        .map_err(|_| "EXR Pro JPEG block address underflows".to_string())?;
                    line(
                        memory,
                        (row * self.lines + l) * self.stride() + block * self.width,
                    )?;
                    at += self.width as i64;
                    if l + 1 < self.lines {
                        at += self.gap;
                    }
                }
                at += if block + 1 < self.blocks {
                    self.step
                } else {
                    self.row_step
                };
            }
        }
        Ok(())
    }
}

enum Page {
    Codec(u32),
    Dma(u32),
}

fn signed28(value: u32) -> i64 {
    let v = i64::from(value & 0x0fff_fff8);
    if v & 0x0800_0000 != 0 {
        v - 0x1000_0000
    } else {
        v
    }
}

impl ExrProJpeg {
    pub fn new(options: Options) -> Result<Self, String> {
        if options.completion_ticks == 0
            || options.codec_base & (PAGE - 1) != 0
            || options.dma_base & (PAGE - 1) != 0
            || options.codec_base == options.dma_base
        {
            return Err("EXR Pro JPEG requires two distinct pages and a positive delay".into());
        }
        Ok(Self {
            options,
            state: State::default(),
        })
    }

    fn page(&self, address: u64) -> Option<Page> {
        if let Some(o) = address
            .checked_sub(self.options.codec_base)
            .filter(|&o| o < PAGE)
        {
            return Some(Page::Codec((o & !3) as u32));
        }
        address
            .checked_sub(self.options.dma_base)
            .filter(|&o| o < PAGE)
            .map(|o| Page::Dma((o & !3) as u32))
    }

    fn codec(&self, offset: u32) -> u32 {
        self.state.codec.get(&offset).copied().unwrap_or(0)
    }

    fn dma(&self, channel: u32, offset: u32) -> u32 {
        self.state
            .dma
            .get(&(channel * CHANNEL + offset))
            .copied()
            .unwrap_or(0)
    }

    fn pair(&self, high: u32, low: u32) -> usize {
        ((self.codec(high) & 0xff) << 8 | self.codec(low) & 0xff) as usize
    }

    fn table(&self, base: u32, count: usize) -> Vec<u8> {
        (0..count as u32)
            .map(|i| self.codec(base + 4 * i) as u8)
            .collect()
    }

    /// Quantization tables in the shared kernel's zigzag upload order.
    fn quantizers(&self) -> Result<Vec<u8>, String> {
        let luma = self.table(0x400, 64);
        let chroma = self.table(0x500, 64);
        if self.table(0x600, 64) != chroma {
            return Err("EXR Pro JPEG models one chroma quantization table".into());
        }
        let mut fifo = vec![0; 128];
        for i in 0..64 {
            fifo[i] = luma[ZIGZAG[i]];
            fifo[64 + i] = chroma[ZIGZAG[i]];
        }
        Ok(fifo)
    }

    fn check_huffman(&self) -> Result<(), String> {
        for (base, bits, values) in [
            (0x800, &DC_LUMA_BITS, DC_LUMA_VALUES.as_slice()),
            (0x880, &AC_LUMA_BITS, AC_LUMA_VALUES.as_slice()),
            (0xc00, &DC_CHROMA_BITS, DC_CHROMA_VALUES.as_slice()),
            (0xc80, &AC_CHROMA_BITS, AC_CHROMA_VALUES.as_slice()),
        ] {
            let uploaded = self.table(base, 16 + values.len());
            if uploaded[..16] != bits[..] || uploaded[16..] != *values {
                return Err(format!(
                    "EXR Pro JPEG Huffman table at +{base:#x} is not T.81 Annex K's"
                ));
            }
        }
        Ok(())
    }

    /// Refuses a channel that is not armed in `mode` (1 linear, 2 blocks).
    fn armed(&self, channel: u32, mode: u32, refusal: &str) -> Result<(), String> {
        let config = self.dma(channel, 0x20);
        if config >> 31 == 0 || config >> 12 & 3 != mode || self.dma(channel, 0x04) & 1 == 0 {
            return Err(refusal.into());
        }
        Ok(())
    }

    fn linear(&self, channel: u32) -> (u64, usize) {
        (
            u64::from(self.dma(channel, 0x24) & 0x0fff_fff8),
            (self.dma(channel, 0x28) & 0x0fff_fff8) as usize,
        )
    }

    fn blocks(&self, channel: u32) -> Result<Blocks, String> {
        let (address, total) = self.linear(channel);
        let lines = i64::from(self.dma(channel, 0x2c) & 0x1fff) + 1;
        let blocks = (self.dma(channel, 0x30) & 0xfff) as usize + 1;
        let gap = signed28(self.dma(channel, 0x34));
        // The two sizes seen: 3 (32 bytes, X100) and 4 (64 bytes, X-Pro1).
        let size = self.dma(channel, 0x20) >> 20 & 7;
        let width = 4 << size;
        if !matches!(size, 3 | 4) || self.dma(channel, 0x2c) >> 16 & 0xfff != 0 || lines < 2 {
            return Err("EXR Pro JPEG block program is outside the modeled law".into());
        }
        if total == 0 || !total.is_multiple_of(width * blocks * lines as usize) {
            return Err("EXR Pro JPEG block count is not whole block rows".into());
        }
        Ok(Blocks {
            address: address as i64,
            total,
            lines: lines as usize,
            blocks,
            width,
            gap,
            step: signed28(self.dma(channel, 0x38)),
            row_step: signed28(self.dma(channel, 0x3c)),
        })
    }

    /// The packed 4:2:2 raster channel 0's block program reads, with its
    /// width in pixels and height in lines.
    fn source(&self, cx: &Cx<'_>) -> Result<(Vec<u8>, usize, usize), String> {
        self.armed(
            0,
            2,
            "EXR Pro JPEG source channel is not an armed block transfer",
        )?;
        let blocks = self.blocks(0)?;
        let mut raster = vec![0; blocks.total];
        blocks.visit(|memory, at| cx.ram_read(memory, &mut raster[at..at + blocks.width]))?;
        Ok((raster, blocks.stride() / 2, blocks.height()))
    }

    fn decode(&mut self, cx: &mut Cx<'_>) -> Result<(), String> {
        if self.codec(0) & 1 == 0 || self.codec(0x38) != DECODE_SCAN || self.codec(0x48) != 0 {
            return Err("EXR Pro JPEG decode configuration is not a known one".into());
        }
        self.armed(
            0,
            1,
            "EXR Pro JPEG stream channel is not an armed linear transfer",
        )?;
        self.armed(
            1,
            2,
            "EXR Pro JPEG picture channel is not an armed block transfer",
        )?;
        let (address, count) = self.linear(0);
        if count > MAX_STREAM {
            return Err("EXR Pro JPEG stream exceeds the modeled bound".into());
        }
        let mut stream = vec![0; count];
        cx.ram_read(address, &mut stream)?;
        // The count is rounded up past the end of the image. An earlier end
        // marker can belong to an Exif thumbnail, so only the tail counts.
        let tail = &stream[count.saturating_sub(MAX_PADDING)..];
        if !tail.windows(2).any(|w| w == [0xff, 0xd9]) {
            return Err("EXR Pro JPEG models only a complete stream in one transfer".into());
        }
        let blocks = self.blocks(1)?;
        let (width, height) = (blocks.stride() / 2, blocks.height());
        let (samples, decoded_width, decoded_height) = decode(&stream, width, height)?;
        if (decoded_width, decoded_height) != (width, height) {
            return Err(format!(
                "EXR Pro JPEG picture {decoded_width}x{decoded_height} differs from the output's {width}x{height}"
            ));
        }
        let mut raster = Vec::with_capacity(blocks.total);
        for pair in samples.as_chunks::<6>().0 {
            let mean = |a: u8, b: u8| (u16::from(a) + u16::from(b)).div_ceil(2) as u8;
            raster.extend_from_slice(&[
                pair[0],
                pair[3],
                mean(pair[1], pair[4]),
                mean(pair[2], pair[5]),
            ]);
        }
        blocks.visit(|memory, at| cx.ram_write(memory, &raster[at..at + blocks.width]))?;
        self.state.decodes += 1;
        self.state.remaining = [Some(0); 2];
        for channel in 0..2 {
            *self.state.dma.entry(channel * CHANNEL + 0x08).or_insert(0) |= 1;
        }
        self.options.dma_irq.raise(cx)?;
        self.options.codec_irq.raise(cx)
    }

    fn report_size(&mut self, size: usize) {
        for (offset, shift) in [(0x2c, 16), (0x30, 8), (0x34, 0)] {
            self.state
                .codec
                .insert(offset, (size >> shift) as u32 & 0xff);
        }
    }

    fn encode(&mut self, cx: &mut Cx<'_>) -> Result<(), String> {
        if self.codec(0) & 1 == 0 || self.codec(0x0c) != SAMPLING || self.codec(0x10) != SCAN {
            return Err("EXR Pro JPEG configuration is outside the still path's".into());
        }
        let measure = self.codec(0x6c) & MEASURE != 0;
        if !measure {
            self.armed(
                1,
                1,
                "EXR Pro JPEG output channel is not an armed linear transfer",
            )?;
        }
        let (destination, capacity) = self.linear(1);
        let (width, height) = (self.pair(0x24, 0x28), self.pair(0x1c, 0x20));
        let restart = self.pair(0x14, 0x18) as u16;
        let (source, source_width, source_height) = self.source(cx)?;
        if (source_width, source_height) != (width, height) {
            return Err(format!(
                "EXR Pro JPEG source {source_width}x{source_height} differs from the codec's {width}x{height}"
            ));
        }
        self.check_huffman()?;
        let mut codec = Codec::default();
        codec.tables(&self.quantizers()?)?;
        let mut body = Vec::new();
        let bound = (source.len() * 2 + 4096).min(MAX_STREAM - 2);
        codec.encode(&source, width, height, restart, &mut body, bound)?;
        let mut stream = Vec::with_capacity(body.len() + 2);
        stream.extend_from_slice(&[0xff, 0xd8]);
        stream.extend_from_slice(&body);
        if measure {
            self.report_size(stream.len());
            self.state.measures += 1;
            self.state.remaining[0] = Some(0);
            *self.state.dma.entry(0x08).or_insert(0) |= 1;
            self.options.dma_irq.raise(cx)?;
            return self.options.codec_irq.raise(cx);
        }
        let written = stream.len().min(capacity);
        cx.ram_write(destination, &stream[..written])?;
        self.report_size(written);
        self.state.encodes += 1;
        if written < stream.len() {
            // Stopped at the output limit: the input consumed is taken in
            // proportion to the stream written.
            let consumed = (source.len() as u128 * written as u128 / stream.len() as u128) as usize;
            self.state.overflows += 1;
            self.state.remaining = [Some((source.len() - consumed) as u32 & !7), Some(0)];
            *self.state.dma.entry(CHANNEL + 0x10).or_insert(0) |= 4;
            *self.state.dma.entry(CHANNEL + 0x08).or_insert(0) |= 1;
            return self.options.dma_irq.raise(cx);
        }
        self.state.remaining = [Some(0), Some((capacity - written) as u32)];
        *self.state.dma.entry(0x08).or_insert(0) |= 1;
        self.options.dma_irq.raise(cx)?;
        self.options.codec_irq.raise(cx)
    }
}

impl Device for ExrProJpeg {
    fujimod_emulator_devices::checkpoint_fields!(state: State);

    fn fingerprint(&self) -> Result<Value, String> {
        Ok(self.save())
    }

    fn name(&self) -> &'static str {
        "exr-pro-jpeg"
    }

    fn read(&mut self, cx: &mut Cx<'_>, address: u64, size: u8) -> u64 {
        let word = match self.page(address) {
            None => {
                cx.unmodeled();
                return 0;
            }
            Some(Page::Codec(0x6c)) => {
                self.codec(0x6c) & !0x100 | u32::from(self.state.pending.is_some()) << 8
            }
            Some(Page::Codec(0x40)) => self.codec(0x40) & !0xf,
            Some(Page::Codec(offset)) => self.codec(offset),
            Some(Page::Dma(offset)) => {
                let (channel, field) = (offset / CHANNEL, offset % CHANNEL);
                let retained = self.state.dma.get(&offset).copied().unwrap_or(0);
                match (channel, field) {
                    (0 | 1, 0x04) => retained & !1,
                    (0 | 1, 0x10) => retained & !3,
                    (0 | 1, 0x28) => self.state.remaining[channel as usize].unwrap_or(retained),
                    _ => retained,
                }
            }
        };
        let shift = (address & 3) * 8;
        let mask = if size >= 4 {
            u64::from(u32::MAX)
        } else {
            (1u64 << (u64::from(size) * 8)) - 1
        };
        (u64::from(word) >> shift) & mask
    }

    fn write(&mut self, cx: &mut Cx<'_>, address: u64, size: u8, value: u64) {
        let Some(page) = self.page(address) else {
            cx.unmodeled();
            return;
        };
        let shift = (address & 3) * 8;
        let mask = if size >= 4 {
            u64::from(u32::MAX)
        } else {
            ((1u64 << (u64::from(size) * 8)) - 1) << shift
        };
        let merge = |old: u32| ((u64::from(old) & !mask) | ((value << shift) & mask)) as u32;
        match page {
            Page::Codec(offset) => {
                let old = self.codec(offset);
                let new = merge(old);
                self.state.codec.insert(offset, new);
                if offset == 0x6c {
                    if new & 4 != 0 {
                        self.state.pending = None;
                    } else if new & 0x80 != 0 && old & 0x80 == 0 && self.state.pending.is_none() {
                        self.state.pending = Some(cx.now() + self.options.completion_ticks);
                    }
                }
            }
            Page::Dma(offset) => {
                let (channel, field) = (offset / CHANNEL, offset % CHANNEL);
                if channel < 2 && field == 0x0c {
                    let status = self.state.dma.entry(channel * CHANNEL + 0x08).or_insert(0);
                    *status &= !merge(0);
                    return;
                }
                let new = merge(self.state.dma.get(&offset).copied().unwrap_or(0));
                self.state.dma.insert(offset, new);
                if channel < 2 && (field == 0x28 || field == 0x04 && new & 1 != 0) {
                    self.state.remaining[channel as usize] = None;
                    if field == 0x04 {
                        *self.state.dma.entry(channel * CHANNEL + 0x10).or_insert(0) &= !4;
                    }
                }
            }
        }
    }

    fn next_deadline(&self, _now: u64) -> Option<u64> {
        self.state.pending
    }

    fn advance(&mut self, cx: &mut Cx<'_>) {
        if self.state.pending.is_none_or(|due| due > cx.now()) {
            return;
        }
        self.state.pending = None;
        let result = if self.codec(0) & DECODE != 0 {
            self.decode(cx)
        } else {
            self.encode(cx)
        };
        if let Err(error) = result {
            if error == OUTPUT_OVERFLOW {
                cx.fail("EXR Pro JPEG stream exceeds the modeled bound");
            } else {
                cx.unsupported(error);
            }
        }
    }

    fn save(&self) -> Value {
        json!({"state": self.state})
    }

    fn restore(&mut self, value: &Value) -> Result<(), String> {
        self.state = serde_json::from_value(value["state"].clone())
            .map_err(|error| format!("invalid EXR Pro JPEG state: {error}"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
