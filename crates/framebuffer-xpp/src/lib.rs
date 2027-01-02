//! X-Processor Pro framebuffer composition from a read-only register snapshot.
use fujimod_framebuffer::raster::{self, PixelOrder, Plane};
use std::collections::BTreeMap;
use std::sync::Arc;
pub const CONTROL: u64 = 0x000;
/// +0x000 bit 0 enables the output and its video plane, bit 2 the OSD layer group.
pub const VIDEO_ENABLE: u32 = 1 << 0;
pub const OSD_ENABLE: u32 = 1 << 2;
pub const VIDEO_FORMAT: u64 = 0x010;
pub const PACKED_422: u32 = 0x333;
pub const OUTPUT_SIZE: u64 = 0x014;
/// The part of the output that shows video, `x << 16 | y` and a size word;
/// the output is black outside it. X-H1 2.15 programs the whole plane for
/// photos and a centered 16:9 part for movies: 720 x 405 from line 37 on the
/// rear screen, and 1280 x 720 from line 120 of the 1280 x 960 viewfinder,
/// whose plane starts at line 54. Its live view fills only that part of the
/// movie buffer. A size of 0, before the firmware programs it, hides nothing.
pub const VIDEO_WINDOW_ORIGIN: u64 = 0x020;
pub const VIDEO_WINDOW_SIZE: u64 = 0x024;
/// The video plane's place on the output, `x << 16 | y`. The X-H1 2.15 commit
/// 0xcef578 writes it with the plane's size and buffer: 0 on the rear screen,
/// and 54 in the 1280 x 960 viewfinder, whose picture is 852 lines high, so
/// the picture is centered. The horizontal half is read from the layout of
/// the size word; only 0 has been seen in it.
pub const VIDEO_ORIGIN: u64 = 0x028;
pub const VIDEO_SIZE: u64 = 0x02c;
pub const VIDEO_BUFFER: u64 = 0x030;
/// OSD group mode, low 3 bits. X-T20 and X-T2 firmware write 1; the X-T20
/// 2.11 output-off path clears these bits like the other group mode fields.
/// Other modes are not modeled.
pub const GROUP_MODE: u64 = 0x200;
pub const GROUP_MODE_STOCK: u32 = 1;
/// OSD window enables and window map. Bit `4 * k` enables window k. The high
/// halfword is the window map: nibble i names the window in slot i, and slot 0
/// is the top. With the X-T20 2.11's own map, window 0 is above window 1.
pub const WINDOW_ENABLE: u64 = 0x20c;
pub const LAYER_ORIGIN: u64 = 0x210;
pub const LAYER_SIZE: u64 = 0x220;
pub const LAYER_BUFFER: u64 = 0x230;
/// Window k's row skip in pixels: its rows are `width + skip` pixels apart.
pub const ROW_SKIP: u64 = 0x320;
/// The video plane's row skip in pixels, as `ROW_SKIP` is for the windows.
/// The X-H1 2.15 shows its smaller viewfinder picture, 1088 columns of a
/// 1280-column buffer, with skip 192. An X-H1 (2026-12-23) whose skip was
/// cleared for that picture showed it scrambled into streaks.
pub const VIDEO_ROW_SKIP: u64 = 0x06c;
/// The video scaler: source steps per output pixel in 1/4096 (0 before the
/// firmware programs it, read as 1:1), the first sample's phase in 1/128
/// pixel, and the scaled plane's place on the output, each `x << 16 | y`.
/// The X-T20 2.11 commit 0xca5b58 writes them with the plane's origin and
/// size. The scaled plane ends with the last output pixel whose sample is
/// inside the source. Rows are taken without interpolation, so the phase
/// only counts for the plane's size.
///
/// `VIDEO_ORIGIN` counts source pixels, ahead of the scaler: on an X-H1
/// 2.15 (2026-12-23) a plane at origin row 59 with step 0x1546 starts at
/// output row 44, and rows 159 and 209 give about 115 and 155. The firmware
/// itself puts a scaled plane's place in `VIDEO_PLACE` and leaves the origin
/// at 0: while the X-H1 focuses, its 852-row viewfinder picture at row 54
/// comes from 426 source rows that way.
pub const VIDEO_STEP: u64 = 0x330;
pub const VIDEO_PHASE: u64 = 0x334;
pub const VIDEO_PLACE: u64 = 0x338;
const UNITY_STEP: u32 = 0x1000;
/// The widest shortened plane, and the most source pixels it may take per
/// output row, that a camera showed steadily. An X-H1 2.15 rear screen
/// (2026-12-28) shows 720 columns at step 0x2000 (1440 per row). Its
/// viewfinder loses its place from row to row and shakes, OSD included, at
/// 1280 columns and step 0x1544 (1701 per row, 2026-12-23), and in BOOST at
/// 1088 columns and step 0x1549 (1447 per row, 2026-12-28), which is steady
/// with BOOST off. What a smaller step does there is not known, so every
/// shortened viewfinder plane is refused.
const REDUCED_COLUMNS: u32 = 720;
const REDUCED_ROW_PIXELS: u32 = 1440;

pub const BASES: [u64; 2] = [0xfff59000, 0xfff64000];
pub fn register_ranges(output: usize) -> Result<Vec<(u64, usize)>, String> {
    let b = *BASES.get(output).ok_or("Unknown XPP output")?;
    Ok(vec![
        (b, 0x34),
        (b + VIDEO_ROW_SKIP, 4),
        (b + 0x200, 0x40),
        (b + ROW_SKIP, 0x1c),
    ])
}
pub const REGISTER_BYTES: usize = ROW_SKIP as usize + 0x1c;
/// Bytes and geometry that determine the rendered pixels.
#[derive(PartialEq)]
pub struct Capture {
    width: u32,
    height: u32,
    video: Option<raster::Snapshot>,
    /// The columns and rows that show video.
    window: Option<[std::ops::Range<u32>; 2]>,
    layers: Vec<Layer>,
}

/// One OSD window, `rows` rows of `width` pixels whose starts are `stride`
/// pixels apart.
#[derive(PartialEq)]
struct Layer {
    width: usize,
    stride: usize,
    rows: usize,
    pixels: Arc<Vec<u8>>,
}

pub struct Decoder<'a> {
    pub words: &'a BTreeMap<u64, u32>,
}
impl Decoder<'_> {
    fn word(&self, o: u64) -> u32 {
        self.words.get(&o).copied().unwrap_or(0)
    }
    /// `(width, height)` of a size word, or `None` for unsupported bits.
    pub fn extent(word: u32) -> Option<(u32, u32)> {
        (word & 0xf000_f000 == 0).then_some(((word >> 16) + 1, (word & 0xfff) + 1))
    }
    /// One axis of the scaled video plane, `extent` source pixels long: its
    /// first output pixel, the step and the output length.
    fn scaled(&self, extent: u32, shift: u32) -> Option<(u32, u32, u32)> {
        let half = |offset| self.word(offset) >> shift & 0xffff;
        let step = match half(VIDEO_STEP) {
            0 => UNITY_STEP,
            step => step,
        };
        let origin = self.word(VIDEO_ORIGIN) >> shift & 0xffff;
        let first = (origin * UNITY_STEP + step / 2) / step + half(VIDEO_PLACE);
        let last = extent.checked_sub(1)? * UNITY_STEP;
        let length = last.saturating_sub(half(VIDEO_PHASE) * 32) / step + 1;
        (length <= 8192).then_some((first, step, length))
    }
    /// Whether the video plane is shown. A plane whose words are all zero
    /// (format, size and buffer) is not yet programmed: the firmware enables
    /// the output (0x1010101) before REC sets it up.
    pub fn video_shown(&self) -> bool {
        self.word(CONTROL) & VIDEO_ENABLE != 0
            && (self.word(VIDEO_FORMAT) != 0
                || self.word(VIDEO_SIZE) != 0
                || self.word(VIDEO_BUFFER) != 0)
    }
    /// The enabled OSD windows as bit k for window k, or none while the OSD
    /// group is off.
    pub fn layers_shown(&self) -> u32 {
        if self.word(CONTROL) & OSD_ENABLE == 0 {
            return 0;
        }
        let enable = self.word(WINDOW_ENABLE);
        (0..4)
            .filter(|k| enable & 1 << (4 * k) != 0)
            .fold(0, |bits, k| bits | 1 << k)
    }
    /// The shown windows from the bottom up. Windows the map names come in
    /// map order, slot 0 last (on top). An enabled window the map doesn't
    /// name goes beneath them in window order; that case has not been seen
    /// on a camera. `None` for map nibbles past window 3.
    fn window_order(&self) -> Option<Vec<usize>> {
        let shown = self.layers_shown();
        let map = self.word(WINDOW_ENABLE) >> 16;
        let mut top_down = Vec::new();
        for slot in 0..4 {
            let window = (map >> (4 * slot) & 0xf) as usize;
            if window > 3 {
                return None;
            }
            if shown & 1 << window != 0 && !top_down.contains(&window) {
                top_down.push(window);
            }
        }
        for window in 0..4 {
            if shown & 1 << window != 0 && !top_down.contains(&window) {
                top_down.push(window);
            }
        }
        top_down.reverse();
        Some(top_down)
    }
    /// Composite the video layer and the enabled OSD layers; `Ok(None)` when
    /// no layer is enabled.
    ///
    /// The output size (+0x014) is the active area the panel reads each frame.
    /// A plane larger than it shows its top-left part: rows and columns past the
    /// active area are not fetched. The X-T20 2.11 VIEW MODE switch from the EVF
    /// back to the rear screen produces this: the firmware writes the rear
    /// screen's timing (720 x 480) and re-enables the OSD group in one step,
    /// while the plane sizes still hold the EVF's 1024 x 768 (OSD) and
    /// 1024 x 682 (video) until its next commit, and a frame is scanned in
    /// between. The law is inferred from that sequence, not measured on the
    /// panel.
    // Err(()) only says the layer setup is unsupported; callers fall back without a reason.
    #[allow(clippy::result_unit_err)]
    pub fn compose(
        &self,
        mut read: impl FnMut(u64, usize) -> Result<Vec<u8>, String>,
    ) -> Result<Option<(u32, u32, Vec<u8>, u64)>, ()> {
        let Some((capture, top)) =
            self.capture(None, |address, len, _| read(address, len).map(Some))?
        else {
            return Ok(None);
        };
        Ok(Some((
            capture.width,
            capture.height,
            capture.render()?,
            top,
        )))
    }

    /// Sample the planes once. The reported source address is separate from
    /// the pixel inputs so a buffer flip can reuse identical rendered pixels.
    /// The reader can return `None` after matching a supplied previous span.
    #[allow(clippy::result_unit_err)]
    pub fn capture(
        &self,
        previous: Option<&Capture>,
        mut read: impl FnMut(u64, usize, Option<&[u8]>) -> Result<Option<Vec<u8>>, String>,
    ) -> Result<Option<(Capture, u64)>, ()> {
        let Some(plan) = self.plan()? else {
            return Ok(None);
        };
        let mut capture = Capture {
            width: plan.width,
            height: plan.height,
            video: None,
            window: None,
            layers: Vec::new(),
        };
        if let Some(PlannedVideo {
            buffer,
            plane,
            window,
        }) = plan.video
        {
            capture.window = window;
            capture.video = Some(
                raster::capture(
                    |offset, count| {
                        read(buffer + offset, count, None)?
                            .ok_or_else(|| "missing video plane bytes".into())
                    },
                    plane,
                    plan.width,
                    plan.height,
                )
                .map_err(|_| ())?,
            );
        }
        for planned in plan.layers {
            let previous = previous
                .and_then(|frame| frame.layers.get(capture.layers.len()))
                .map(|layer| &layer.pixels)
                .filter(|pixels| pixels.len() == planned.len);
            let pixels = match read(
                planned.buffer,
                planned.len,
                previous.map(|pixels| pixels.as_slice()),
            )
            .map_err(|_| ())?
            {
                Some(bytes) => Arc::new(bytes),
                None => previous.cloned().ok_or(())?,
            };
            capture.layers.push(Layer {
                width: planned.width,
                stride: planned.stride,
                rows: planned.rows,
                pixels,
            });
        }
        Ok(Some((capture, plan.source)))
    }

    /// The active picture's extent, enabled OSD windows and highest source
    /// address, validated from the output words without reading guest RAM.
    #[allow(clippy::result_unit_err)]
    pub fn outline(&self) -> Result<Option<Outline>, ()> {
        let Some(plan) = self.plan()? else {
            return Ok(None);
        };
        Ok(Some(Outline {
            width: plan.width,
            height: plan.height,
            layers: self.layers_shown(),
            source: plan.source,
        }))
    }

    fn plan(&self) -> Result<Option<Plan>, ()> {
        let video = self.video_shown();
        let enable = self.layers_shown();
        if enable == 0 && !video {
            return Ok(None);
        }
        if enable != 0 && self.word(GROUP_MODE) & 7 != GROUP_MODE_STOCK {
            return Err(());
        }
        let order = self.window_order().ok_or(())?;
        let (width, height) = Self::extent(self.word(OUTPUT_SIZE)).ok_or(())?;
        let mut source = 0;
        let mut planned_video = None;
        if video {
            let (w, h) = Self::extent(self.word(VIDEO_SIZE)).ok_or(())?;
            let buffer = u64::from(self.word(VIDEO_BUFFER));
            // The video path can be on with no plane committed: the X-T20's
            // update page switches bit 2 of +0x000 on while +0x02c and +0x030
            // both stay zero, and the layers then compose over black. A plane
            // with only one of them set is still refused.
            // A plane larger than the output is clipped to the output's active
            // area (see `compose`).
            let committed = self.word(VIDEO_SIZE) != 0 || buffer != 0;
            if committed && (self.word(VIDEO_FORMAT) != PACKED_422 || w & 1 != 0 || buffer & 3 != 0)
            {
                return Err(());
            }
            if committed {
                let skip = self.word(VIDEO_ROW_SKIP);
                if self.word(VIDEO_ORIGIN) & 0xf000_f000 != 0 || skip & !0x3fff != 0 {
                    return Err(());
                }
                let (work_x, step_x, work_width) = self.scaled(w, 16).ok_or(())?;
                let (work_y, step_y, work_height) = self.scaled(h, 0).ok_or(())?;
                if step_y > UNITY_STEP
                    && (w > REDUCED_COLUMNS || w * step_y / UNITY_STEP > REDUCED_ROW_PIXELS)
                {
                    return Err(());
                }
                let window = if self.word(VIDEO_WINDOW_SIZE) == 0 {
                    None
                } else {
                    let (x, y) = Self::extent(self.word(VIDEO_WINDOW_ORIGIN))
                        .map(|(x, y)| (x - 1, y - 1))
                        .ok_or(())?;
                    let (w, h) = Self::extent(self.word(VIDEO_WINDOW_SIZE)).ok_or(())?;
                    Some([x..x + w, y..y + h])
                };
                planned_video = Some(PlannedVideo {
                    buffer,
                    plane: Plane {
                        address: 0,
                        stride: (w + skip) * 2,
                        source_x: 0,
                        source_y: 0,
                        source_width: w,
                        source_height: h,
                        sampling: (step_x != UNITY_STEP || step_y != UNITY_STEP)
                            .then_some([step_x, step_y]),
                        work_x,
                        work_y,
                        work_width,
                        work_height,
                        order: PixelOrder::YyCbCr,
                        alpha: Default::default(),
                        plane_alpha: 255,
                        flip_x: false,
                        flip_y: false,
                        zebra: None,
                    },
                    window,
                });
                source = buffer;
            }
        }
        let mut layers = Vec::with_capacity(order.len());
        for layer in order {
            let at = |offset: u64| offset + 4 * layer as u64;
            let (w, h) = Self::extent(self.word(at(LAYER_SIZE))).ok_or(())?;
            let buffer = u64::from(self.word(at(LAYER_BUFFER)));
            if self.word(at(LAYER_ORIGIN)) != 0 || buffer & 3 != 0 {
                return Err(());
            }
            let width = w as usize;
            let stride = width + self.word(at(ROW_SKIP)) as usize;
            let rows = h.min(height) as usize;
            let len = (stride * (rows - 1) + width) * 4;
            layers.push(PlannedLayer {
                buffer,
                width,
                stride,
                rows,
                len,
            });
            source = buffer;
        }
        Ok(Some(Plan {
            width,
            height,
            video: planned_video,
            layers,
            source,
        }))
    }
}

/// Geometry of an active output that needs no pixel reads.
pub struct Outline {
    pub width: u32,
    pub height: u32,
    pub layers: u32,
    pub source: u64,
}

struct Plan {
    width: u32,
    height: u32,
    video: Option<PlannedVideo>,
    layers: Vec<PlannedLayer>,
    source: u64,
}

struct PlannedVideo {
    buffer: u64,
    plane: Plane,
    /// The columns and rows that show video.
    window: Option<[std::ops::Range<u32>; 2]>,
}

struct PlannedLayer {
    buffer: u64,
    width: usize,
    stride: usize,
    rows: usize,
    len: usize,
}

impl Capture {
    pub fn extent(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// The composed picture as red, green, blue, alpha bytes: the video
    /// layer, then the OSD windows over it with straight alpha. Windows do
    /// not blend with each other: within a window's extent the windows below
    /// it are hidden, and its clear pixels show the video layer. An X-T20 2.11
    /// rear LCD (2026-12-05) with an opaque full-screen window 1 below a
    /// window 0 that covers the top rows shows the video layer, not window 1,
    /// through window 0's clear pixels. OSD buffers
    /// hold alpha, blue, green, red bytes. An X-T20 2.11 in REC (2026-12-03)
    /// stores its aperture readout, blue on the screen, as `[255, 255, 200,
    /// 140]`, a translucent shadow as `[86, 0, 0, 0]`, and translucent grey
    /// as `[106, 118, 118, 118]`, whose colour above its alpha rules out
    /// premultiplied pixels.
    #[allow(clippy::result_unit_err)]
    pub fn render(&self) -> Result<Vec<u8>, ()> {
        let (width, height) = self.extent();
        let mut rgba = vec![0; width as usize * height as usize * 4];
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
        if let Some(video) = &self.video {
            raster::composite_snapshot(video, width, height, &mut rgba).map_err(|_| ())?;
            if let Some([columns, rows]) = &self.window {
                let row_bytes = width as usize * 4;
                for (y, line) in (0..).zip(rgba.chunks_exact_mut(row_bytes)) {
                    for (x, pixel) in (0..).zip(line.as_chunks_mut::<4>().0) {
                        if !rows.contains(&y) || !columns.contains(&x) {
                            *pixel = [0, 0, 0, 255];
                        }
                    }
                }
            }
        }
        // The video-only picture, restored under each window that covers a
        // lower one.
        let base = (self.layers.len() > 1).then(|| rgba.clone());
        for (n, layer) in self.layers.iter().enumerate() {
            let shown_w = layer.width.min(width as usize);
            for y in 0..layer.rows {
                let row = &layer.pixels[y * layer.stride * 4..][..shown_w * 4];
                let at = y * width as usize * 4;
                let line = &mut rgba[at..][..shown_w * 4];
                if let Some(base) = base.as_ref().filter(|_| n > 0) {
                    line.copy_from_slice(&base[at..][..shown_w * 4]);
                }
                let (source, tail) = row.as_chunks::<4>().0.as_chunks::<16>();
                let (destination, tail_out) = line.as_chunks_mut::<4>().0.as_chunks_mut::<16>();
                for (out, src) in destination.iter_mut().zip(source) {
                    if *src != [[0; 4]; 16] {
                        blend_osd(out, src);
                    }
                }
                blend_osd(tail_out, tail);
            }
        }
        Ok(rgba)
    }
}

/// Blend straight-alpha OSD pixels, stored alpha, blue, green, red, over
/// red, green, blue, alpha output pixels.
fn blend_osd(output: &mut [[u8; 4]], source: &[[u8; 4]]) {
    for (out, src) in output.iter_mut().zip(source) {
        let [alpha, blue, green, red] = *src;
        match alpha {
            0 => {}
            255 => *out = [red, green, blue, 255],
            _ => {
                let a = u32::from(alpha);
                for (n, value) in [red, green, blue].into_iter().enumerate() {
                    let value = u32::from(value) * a + u32::from(out[n]) * (255 - a);
                    out[n] = ((value + 127) / 255) as u8;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: [u8; 4] = [255, 0, 0, 255];
    const BLUE: [u8; 4] = [255, 255, 0, 0];
    const CLEAR: [u8; 4] = [0; 4];

    /// Compose a 2 x 2 output over black from `words` and OSD pixels stored
    /// at `ram[0..]`, as red, green, blue, alpha pixels.
    fn compose(words: &[(u64, u32)], ram: &[[u8; 4]]) -> Result<Vec<[u8; 4]>, ()> {
        let mut all: BTreeMap<u64, u32> = [
            (CONTROL, OSD_ENABLE),
            (OUTPUT_SIZE, 0x1_0001),
            (GROUP_MODE, 1),
        ]
        .into();
        all.extend(words.iter().copied());
        let bytes = ram.concat();
        let (_, _, rgba, _) = Decoder { words: &all }
            .compose(|address, len| Ok(bytes[address as usize..][..len].to_vec()))?
            .unwrap();
        Ok(rgba.as_chunks::<4>().0.to_vec())
    }

    #[test]
    fn the_window_map_orders_windows_and_a_window_hides_those_below_it() {
        // Window 0: 2 x 1 at 0, clear then red. Window 1: 2 x 2 opaque blue at 8.
        let ram = [CLEAR, RED, BLUE, BLUE, BLUE, BLUE];
        let windows = [
            (LAYER_SIZE, 0x1_0000),
            (LAYER_BUFFER, 0),
            (LAYER_SIZE + 4, 0x1_0001),
            (LAYER_BUFFER + 4, 8),
        ];
        let black = [0, 0, 0, 255];
        let blue = [0, 0, 255, 255];
        // Window 0 in slot 0, on top. Its clear pixel shows the black
        // background, not window 1.
        let ordered = [&windows[..], &[(WINDOW_ENABLE, 0x0010_0011)]].concat();
        assert_eq!(
            compose(&ordered, &ram),
            Ok(vec![black, [255, 0, 0, 255], blue, blue])
        );
        // Slots 0 and 1 swapped: window 1 on top.
        let swapped = [&windows[..], &[(WINDOW_ENABLE, 0x0001_0011)]].concat();
        assert_eq!(compose(&swapped, &ram), Ok(vec![blue; 4]));
        // A map that names no window above 0 keeps window 0 on top.
        let zero = [&windows[..], &[(WINDOW_ENABLE, 0x11)]].concat();
        assert_eq!(compose(&zero, &ram), compose(&ordered, &ram));
        // Map nibbles past window 3 are not modeled.
        let bad = [&windows[..], &[(WINDOW_ENABLE, 0x0004_0011)]].concat();
        assert_eq!(compose(&bad, &ram), Err(()));
    }

    #[test]
    fn the_video_plane_sits_at_its_origin_over_black() {
        // One white 2 x 1 video line on a 4 x 3 output, as the viewfinder
        // centers a picture that is not as high as the panel.
        let words = |origin| {
            BTreeMap::from([
                (CONTROL, VIDEO_ENABLE),
                (OUTPUT_SIZE, 0x3_0002),
                (VIDEO_FORMAT, PACKED_422),
                (VIDEO_ORIGIN, origin),
                (VIDEO_SIZE, 0x1_0000),
                (VIDEO_BUFFER, 0x40),
            ])
        };
        let compose = |origin| {
            Decoder {
                words: &words(origin),
            }
            .compose(|_, len| Ok([235, 235, 128, 128][..len].to_vec()))
            .map(|frame| frame.unwrap().2.as_chunks::<4>().0.to_vec())
        };
        let (black, white) = ([0, 0, 0, 255], [255; 4]);
        let at = |first: usize| {
            let mut out = vec![black; 12];
            out[first..first + 2].fill(white);
            Ok(out)
        };
        assert_eq!(compose(0), at(0));
        assert_eq!(compose(0x0_0001), at(4));
        assert_eq!(compose(0x2_0002), at(10));
        assert_eq!(compose(0x1000), Err(()));
    }

    #[test]
    fn the_output_is_black_outside_the_video_window() {
        // A white 2 x 4 plane on an output of its size.
        let compose = |origin, size| {
            Decoder {
                words: &BTreeMap::from([
                    (CONTROL, VIDEO_ENABLE),
                    (OUTPUT_SIZE, 0x1_0003),
                    (VIDEO_FORMAT, PACKED_422),
                    (VIDEO_WINDOW_ORIGIN, origin),
                    (VIDEO_WINDOW_SIZE, size),
                    (VIDEO_SIZE, 0x1_0003),
                    (VIDEO_BUFFER, 0x40),
                ]),
            }
            .compose(|_, len| Ok([235, 235, 128, 128].repeat(len / 4)))
            .map(|frame| {
                let rgba = frame.unwrap().2;
                rgba.chunks(4).map(|pixel| pixel[0]).collect::<Vec<_>>()
            })
        };
        assert_eq!(compose(0, 0), Ok(vec![255; 8]));
        assert_eq!(compose(0, 0x1_0003), Ok(vec![255; 8]));
        assert_eq!(
            compose(1, 0x1_0001),
            Ok(vec![0, 0, 255, 255, 255, 255, 0, 0])
        );
        assert_eq!(compose(0x1_0000, 0x3), Ok([0, 255].repeat(4)));
        assert_eq!(compose(0x1000, 0x1_0003), Err(()));
    }

    #[test]
    fn the_scaler_shortens_the_video_plane_by_its_step() {
        // A desqueeze on the two X-H1 2.15 outputs: 1.33x keeps 361 of 480
        // and 641 of 852 rows.
        let axis = |extent, step, phase, origin, place| {
            Decoder {
                words: &BTreeMap::from([
                    (VIDEO_STEP, step),
                    (VIDEO_PHASE, phase),
                    (VIDEO_ORIGIN, origin),
                    (VIDEO_PLACE, place),
                ]),
            }
            .scaled(extent, 0)
        };
        // The rows an X-H1 2.15 showed on 2026-12-23: the origin counts
        // source rows.
        assert_eq!(axis(480, 0x1000_1546, 0x2c, 59, 0), Some((44, 0x1546, 361)));
        assert_eq!(axis(480, 0x1000_1546, 0x2c, 78, 0), Some((59, 0x1546, 361)));
        assert_eq!(
            axis(852, 0x1000_1544, 0x30, 159, 0),
            Some((120, 0x1544, 641))
        );
        // Its viewfinder while focusing: 426 rows stretched to 852 at row 54.
        assert_eq!(axis(426, 0x1000_07fb, 0x44, 0, 54), Some((54, 0x7fb, 852)));
        // Unprogrammed and 1:1 keep the size.
        assert_eq!(axis(480, 0, 0, 0, 0), Some((0, 0x1000, 480)));
        assert_eq!(axis(852, 0x1000_1000, 0, 54, 0), Some((54, 0x1000, 852)));

        // Four gray rows at step 2 show rows 0 and 2, one row down.
        let words = BTreeMap::from([
            (CONTROL, VIDEO_ENABLE),
            (OUTPUT_SIZE, 0x1_0003),
            (VIDEO_FORMAT, PACKED_422),
            (VIDEO_ORIGIN, 2),
            (VIDEO_SIZE, 0x1_0003),
            (VIDEO_BUFFER, 0x40),
            (VIDEO_STEP, 0x1000_2000),
        ]);
        let luma = [16, 60, 126, 235];
        let (_, _, rgba, _) = Decoder { words: &words }
            .compose(|address, len| {
                let row = (address - 0x40) as usize / 4;
                Ok([luma[row], luma[row], 128, 128][..len].to_vec())
            })
            .unwrap()
            .unwrap();
        let rows: Vec<u8> = rgba.chunks(8).map(|row| row[0]).collect();
        assert_eq!(rows, [0, 0, 128, 0]);
    }

    #[test]
    fn video_rows_are_width_plus_row_skip_pixels_apart() {
        // Two 2-pixel rows of a buffer 4 pixels wide, whose other half is
        // white.
        let words = BTreeMap::from([
            (CONTROL, VIDEO_ENABLE),
            (OUTPUT_SIZE, 0x1_0001),
            (VIDEO_FORMAT, PACKED_422),
            (VIDEO_SIZE, 0x1_0001),
            (VIDEO_BUFFER, 0x40),
            (VIDEO_ROW_SKIP, 2),
        ]);
        let ram = [
            16, 16, 128, 128, 235, 235, 128, 128, 126, 126, 128, 128, 235, 235, 128, 128,
        ];
        let (_, _, rgba, _) = Decoder { words: &words }
            .compose(|address, len| Ok(ram[address as usize - 0x40..][..len].to_vec()))
            .unwrap()
            .unwrap();
        let rows: Vec<u8> = rgba.chunks(8).map(|row| row[0]).collect();
        assert_eq!(rows, [0, 128]);
    }

    #[test]
    fn a_shortened_plane_is_refused_past_what_a_camera_kept_up_with() {
        // X-H1 2.15 pictures: the rear screen at 1.33x and 2x is steady, both
        // viewfinder sizes at 1.33x shake (2026-12-23 and 2026-12-28).
        let compose = |size, step| {
            Decoder {
                words: &BTreeMap::from([
                    (CONTROL, VIDEO_ENABLE),
                    (OUTPUT_SIZE, 0x4ff_03bf),
                    (VIDEO_FORMAT, PACKED_422),
                    (VIDEO_SIZE, size),
                    (VIDEO_BUFFER, 0x40),
                    (VIDEO_STEP, step),
                ]),
            }
            .compose(|_, len| Ok(vec![128; len]))
            .is_ok()
        };
        assert!(compose(0x2cf_01df, 0x1000_1546));
        assert!(compose(0x2cf_01df, 0x1000_2000));
        assert!(!compose(0x2cf_01df, 0x1000_2400));
        assert!(!compose(0x43f_02cf, 0x1000_1549));
        assert!(!compose(0x4ff_0353, 0x1000_1544));
        assert!(compose(0x4ff_0353, 0x1000_1000));
        assert!(compose(0x4ff_01a9, 0x1000_0aa0));
    }

    #[test]
    fn rows_are_width_plus_row_skip_pixels_apart() {
        // A 2 x 2 window with row skip 1: rows start 3 pixels apart.
        let ram = [RED, BLUE, CLEAR, BLUE, RED];
        let words = [
            (WINDOW_ENABLE, 1),
            (LAYER_SIZE, 0x1_0001),
            (LAYER_BUFFER, 0),
            (ROW_SKIP, 1),
        ];
        let (red, blue) = ([255, 0, 0, 255], [0, 0, 255, 255]);
        assert_eq!(compose(&words, &ram), Ok(vec![red, blue, blue, red]));
    }

    #[test]
    fn windows_are_enabled_by_the_window_enable_word_in_the_stock_group_mode() {
        let ram = [RED; 4];
        let window = [(LAYER_SIZE, 0x1_0001), (LAYER_BUFFER, 0)];
        let red = [255, 0, 0, 255];
        let enabled = [&window[..], &[(WINDOW_ENABLE, 1)]].concat();
        assert_eq!(compose(&enabled, &ram), Ok(vec![red; 4]));
        // The group mode word does not enable windows.
        let all: BTreeMap<u64, u32> = [
            (CONTROL, OSD_ENABLE),
            (OUTPUT_SIZE, 0x1_0001),
            (GROUP_MODE, 3),
        ]
        .into();
        assert_eq!(Decoder { words: &all }.layers_shown(), 0);
        // Group modes other than 1 are not modeled.
        let mode_3 = [&enabled[..], &[(GROUP_MODE, 3)]].concat();
        assert_eq!(compose(&mode_3, &ram), Err(()));
    }

    #[test]
    fn osd_pixels_are_alpha_blue_green_red_with_straight_alpha() {
        // X-T20 2.11 REC samples over green: the blue aperture readout, a
        // translucent shadow and translucent grey.
        let mut out = [[0, 255, 0, 255]; 4];
        blend_osd(
            &mut out,
            &[
                [255, 255, 200, 140],
                [86, 0, 0, 0],
                [106, 118, 118, 118],
                [0, 9, 9, 9],
            ],
        );
        assert_eq!(
            out,
            [
                [140, 200, 255, 255],
                [0, 169, 0, 255],
                [49, 198, 49, 255],
                [0, 255, 0, 255]
            ]
        );
    }
}
