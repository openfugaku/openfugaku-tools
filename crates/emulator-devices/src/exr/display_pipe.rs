//! EXR Processor Pro display pipe: three 0x1000 blocks at base (layer),
//! base+0x1000 (output timing) and base+0x2000 (update); pipes at 0xFFF23000
//! and 0xFFF27000. Each block latches 64 words.
//!
//! Layer +0x00 bit 16 is a self-completing reset (driver 0x88a0e8). Output
//! +0x00 bit 8 runs the timing and bit 16 enables the output: the mode change
//! 0x891e40 clears bit 16 (0x889d78, which then waits for the blank level) and
//! registers a frame callback (0x88be60), so frames continue with bit 16 clear,
//! and 0x8886f0 compares the register with its RAM copy apart from bit 8.
//! +0x28 bit 1 is the frame level: it alternates between active (0) and blank
//! (1) while running, driving the frame-level interrupt high while blank, and reads 1 while stopped
//! (handler 0x887b60 re-arms on the opposite edge). The layer interrupt is
//! raised on every blank entry while running: pipe 1's layer handler 0x88b7dc
//! (registered on IRQ index 10 by 0x88bf78) applies the layer registers from
//! their RAM copy, so a layer update latches at vertical blank. Update +0x00 bit 28 is a
//! request that clears at the next blank entry while running, or after the
//! reset time while stopped (0x88e62c). The camera's register shadow at
//! 0xa436ec holds layer +0x00 = 0x10100 and a 640x480 window for pipe 1.
//! Durations are declared inputs; active layer scanout reads straight BGRA
//! pixels from the configured framebuffer base in guest RAM.
use crate::bus::InterruptLine;
use crate::capability::ScanoutSource;
use crate::{Cx, Device};
use fujimod_framebuffer::frame::{Frame, State as FrameState};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};

/// Descriptor of the latest ISP Live View YUV422 frame written into guest DRAM.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LiveVideoFrame {
    pub address: u64,
    pub width: usize,
    pub height: usize,
    pub pitch: usize,
    pub frame_index: u64,
}

/// Shared handle carrying the latest ISP Live View frame descriptor to a display pipe.
#[derive(Clone, Default)]
pub struct LiveVideoHandle(pub Arc<Mutex<Option<LiveVideoFrame>>>);

impl LiveVideoHandle {
    pub fn new() -> Self {
        let handle = Self::default();
        drop(handle.0.lock().unwrap());
        handle
    }

    pub fn get(&self) -> Option<LiveVideoFrame> {
        *self.0.lock().unwrap()
    }

    pub fn set(&self, frame: Option<LiveVideoFrame>) {
        *self.0.lock().unwrap() = frame;
    }
}

const BLOCK: u64 = 0x1000;
const WORDS: usize = 64;
const RESET: u32 = 1 << 16;
const RUN: u32 = 1 << 8;
const FRAME_LEVEL: u32 = 1 << 1;
const STATUS: usize = 0x28 / 4;
const REQUEST: u32 = 1 << 28;
const MAX_EDGES_PER_ADVANCE: usize = 1024;
const LAYER_CTRL: usize = 0x00 / 4;
const LAYER_SIZE: usize = 0x10 / 4;
const LAYER_ENABLE: usize = 0x30 / 4;
const LAYER_BASE: usize = 0x48 / 4;
const LAYER_CTRL_ACTIVE: u32 = 0x0001_0100;
const DRAM_ADDRESS_MASK: u32 = 0x1fff_ffff;
const MAX_DIMENSION: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ActiveLayer {
    base: u64,
    width: usize,
    height: usize,
    stride: usize,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Options {
    pub base: u64,
    pub reset_ticks: u64,
    pub active_ticks: u64,
    pub blank_ticks: u64,
}

pub struct Wiring {
    /// Frame-level edges.
    pub irq: Option<InterruptLine>,
    /// Blank entry, for layer updates.
    pub layer_irq: Option<InterruptLine>,
    /// Optional live-view YUV422 video plane produced by an ISP output channel.
    pub live_video: Option<LiveVideoHandle>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    #[serde(with = "crate::checkpoint::array")]
    layer: [u32; WORDS],
    #[serde(with = "crate::checkpoint::array")]
    output: [u32; WORDS],
    #[serde(with = "crate::checkpoint::array")]
    update: [u32; WORDS],
    layer_due: Option<u64>,
    update_due: Option<u64>,
    update_at_frame: bool,
    blank: bool,
    frame_due: Option<u64>,
    #[serde(default)]
    generation: u64,
}

/// One display pipe's layer, output-timing and update blocks.
pub struct DisplayPipe {
    options: Options,
    irq: Option<InterruptLine>,
    layer_irq: Option<InterruptLine>,
    live_video: Option<LiveVideoHandle>,
    state: State,
}

impl DisplayPipe {
    pub fn new(options: Options, wiring: Wiring) -> Result<Self, String> {
        if options.base & 0xfff != 0 || options.base.checked_add(3 * BLOCK).is_none() {
            return Err(format!(
                "EXR display-pipe base {:#x} is not a 0x1000-aligned window",
                options.base
            ));
        }
        if options.reset_ticks == 0 || options.active_ticks == 0 || options.blank_ticks == 0 {
            return Err("EXR display-pipe durations must be positive".into());
        }
        Ok(Self {
            options,
            irq: wiring.irq,
            layer_irq: wiring.layer_irq,
            live_video: wiring.live_video,
            state: State {
                layer: [0; WORDS],
                output: [0; WORDS],
                update: [0; WORDS],
                layer_due: None,
                update_due: None,
                update_at_frame: false,
                blank: true,
                frame_due: None,
                generation: 0,
            },
        })
    }

    fn bump_generation(&mut self) {
        self.state.generation = self.state.generation.wrapping_add(1);
    }

    fn latest_video(&self) -> Option<LiveVideoFrame> {
        self.live_video
            .as_ref()
            .and_then(LiveVideoHandle::get)
            .filter(|v| v.width > 0 && v.height > 0 && v.pitch >= v.width * 2)
    }

    /// Decode the active layer configuration from latched hardware registers.
    ///
    /// While running (`frame_due.is_some()`), `blank` alternates between active
    /// scan and vertical blank; only a stopped pipe (`blank && frame_due.is_none()`)
    /// is treated as unpresented so scanout reads do not drop during vblank.
    fn active_layer(&self) -> Option<ActiveLayer> {
        if self.state.blank && self.state.frame_due.is_none() {
            return None;
        }
        let ctrl = self.state.layer[LAYER_CTRL];
        let ch_en = self.state.layer[LAYER_ENABLE];
        if (ctrl & LAYER_CTRL_ACTIVE) == 0 || (ch_en & 1) == 0 {
            return None;
        }
        let dim = self.state.layer[LAYER_SIZE];
        let width = ((dim >> 16) & 0xffff) as usize + 1;
        let height = (dim & 0xffff) as usize + 1;
        let base = u64::from(self.state.layer[LAYER_BASE] & DRAM_ADDRESS_MASK);
        if base == 0 || width <= 1 || height <= 1 || width > MAX_DIMENSION || height > MAX_DIMENSION
        {
            return None;
        }
        Some(ActiveLayer {
            base,
            width,
            height,
            stride: width * 4,
        })
    }

    /// (block, word) of a modeled access.
    fn locate(&self, address: u64, size: u8) -> Option<(usize, usize)> {
        let offset = address.checked_sub(self.options.base)?;
        let (block, word) = (offset / BLOCK, offset % BLOCK);
        (size == 4 && offset.is_multiple_of(4) && block < 3 && word < WORDS as u64 * 4)
            .then_some((block as usize, (word / 4) as usize))
    }

    fn after(&self, now: u64, ticks: u64) -> Result<u64, String> {
        now.checked_add(ticks)
            .ok_or_else(|| "EXR display-pipe deadline overflow".into())
    }

    fn run(&mut self, cx: &mut Cx<'_>) -> Result<(), String> {
        let now = cx.now();
        let mut updated = false;
        if self.state.layer_due.is_some_and(|due| due <= now) {
            self.state.layer[0] |= RESET;
            self.state.layer_due = None;
            updated = true;
        }
        if self.state.update_due.is_some_and(|due| due <= now) {
            self.state.update[0] &= !REQUEST;
            self.state.update_due = None;
            updated = true;
        }
        let mut edges = 0;
        while let Some(due) = self.state.frame_due.filter(|&due| due <= now) {
            if edges == MAX_EDGES_PER_ADVANCE {
                let phase = if self.state.blank {
                    self.options.blank_ticks
                } else {
                    self.options.active_ticks
                };
                self.state.frame_due = Some(self.after(now, phase)?);
                break;
            }
            edges += 1;
            self.state.blank = !self.state.blank;
            drive(cx, self.irq, self.state.blank)?;
            if self.state.blank {
                raise(cx, self.layer_irq)?;
            }
            if self.state.blank && self.state.update_at_frame {
                self.state.update[0] &= !REQUEST;
                self.state.update_at_frame = false;
                updated = true;
            }
            let phase = if self.state.blank {
                self.options.blank_ticks
            } else {
                self.options.active_ticks
            };
            self.state.frame_due = Some(self.after(due, phase)?);
        }
        if updated || edges > 0 {
            self.bump_generation();
        }
        Ok(())
    }

    fn put(
        &mut self,
        cx: &mut Cx<'_>,
        block: usize,
        word: usize,
        value: u32,
    ) -> Result<(), String> {
        let now = cx.now();
        match (block, word) {
            (0, 0) => {
                self.state.layer_due = if value & RESET == 0 {
                    Some(self.after(now, self.options.reset_ticks)?)
                } else {
                    None
                };
                self.state.layer[0] = value;
            }
            (1, 0) => {
                let was = self.state.output[0] & RUN != 0;
                let runs = value & RUN != 0;
                if !was && runs {
                    self.state.blank = false;
                    drive(cx, self.irq, false)?;
                    self.state.frame_due = Some(self.after(now, self.options.active_ticks)?);
                } else if was && !runs {
                    self.state.blank = true;
                    drive(cx, self.irq, true)?;
                    self.state.frame_due = None;
                }
                self.state.output[0] = value;
            }
            (1, STATUS) => self.state.output[STATUS] = value & !FRAME_LEVEL,
            (2, 0) => {
                self.state.update[0] = value;
                if value & REQUEST != 0 {
                    if self.state.frame_due.is_some() {
                        self.state.update_at_frame = true;
                    } else {
                        self.state.update_due = Some(self.after(now, self.options.reset_ticks)?);
                    }
                }
            }
            (0, w) => self.state.layer[w] = value,
            (1, w) => self.state.output[w] = value,
            (_, w) => self.state.update[w] = value,
        }
        self.bump_generation();
        Ok(())
    }
}

/// Drive the frame-level output: high while blank.
fn drive(cx: &mut Cx<'_>, line: Option<InterruptLine>, high: bool) -> Result<(), String> {
    match line {
        Some(InterruptLine::Core { core, line }) => cx.set_core_irq(core, line, high),
        Some(InterruptLine::Shared(line)) => {
            cx.set_irq(line, high);
            Ok(())
        }
        None => Ok(()),
    }
}

fn raise(cx: &mut Cx<'_>, line: Option<InterruptLine>) -> Result<(), String> {
    match line {
        Some(InterruptLine::Core { core, line }) => cx.raise_irq(core, line),
        Some(InterruptLine::Shared(line)) => {
            cx.set_irq(line, true);
            Ok(())
        }
        None => Ok(()),
    }
}

impl Device for DisplayPipe {
    crate::checkpoint_fields!(state: State);

    fn name(&self) -> &'static str {
        "exr-display-pipe"
    }

    fn read(&mut self, cx: &mut Cx<'_>, address: u64, size: u8) -> u64 {
        self.advance(cx);
        let Some((block, word)) = self.locate(address, size) else {
            cx.unmodeled();
            return 0;
        };
        u64::from(match (block, word) {
            (0, w) => self.state.layer[w],
            (1, STATUS) => self.state.output[STATUS] | u32::from(self.state.blank) << 1,
            (1, w) => self.state.output[w],
            (_, w) => self.state.update[w],
        })
    }

    fn write(&mut self, cx: &mut Cx<'_>, address: u64, size: u8, value: u64) {
        self.advance(cx);
        let Some((block, word)) = self.locate(address, size) else {
            cx.unmodeled();
            return;
        };
        let Ok(value) = u32::try_from(value) else {
            cx.fail("EXR display-pipe word exceeds 32 bits");
            return;
        };
        if let Err(error) = self.put(cx, block, word, value) {
            cx.fail(error);
        }
    }

    fn next_deadline(&self, _now: u64) -> Option<u64> {
        [
            self.state.layer_due,
            self.state.update_due,
            self.state.frame_due,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    fn advance(&mut self, cx: &mut Cx<'_>) {
        if let Err(error) = self.run(cx) {
            cx.fail(error);
        }
    }

    fn event(&mut self, cx: &mut Cx<'_>, _: u64) {
        self.advance(cx);
    }

    fn pollable(&self, address: u64, size: u8) -> bool {
        self.locate(address, size).is_some()
    }

    fn fingerprint(&self) -> Result<serde_json::Value, String> {
        Ok(self.save())
    }

    fn save(&self) -> serde_json::Value {
        serde_json::to_value(&self.state).unwrap()
    }

    fn scanout_source(&self) -> Option<&(dyn ScanoutSource + 'static)> {
        Some(self)
    }

    fn scanout_source_mut(&mut self) -> Option<&mut (dyn ScanoutSource + 'static)> {
        Some(self)
    }

    fn publication_generation(&self) -> Option<u64> {
        let extra = self.latest_video().map_or(0, |v| v.frame_index);
        Some(self.state.generation.wrapping_add(extra))
    }

    fn restore(&mut self, value: &serde_json::Value) -> Result<(), String> {
        let state: State = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
        if state.layer_due.is_some() && state.layer[0] & RESET != 0
            || state.frame_due.is_some() != (state.output[0] & RUN != 0)
        {
            return Err("invalid EXR display-pipe checkpoint".into());
        }
        self.state = state;
        Ok(())
    }
}

/// BT.601 full-range YCbCr to RGB24 conversion for packed YUV422 `[Y0, Y1, Cb, Cr]`.
#[inline]
fn yuv_to_rgb(y: u8, cb: u8, cr: u8) -> [u8; 3] {
    let y = i32::from(y);
    let cb = i32::from(cb) - 128;
    let cr = i32::from(cr) - 128;
    let r = (y + ((1436 * cr + 512) >> 10)).clamp(0, 255) as u8;
    let g = (y - ((352 * cb + 731 * cr + 512) >> 10)).clamp(0, 255) as u8;
    let b = (y + ((1815 * cb + 512) >> 10)).clamp(0, 255) as u8;
    [r, g, b]
}

#[inline]
fn sample_yuv422_rgb(buf: &[u8], pitch: usize, x: usize, y: usize) -> [u8; 3] {
    let pair_off = y * pitch + (x & !1) * 2;
    let luma = buf[pair_off + (x & 1)];
    let cb = buf[pair_off + 2];
    let cr = buf[pair_off + 3];
    yuv_to_rgb(luma, cb, cr)
}

impl ScanoutSource for DisplayPipe {
    fn metadata(&self) -> serde_json::Value {
        let video = self.latest_video();
        let mut channel = match self.active_layer() {
            Some(layer) => serde_json::json!({
                "enabled": true,
                "configured": true,
                "width": layer.width,
                "height": layer.height,
                "base": layer.base,
            }),
            None => serde_json::json!({
                "enabled": false,
                "configured": false,
                "width": 0,
                "height": 0,
            }),
        };
        if let Some(vid) = video {
            if let Some(obj) = channel.as_object_mut() {
                obj.insert("live_video_frame".into(), serde_json::json!(vid.frame_index));
                obj.insert("live_video_base".into(), serde_json::json!(vid.address));
            }
        }
        serde_json::json!({
            "device": self.name(),
            "instances": [{
                "instance": 0,
                "graphics": [{
                    "layer": 0,
                    "channels": [channel],
                }],
            }],
        })
    }

    fn frame(
        &self,
        instance: usize,
        pixels: bool,
        read: &mut dyn FnMut(u64, usize) -> Result<Vec<u8>, String>,
        diagnostic_hashes: bool,
    ) -> Result<Option<Frame>, String> {
        if instance != 0 {
            return Ok(None);
        }
        let Some(layer) = self.active_layer() else {
            return Ok(None);
        };
        let video = self.latest_video();
        let mut state = FrameState::dict(vec![
            ("device", FrameState::str(self.name())),
            ("instance", FrameState::Int(0)),
            ("base", FrameState::hex(layer.base)),
            ("width", FrameState::Int(layer.width as i64)),
            ("height", FrameState::Int(layer.height as i64)),
            ("stride", FrameState::Int(layer.stride as i64)),
            ("generation", FrameState::Int(self.state.generation as i64)),
        ]);
        if let Some(vid) = video {
            state.set("live_video_frame", FrameState::Int(vid.frame_index as i64));
            state.set("live_video_base", FrameState::hex(vid.address));
        }
        if !pixels {
            return Ok(Some(Frame {
                raw: Vec::new(),
                rgb: None,
                png: None,
                state,
                width: layer.width,
                height: layer.height,
            }));
        }
        let byte_len = layer
            .stride
            .checked_mul(layer.height)
            .ok_or_else(|| "EXR display-pipe framebuffer size overflow".to_owned())?;
        let raw = read(layer.base, byte_len)?;
        if raw.len() != byte_len {
            return Err(format!(
                "EXR display-pipe framebuffer read returned {} bytes, expected {byte_len}",
                raw.len()
            ));
        }
        let video_buf: Option<(usize, usize, usize, Vec<u8>)> = if let Some(vid) = video {
            let vid_len = vid
                .pitch
                .checked_mul(vid.height)
                .ok_or_else(|| "EXR display-pipe live-video size overflow".to_owned())?;
            match read(vid.address, vid_len) {
                Ok(buf) if buf.len() == vid_len => Some((vid.width, vid.height, vid.pitch, buf)),
                _ => None,
            }
        } else {
            None
        };
        let mut rgb = Vec::with_capacity(layer.width * layer.height * 3);
        if let Some((vw, vh, vpitch, vid_buf)) = video_buf {
            for y in 0..layer.height {
                let vy = y * vh / layer.height;
                let row_off = y * layer.stride;
                for x in 0..layer.width {
                    let vx = x * vw / layer.width;
                    let px = &raw[row_off + x * 4..row_off + x * 4 + 4];
                    let a = u16::from(px[3]);
                    let inv_a = 255 - a;
                    let [vr, vg, vb] = sample_yuv422_rgb(&vid_buf, vpitch, vx, vy);
                    rgb.push(((u16::from(px[2]) * a + u16::from(vr) * inv_a) / 255) as u8);
                    rgb.push(((u16::from(px[1]) * a + u16::from(vg) * inv_a) / 255) as u8);
                    rgb.push(((u16::from(px[0]) * a + u16::from(vb) * inv_a) / 255) as u8);
                }
            }
        } else {
            for px in raw.chunks_exact(4) {
                let a = u16::from(px[3]);
                rgb.push(((u16::from(px[2]) * a) / 255) as u8);
                rgb.push(((u16::from(px[1]) * a) / 255) as u8);
                rgb.push(((u16::from(px[0]) * a) / 255) as u8);
            }
        }
        if diagnostic_hashes {
            let digest = Sha256::digest(&rgb);
            let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
            state.set("rgb_sha256", FrameState::str(&hex));
        }
        Ok(Some(Frame {
            raw,
            rgb: Some(rgb),
            png: None,
            state,
            width: layer.width,
            height: layer.height,
        }))
    }

    fn main_frame(
        &self,
        instance: usize,
        pixels: bool,
        read: &mut dyn FnMut(u64, usize) -> Result<Vec<u8>, String>,
        diagnostic_hashes: bool,
    ) -> Result<Option<Frame>, String> {
        if instance != 0 {
            return Ok(None);
        }
        let (width, height, pitch, raw, mut state) = if let Some(vid) = self.latest_video() {
            let state = FrameState::dict(vec![
                ("device", FrameState::str(self.name())),
                ("instance", FrameState::Int(0)),
                ("base", FrameState::hex(vid.address)),
                ("width", FrameState::Int(vid.width as i64)),
                ("height", FrameState::Int(vid.height as i64)),
                ("stride", FrameState::Int(vid.pitch as i64)),
                ("frame_index", FrameState::Int(vid.frame_index as i64)),
            ]);
            if !pixels {
                return Ok(Some(Frame {
                    raw: Vec::new(),
                    rgb: None,
                    png: None,
                    state,
                    width: vid.width,
                    height: vid.height,
                }));
            }
            let byte_len = vid
                .pitch
                .checked_mul(vid.height)
                .ok_or_else(|| "EXR display-pipe live-video size overflow".to_owned())?;
            let raw = read(vid.address, byte_len)?;
            if raw.len() != byte_len {
                return Err(format!(
                    "EXR display-pipe live-video read returned {} bytes, expected {byte_len}",
                    raw.len()
                ));
            }
            (vid.width, vid.height, vid.pitch, raw, state)
        } else {
            return Ok(None);
        };
        let mut rgb = Vec::with_capacity(width * height * 3);
        for y in 0..height {
            for x in 0..width {
                let [r, g, b] = sample_yuv422_rgb(&raw, pitch, x, y);
                rgb.push(r);
                rgb.push(g);
                rgb.push(b);
            }
        }
        if diagnostic_hashes {
            let digest = Sha256::digest(&rgb);
            let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
            state.set("rgb_sha256", FrameState::str(&hex));
        }
        Ok(Some(Frame {
            raw,
            rgb: Some(rgb),
            png: None,
            state,
            width,
            height,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_host::{TestHost, advance, read, write};

    const BASE: u64 = 0xfff27000;

    fn pipe() -> DisplayPipe {
        DisplayPipe::new(
            Options {
                base: BASE,
                reset_ticks: 10,
                active_ticks: 100,
                blank_ticks: 20,
            },
            Wiring {
                irq: Some(InterruptLine::Core { core: 0, line: 42 }),
                layer_irq: Some(InterruptLine::Core { core: 0, line: 43 }),
                live_video: None,
            },
        )
        .unwrap()
    }

    #[test]
    fn layer_reset_completes_after_the_declared_time() {
        let mut model = pipe();
        let mut host = TestHost::new();
        host.now = 100;
        write(&mut model, &mut host, BASE, 0x1_0000);
        write(&mut model, &mut host, BASE, 0);
        assert_eq!(read(&mut model, &mut host, BASE), 0);
        assert_eq!(model.next_deadline(100), Some(110));
        advance(&mut model, &mut host, 109);
        assert_eq!(read(&mut model, &mut host, BASE), 0);
        advance(&mut model, &mut host, 110);
        assert_eq!(read(&mut model, &mut host, BASE), 0x1_0000);
        write(&mut model, &mut host, BASE + 0x78, 0x1234_5678);
        assert_eq!(read(&mut model, &mut host, BASE + 0x78), 0x1234_5678);
        assert!(!model.pollable(BASE + 0x100, 4));
        assert!(!model.pollable(BASE + 0x3000, 4));
    }

    #[test]
    fn output_frame_level_alternates_and_raises_the_irq() {
        let mut model = pipe();
        let mut host = TestHost::new();
        let level = |host: &TestHost| host.levels.get(&(0, 42)).copied();
        assert_eq!(read(&mut model, &mut host, BASE + 0x1028) & 2, 2);
        write(&mut model, &mut host, BASE + 0x1000, 0x1_0000);
        assert_eq!(read(&mut model, &mut host, BASE + 0x1028) & 2, 2);
        assert_eq!(model.next_deadline(host.now), None);
        write(&mut model, &mut host, BASE + 0x1000, 0x100);
        assert_eq!(read(&mut model, &mut host, BASE + 0x1028) & 2, 0);
        assert_eq!(level(&host), Some(false));
        advance(&mut model, &mut host, 99);
        assert!(host.irqs.is_empty());
        advance(&mut model, &mut host, 100);
        assert_eq!(read(&mut model, &mut host, BASE + 0x1028) & 2, 2);
        assert_eq!(level(&host), Some(true));
        // The test host records a raised level as an IRQ; line 43 is the layer pulse.
        assert_eq!(host.irqs, [(0, 42), (0, 43)]);
        advance(&mut model, &mut host, 120);
        assert_eq!(read(&mut model, &mut host, BASE + 0x1028) & 2, 0);
        assert_eq!(level(&host), Some(false));
        assert_eq!(host.irqs, [(0, 42), (0, 43)]);
        write(&mut model, &mut host, BASE + 0x1000, 0);
        assert_eq!(read(&mut model, &mut host, BASE + 0x1028) & 2, 2);
        assert_eq!(level(&host), Some(true));
        assert_eq!(model.next_deadline(host.now), None);
    }

    #[test]
    fn update_request_clears_at_blank_or_after_reset() {
        let mut model = pipe();
        let mut host = TestHost::new();
        write(&mut model, &mut host, BASE + 0x2000, REQUEST);
        assert_eq!(read(&mut model, &mut host, BASE + 0x2000), REQUEST as u64);
        advance(&mut model, &mut host, 10);
        assert_eq!(read(&mut model, &mut host, BASE + 0x2000), 0);
        write(&mut model, &mut host, BASE + 0x1000, 0x100);
        write(&mut model, &mut host, BASE + 0x2000, REQUEST);
        advance(&mut model, &mut host, 109);
        assert_eq!(read(&mut model, &mut host, BASE + 0x2000), REQUEST as u64);
        advance(&mut model, &mut host, 110);
        assert_eq!(read(&mut model, &mut host, BASE + 0x2000), 0);
    }

    #[test]
    fn options_are_validated() {
        let wiring = || Wiring {
            irq: None,
            layer_irq: None,
            live_video: None,
        };
        let options = Options {
            base: BASE,
            reset_ticks: 10,
            active_ticks: 100,
            blank_ticks: 20,
        };
        assert!(
            DisplayPipe::new(
                Options {
                    base: BASE + 4,
                    ..options
                },
                wiring()
            )
            .is_err()
        );
        assert!(
            DisplayPipe::new(
                Options {
                    reset_ticks: 0,
                    ..options
                },
                wiring()
            )
            .is_err()
        );
        assert!(
            DisplayPipe::new(
                Options {
                    blank_ticks: 0,
                    ..options
                },
                wiring()
            )
            .is_err()
        );
    }

    #[test]
    fn scanout_requires_running_pipe_and_enabled_layer() {
        let mut model = pipe();
        let mut host = TestHost::new();
        assert!(model.scanout_source().is_some());
        assert_eq!(model.publication_generation(), Some(0));

        // Stopped pipe (blank = true, frame_due = None): unpresented even with layer registers populated.
        write(&mut model, &mut host, BASE + 0x00, 0x0001_0102);
        write(&mut model, &mut host, BASE + 0x10, 0x027f_01df);
        write(&mut model, &mut host, BASE + 0x30, 1);
        write(&mut model, &mut host, BASE + 0x48, 0x01a9_7400);
        let gen_after_layer = model.publication_generation().unwrap();
        assert!(gen_after_layer >= 4);
        let meta = model.metadata();
        assert_eq!(meta["instances"][0]["graphics"][0]["channels"][0]["enabled"], false);
        assert_eq!(meta["instances"][0]["graphics"][0]["channels"][0]["configured"], false);
        assert!(
            model
                .frame(0, false, &mut |_, _| Ok(Vec::new()), false)
                .unwrap()
                .is_none()
        );

        // Start output timing: now active and presenting 640x480 at 0x01a97400.
        write(&mut model, &mut host, BASE + 0x1000, RUN);
        let meta = model.metadata();
        let ch = &meta["instances"][0]["graphics"][0]["channels"][0];
        assert_eq!(ch["enabled"], true);
        assert_eq!(ch["configured"], true);
        assert_eq!(ch["width"], 640);
        assert_eq!(ch["height"], 480);
        assert_eq!(ch["base"], 0x01a9_7400u64);

        // Entering vertical blank while still running keeps scanout presented and bumps generation.
        let gen_before_vblank = model.publication_generation().unwrap();
        advance(&mut model, &mut host, 100);
        assert!(model.state.blank);
        assert!(model.publication_generation().unwrap() > gen_before_vblank);
        assert_eq!(
            model.metadata()["instances"][0]["graphics"][0]["channels"][0]["enabled"],
            true
        );

        // Disabling layer channel (+0x30 = 0) or clearing control active bits hides scanout.
        write(&mut model, &mut host, BASE + 0x30, 0);
        assert_eq!(
            model.metadata()["instances"][0]["graphics"][0]["channels"][0]["enabled"],
            false
        );
        write(&mut model, &mut host, BASE + 0x30, 1);
        write(&mut model, &mut host, BASE + 0x00, 0x0000_0002);
        assert_eq!(
            model.metadata()["instances"][0]["graphics"][0]["channels"][0]["enabled"],
            false
        );
        write(&mut model, &mut host, BASE + 0x00, 0x0001_0102);

        // Stopping the output pipe (blank = true, frame_due = None) hides scanout again.
        write(&mut model, &mut host, BASE + 0x1000, 0);
        assert_eq!(
            model.metadata()["instances"][0]["graphics"][0]["channels"][0]["enabled"],
            false
        );
    }

    #[test]
    fn scanout_tracks_double_buffer_flip_and_decodes_bgra_to_rgb24() {
        let mut model = pipe();
        let mut host = TestHost::new();
        write(&mut model, &mut host, BASE + 0x00, 0x0001_0102);
        write(&mut model, &mut host, BASE + 0x10, 0x027f_01df); // 640x480
        write(&mut model, &mut host, BASE + 0x30, 1);
        write(&mut model, &mut host, BASE + 0x48, 0x01a9_7400);
        write(&mut model, &mut host, BASE + 0x1000, RUN);

        let total_bytes = 640 * 480 * 4;
        let mut buf_a = vec![0u8; total_bytes];
        // Pixel 0: opaque red in BGRA = [0x00, 0x00, 0xff, 0xff] -> RGB [0xff, 0x00, 0x00]
        buf_a[0..4].copy_from_slice(&[0x00, 0x00, 0xff, 0xff]);
        // Pixel 1: half-alpha green/blue in BGRA = [0xff, 0x80, 0x00, 0x80] -> RGB [0, 64, 128]
        buf_a[4..8].copy_from_slice(&[0xff, 0x80, 0x00, 0x80]);
        // Pixel 2: transparent pixel -> RGB [0, 0, 0]
        buf_a[8..12].copy_from_slice(&[0xaa, 0xbb, 0xcc, 0x00]);

        let mut buf_b = vec![0u8; total_bytes];
        // Pixel 0 on flipped buffer: opaque blue in BGRA = [0xff, 0x00, 0x00, 0xff] -> RGB [0, 0, 0xff]
        buf_b[0..4].copy_from_slice(&[0xff, 0x00, 0x00, 0xff]);

        let mut seen_addr = None;
        let frame_a = model
            .frame(
                0,
                true,
                &mut |addr, len| {
                    seen_addr = Some(addr);
                    assert_eq!(len, total_bytes);
                    assert_eq!(addr, 0x01a9_7400);
                    Ok(buf_a.clone())
                },
                true,
            )
            .unwrap()
            .expect("active frame");
        assert_eq!(seen_addr, Some(0x01a9_7400));
        assert_eq!(frame_a.width, 640);
        assert_eq!(frame_a.height, 480);
        let rgb_a = frame_a.rgb.as_ref().unwrap();
        assert_eq!(rgb_a.len(), 640 * 480 * 3);
        assert_eq!(&rgb_a[0..3], &[0xff, 0x00, 0x00]);
        assert_eq!(&rgb_a[3..6], &[0x00, 64, 128]);
        assert_eq!(&rgb_a[6..9], &[0x00, 0x00, 0x00]);
        assert!(frame_a.state.get("rgb_sha256").is_some());

        // Flip framebuffer address to 0x01c6c000 (with uncached alias bit 30 set to verify masking).
        let gen_before_flip = model.publication_generation().unwrap();
        write(&mut model, &mut host, BASE + 0x48, 0x41c6_c000);
        assert!(model.publication_generation().unwrap() > gen_before_flip);
        assert_eq!(
            model.metadata()["instances"][0]["graphics"][0]["channels"][0]["base"],
            0x01c6_c000u64
        );

        let frame_b = model
            .frame(
                0,
                true,
                &mut |addr, len| {
                    assert_eq!(len, total_bytes);
                    assert_eq!(addr, 0x01c6_c000);
                    Ok(buf_b.clone())
                },
                false,
            )
            .unwrap()
            .expect("flipped frame");
        let rgb_b = frame_b.rgb.as_ref().unwrap();
        assert_eq!(&rgb_b[0..3], &[0x00, 0x00, 0xff]);
        assert!(
            model
                .frame(1, false, &mut |_, _| Ok(Vec::new()), false)
                .unwrap()
                .is_none()
        );
        assert!(
            model
                .main_frame(0, false, &mut |_, _| Ok(Vec::new()), false)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn live_video_composites_under_osd_and_exposes_main_frame() {
        let live = LiveVideoHandle::new();
        let mut model = DisplayPipe::new(
            Options {
                base: BASE,
                reset_ticks: 10,
                active_ticks: 100,
                blank_ticks: 20,
            },
            Wiring {
                irq: None,
                layer_irq: None,
                live_video: Some(live.clone()),
            },
        )
        .unwrap();
        let mut host = TestHost::new();
        write(&mut model, &mut host, BASE + 0x00, 0x0001_0102);
        write(&mut model, &mut host, BASE + 0x10, 0x0003_0001); // 4x2 OSD
        write(&mut model, &mut host, BASE + 0x30, 1);
        write(&mut model, &mut host, BASE + 0x48, 0x0100_0000);
        write(&mut model, &mut host, BASE + 0x1000, RUN);

        // Before any live video frame arrives: main_frame is None and transparent OSD stays black.
        assert!(
            model
                .main_frame(0, false, &mut |_, _| Ok(Vec::new()), false)
                .unwrap()
                .is_none()
        );
        let mut osd = vec![0u8; 4 * 2 * 4];
        // Pixel (0,0): transparent -> shows video (or black when no video)
        osd[0..4].copy_from_slice(&[0x00, 0x00, 0x00, 0x00]);
        // Pixel (1,0): opaque red BGRA
        osd[4..8].copy_from_slice(&[0x00, 0x00, 0xff, 0xff]);
        // Pixel (2,0): ~50% alpha blue BGRA
        osd[8..12].copy_from_slice(&[0xff, 0x00, 0x00, 0x80]);

        let no_vid = model
            .frame(0, true, &mut |_, _| Ok(osd.clone()), false)
            .unwrap()
            .unwrap();
        let no_vid_rgb = no_vid.rgb.as_ref().unwrap();
        assert_eq!(&no_vid_rgb[0..3], &[0, 0, 0]);
        assert_eq!(&no_vid_rgb[3..6], &[255, 0, 0]);
        assert_eq!(&no_vid_rgb[6..9], &[0, 0, 128]);

        // Publish a 2x2 packed YUV422 video frame with neutral gray Y=200, Cb=128, Cr=128 -> RGB(200,200,200).
        let vid_addr = 0x0200_0000u64;
        let vid_buf = vec![
            200, 200, 128, 128, // row 0
            200, 200, 128, 128, // row 1
        ];
        let gen_before = model.publication_generation().unwrap();
        live.set(Some(LiveVideoFrame {
            address: vid_addr,
            width: 2,
            height: 2,
            pitch: 4,
            frame_index: 5,
        }));
        assert_eq!(model.publication_generation().unwrap(), gen_before + 5);
        let meta = model.metadata();
        assert_eq!(
            meta["instances"][0]["graphics"][0]["channels"][0]["live_video_frame"],
            5
        );

        let mut reader = |addr: u64, len: usize| -> Result<Vec<u8>, String> {
            if addr == 0x0100_0000 && len == osd.len() {
                Ok(osd.clone())
            } else if addr == vid_addr && len == vid_buf.len() {
                Ok(vid_buf.clone())
            } else {
                Err(format!("unexpected read {addr:#x} len {len}"))
            }
        };

        let composited = model.frame(0, true, &mut reader, false).unwrap().unwrap();
        let rgb = composited.rgb.as_ref().unwrap();
        // Pixel (0,0): transparent OSD -> pure video (200, 200, 200)
        assert_eq!(&rgb[0..3], &[200, 200, 200]);
        // Pixel (1,0): opaque red OSD -> (255, 0, 0)
        assert_eq!(&rgb[3..6], &[255, 0, 0]);
        // Pixel (2,0): a=128 blue over (200,200,200) -> R=(0+200*127)/255=99, G=99, B=(255*128+200*127)/255=227
        assert_eq!(&rgb[6..9], &[99, 99, 227]);

        // main_frame returns pure 2x2 video without OSD.
        let main = model.main_frame(0, true, &mut reader, true).unwrap().unwrap();
        assert_eq!((main.width, main.height), (2, 2));
        assert_eq!(&main.rgb.as_ref().unwrap()[0..3], &[200, 200, 200]);
        assert!(main.state.get("rgb_sha256").is_some());
    }
}
