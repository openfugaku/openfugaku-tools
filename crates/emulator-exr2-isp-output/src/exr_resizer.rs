//! EXR packed 4:2:2 image resizer (original X100 2.11; the X-Pro1 3.82 driver
//! resets and starts the same registers).
//!
//! +0x00 bit 16 reads ready; a write that clears it resets the engine, and
//! bit 8 starts a job. +0x04 selects the packed format and its transfer sizes.
//! +0x10/+0x14 are the source address and line pitch in pixels, +0x20/+0x24
//! the destination's. +0x40 is the first output column and row and +0x44 the
//! columns and rows to write, so a wide picture takes several jobs on the same
//! addresses. +0x60 (horizontal) and +0x64 (vertical) hold the step from one
//! output sample to the next in bits 15:0, 1/4096 sample, doubled by each of
//! bits 20 and 21. +0x78 is the size of the source window and +0x7c of the
//! whole output (width - 1 in bits 13:0, height - 1 in bits 29:16). +0xb0 bit 0
//! is the completion, +0xb4 clears it and +0xb8 enables its interrupt.
//!
//! The picture is centered in the source window: every observed program
//! leaves half of (window - output * step) as a margin on each side, and the
//! picture lies there in memory. Declared, not measured: an output sample is
//! the mean of the source samples its step covers, the filter selections in
//! +0x60/+0x64 (bits 16, 17 and 27:24) and the line-buffer division in
//! +0x48..+0x50 change nothing, and the completion time is an option.
use fujimod_emulator_devices::exr2::irq_routes::Irq;
use fujimod_emulator_devices::{Cx, Device};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const PAGE: u64 = 0x1000;
const READY: u32 = 1 << 16;
const START: u32 = 1 << 8;
/// +0x04 without its two transfer sizes (bits 18:16 and 22:20).
const FORMAT_MASK: u32 = !0x0077_0000;
const PACKED_422: u32 = 0x0088_0000;
/// Words of functions this model lacks: a third plane, an offset table and a
/// second program. Nonzero values refuse.
const UNSUPPORTED: [u32; 17] = [
    0x30, 0x34, 0x54, 0x68, 0x6c, 0x70, 0x74, 0x80, 0x84, 0x88, 0x8c, 0x90, 0x94, 0x98, 0x9c, 0xa0,
    0xa4,
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Options {
    pub base: u64,
    /// Ticks from a start to its completion (declared, not measured).
    pub completion_ticks: u64,
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct State {
    words: BTreeMap<u32, u32>,
    pending: Option<u64>,
    jobs: u64,
}

pub struct ExrResizer {
    options: Options,
    irq: Irq,
    state: State,
}

/// One axis of a job, in source samples with 12 fraction bits.
struct Axis {
    margin: u64,
    step: u64,
    window: usize,
    first: usize,
    count: usize,
}

impl Axis {
    fn new(
        step: u32,
        window: usize,
        output: usize,
        first: usize,
        count: usize,
    ) -> Result<Self, String> {
        let step = u64::from(step & 0xffff) << ((step >> 20 & 1) + (step >> 21 & 1));
        let margin = ((window as u64) << 12)
            .checked_sub(output as u64 * step)
            .filter(|_| step != 0)
            .ok_or("EXR resizer output needs more than its source window")?
            / 2;
        if count == 0 || first + count > output {
            return Err("EXR resizer job lies outside its output".into());
        }
        Ok(Self {
            margin,
            step,
            window,
            first,
            count,
        })
    }

    /// The source samples that the job's output sample `at` covers.
    fn span(&self, at: usize) -> (usize, usize) {
        let edge = |n: usize| ((self.margin + n as u64 * self.step + 0x800) >> 12) as usize;
        let start = edge(self.first + at).min(self.window - 1);
        (
            start,
            edge(self.first + at + 1).clamp(start + 1, self.window),
        )
    }
}

impl ExrResizer {
    pub fn new(options: Options, irq: Irq) -> Result<Self, String> {
        if options.completion_ticks == 0 || options.base & (PAGE - 1) != 0 {
            return Err("EXR resizer requires an aligned page and a positive delay".into());
        }
        Ok(Self {
            options,
            irq,
            state: State::default(),
        })
    }

    fn offset(&self, address: u64) -> Option<u32> {
        address
            .checked_sub(self.options.base)
            .filter(|&o| o < PAGE)
            .map(|o| (o & !3) as u32)
    }

    fn word(&self, offset: u32) -> u32 {
        self.state.words.get(&offset).copied().unwrap_or(0)
    }

    /// The low and high 13- or 14-bit halves of a size word.
    fn pair(&self, offset: u32) -> (usize, usize) {
        let word = self.word(offset);
        ((word & 0x3fff) as usize, (word >> 16 & 0x3fff) as usize)
    }

    fn resize(&self, cx: &mut Cx<'_>) -> Result<(), String> {
        if self.word(0x04) & FORMAT_MASK != PACKED_422 {
            return Err("EXR resizer format is not packed 4:2:2".into());
        }
        if let Some(offset) = UNSUPPORTED.into_iter().find(|&o| self.word(o) != 0) {
            return Err(format!("EXR resizer +{offset:#x} is not modeled"));
        }
        let (window, output) = (self.pair(0x78), self.pair(0x7c));
        let (first, count) = (self.pair(0x40), self.pair(0x44));
        let columns = Axis::new(
            self.word(0x60),
            window.0 + 1,
            output.0 + 1,
            first.0,
            count.0,
        )?;
        let rows = Axis::new(
            self.word(0x64),
            window.1 + 1,
            output.1 + 1,
            first.1,
            count.1,
        )?;
        if (columns.window | columns.first | columns.count) & 1 != 0 {
            return Err("EXR resizer splits a chroma pair".into());
        }
        let source_pitch = u64::from(self.word(0x14)) * 2;
        let output_pitch = u64::from(self.word(0x24)) * 2;
        let line = columns.window * 2;
        if source_pitch < line as u64 || output_pitch < (columns.first + columns.count) as u64 * 2 {
            return Err("EXR resizer pitch is shorter than its line".into());
        }
        let spans: Vec<_> = (0..columns.count).map(|x| columns.span(x)).collect();
        let mean = |sums: &[u32], lines: usize, from: usize, to: usize, at: fn(usize) -> usize| {
            let total: u64 = (from..to).map(|i| u64::from(sums[at(i)])).sum();
            let samples = ((to - from) * lines) as u64;
            ((total + samples / 2) / samples) as u8
        };
        let mut input = vec![0; line];
        let mut sums = vec![0u32; line];
        let mut picture = Vec::with_capacity(columns.count * 2 * rows.count);
        for y in 0..rows.count {
            let (top, bottom) = rows.span(y);
            sums.fill(0);
            for row in top..bottom {
                cx.ram_read(
                    u64::from(self.word(0x10)) + row as u64 * source_pitch,
                    &mut input,
                )?;
                for (sum, &sample) in sums.iter_mut().zip(&input) {
                    *sum += u32::from(sample);
                }
            }
            for pair in spans.as_chunks::<2>().0 {
                let lines = bottom - top;
                let (from, to) = (pair[0].0 / 2, pair[1].1 / 2);
                let to = to.max(from + 1);
                picture.extend_from_slice(&[
                    mean(&sums, lines, pair[0].0, pair[0].1, |x| x / 2 * 4 + x % 2),
                    mean(&sums, lines, pair[1].0, pair[1].1, |x| x / 2 * 4 + x % 2),
                    mean(&sums, lines, from, to, |x| x * 4 + 2),
                    mean(&sums, lines, from, to, |x| x * 4 + 3),
                ]);
            }
        }
        let destination = u64::from(self.word(0x20))
            + rows.first as u64 * output_pitch
            + columns.first as u64 * 2;
        for (y, line) in picture.chunks_exact(columns.count * 2).enumerate() {
            cx.ram_write(destination + y as u64 * output_pitch, line)?;
        }
        Ok(())
    }
}

impl Device for ExrResizer {
    fujimod_emulator_devices::checkpoint_fields!(state: State);

    fn fingerprint(&self) -> Result<Value, String> {
        Ok(json!({
            "base": self.options.base,
            "completion_ticks": self.options.completion_ticks,
            "irq": self.irq,
            "state": self.state,
        }))
    }

    fn name(&self) -> &'static str {
        "exr-resizer"
    }

    fn read(&mut self, cx: &mut Cx<'_>, address: u64, size: u8) -> u64 {
        let Some(offset) = self
            .offset(address)
            .filter(|_| size == 4 && address & 3 == 0)
        else {
            cx.unmodeled();
            return 0;
        };
        u64::from(match offset {
            0 => self.word(0) & !START | READY,
            _ => self.word(offset),
        })
    }

    fn write(&mut self, cx: &mut Cx<'_>, address: u64, size: u8, value: u64) {
        let Some(offset) = self
            .offset(address)
            .filter(|_| size == 4 && address & 3 == 0)
        else {
            cx.unmodeled();
            return;
        };
        let value = value as u32;
        match offset {
            0 if value & READY == 0 => {
                self.state.pending = None;
                self.state.words.insert(0xb0, 0);
                self.state.words.insert(0, value);
            }
            0 => {
                if value & START != 0 && self.state.pending.is_none() {
                    self.state.pending = Some(cx.now() + self.options.completion_ticks);
                }
                self.state.words.insert(0, value & !START);
            }
            0xb0 => cx.unsupported("EXR resizer completion status is read-only"),
            0xb4 => {
                let status = self.word(0xb0) & !value;
                self.state.words.insert(0xb0, status);
            }
            _ => {
                self.state.words.insert(offset, value);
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
        let result = self.resize(cx).and_then(|()| {
            self.state.jobs += 1;
            let status = self.word(0xb0) | 1;
            self.state.words.insert(0xb0, status);
            if self.word(0xb8) & 1 != 0 {
                self.irq.raise(cx)?;
            }
            Ok(())
        });
        if let Err(error) = result {
            cx.unsupported(error);
        }
    }

    fn save(&self) -> Value {
        json!({"state": self.state})
    }

    fn restore(&mut self, value: &Value) -> Result<(), String> {
        self.state = serde_json::from_value(value["state"].clone())
            .map_err(|error| format!("invalid EXR resizer state: {error}"))?;
        Ok(())
    }
}
