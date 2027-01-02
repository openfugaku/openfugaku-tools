//! Image sensor part supplied by external RGB/RAW frames. CFA, dimensions,
//! black level, active image area and reference white are body data. The RGB spectral response
//! is a declared linear sRGB approximation, not measured sensor calibration.
//! RGB light maps to the active image area; explicit RAW spans the clock raster.
use fujimod_emulator_devices::parts::optics::ApertureHandle;
use fujimod_emulator_image_formation::exposure::{ExposedFrame, SampleOffsets};
use fujimod_emulator_image_processing::raw::{Cfa, Packing};
use fujimod_emulator_imaging::exposure::{Calibration, ExposureHandle};
use fujimod_emulator_imaging::scene::{Frame, FrameEdge, FramePixels, SensorFramesHandle};
use serde::{Deserialize, Serialize};
use std::{ops::Range, sync::Arc};
pub trait Controls: Send {
    fn checkpoint(&self) -> Result<fujimod_emulator_devices::checkpoint::Checkpoint, String>;
    fn validate_checkpoint(
        &self,
        saved: &fujimod_emulator_devices::checkpoint::Checkpoint,
    ) -> Result<(), String>;
    fn restore_checkpoint(
        &mut self,
        saved: &fujimod_emulator_devices::checkpoint::Checkpoint,
    ) -> Result<(), String>;
    fn fingerprint(&self) -> serde_json::Value;

    fn command(&mut self, bytes: &[u8]) -> Result<(), String>;
    /// Complete one physical exposure/readout edge before sampling its pixels.
    /// Returns whether the readout carries a valid frame.
    fn frame(&mut self) -> Result<bool, String>;
    fn preview_view(
        &self,
        horizontal: [usize; 2],
    ) -> Result<Option<fujimod_emulator_imaging::scene::view::View>, String>;
    fn timing(
        &mut self,
        horizontal: u32,
        vertical: u32,
        shutter_drive: Option<u64>,
    ) -> Result<(), String>;
    fn save(&self) -> serde_json::Value;
    fn restore(&mut self, state: &serde_json::Value) -> Result<(), String>;
    /// Whether a frame that carries a RAW capture publishes its frame edge
    /// when that RAW readout completes rather than when the frame starts.
    fn edge_at_raw_readout_end(&self) -> bool {
        false
    }
    /// Whether frames are still withheld after a drive-mode change.
    fn syncing(&self) -> bool {
        false
    }
    /// Whether the sensor reads out under global reset, as for a still.
    fn global_reset(&self) -> bool {
        false
    }
    /// Guest ticks for a span of sensor pixel clocks, when the sensor drives
    /// a frame clock. Receiver comparators place their points with it.
    fn pixel_clock_ticks(&self, _clocks: u64) -> Option<u64> {
        None
    }
    /// A receiver comparator output fired at this guest tick.
    fn comparator_edge(&mut self, _output: usize, _tick: u64) -> Result<(), String> {
        Ok(())
    }
    /// Whether the published exposure integrated behind a closed shutter, as
    /// a long-exposure dark frame does: its pixels receive no light.
    fn shutter_closed(&self) -> bool {
        false
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Options {
    pub width: usize,
    pub height: usize,
    pub image_area: [usize; 4],
    pub cfa: Vec<u8>,
    pub black: u16,
    pub full_scale: u16,
    pub reference_white: [u16; 3],
}
#[derive(PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Configuration {
    width: usize,
    height: usize,
    image_area: [usize; 4],
    cfa: Cfa,
    black: u16,
    linear: Vec<u16>,
    radiometry: Option<Calibration>,
    projection: Option<fujimod_emulator_imaging::optics::Spec>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    configuration: Configuration,
    controls: bool,
    exposed: bool,
}
pub struct Sensor {
    pub width: usize,
    pub height: usize,
    pub image_area: [usize; 4],
    pub frames: SensorFramesHandle,
    cfa: Cfa,
    black: u16,
    linear: [[u16; 256]; 3],
    controls: Option<Box<dyn Controls>>,
    radiometry: Option<(Calibration, ExposureHandle, ApertureHandle)>,
    exposed: Option<ExposedFrame>,
    projection: Option<fujimod_emulator_image_formation::optics::Projection>,
}
/// A validated readout from one accepted exposure. It retains immutable image
/// inputs, never the live sensor, controller, frame clock, or exposure handles.
pub struct FrozenReadout {
    width: usize,
    height: usize,
    image_area: [usize; 4],
    cfa: Cfa,
    black: u16,
    linear: [[u16; 256]; 3],
    frame: Arc<Frame>,
    exposed: Option<ExposedFrame>,
    radiometric: bool,
    packing: Packing,
    window: [usize; 4],
    samples: Option<([usize; 2], SampleOffsets)>,
}
impl Sensor {
    pub fn new(options: Options, frames: SensorFramesHandle) -> Result<Self, String> {
        if options.width < 2
            || !options.width.is_multiple_of(2)
            || options.height == 0
            || options.width > 8192
            || options.height > 8192
            || options.width * options.height > 32_000_000
            || options.reference_white.contains(&0)
            || options.full_scale == 0
        {
            return Err("sensor geometry/response is invalid".into());
        }
        let [left, top, width, height] = options.image_area;
        if width == 0
            || height == 0
            || left
                .checked_add(width)
                .is_none_or(|end| end > options.width)
            || top
                .checked_add(height)
                .is_none_or(|end| end > options.height)
        {
            return Err("sensor image area exceeds physical raster".into());
        }
        let linear = std::array::from_fn(|c| {
            std::array::from_fn(|i| {
                let s = i as f64 / 255.;
                let v = if s <= 0.04045 {
                    s / 12.92
                } else {
                    libm::pow((s + 0.055) / 1.055, 2.4)
                };
                libm::rint(v * options.full_scale as f64 * 256. / options.reference_white[c] as f64)
                    .clamp(0., 65535. - options.black as f64) as u16
            })
        });
        Ok(Self {
            width: options.width,
            height: options.height,
            image_area: options.image_area,
            frames,
            cfa: Cfa::new(options.cfa)?,
            black: options.black,
            linear,
            controls: None,
            radiometry: None,
            exposed: None,
            projection: None,
        })
    }
    pub fn attach_controls(
        &mut self,
        controls: Box<dyn Controls>,
        calibration: Calibration,
        exposure: ExposureHandle,
        aperture: ApertureHandle,
    ) -> Result<(), String> {
        self.radiometry = Some((calibration.validate()?, exposure, aperture));
        self.controls = Some(controls);
        Ok(())
    }
    /// Attach controls that have no declared radiometry. Readouts keep the
    /// declared linear response from the scene frame, as without controls.
    pub fn attach_register_controls(&mut self, controls: Box<dyn Controls>) {
        self.controls = Some(controls);
    }
    pub fn attach_projection(
        &mut self,
        projection: fujimod_emulator_image_formation::optics::Projection,
    ) {
        self.projection = Some(projection);
    }
    pub fn syncing(&self) -> bool {
        self.controls.as_ref().is_some_and(|c| c.syncing())
    }
    pub fn global_reset(&self) -> bool {
        self.controls.as_ref().is_some_and(|c| c.global_reset())
    }
    pub fn edge_at_raw_readout_end(&self) -> bool {
        self.controls
            .as_ref()
            .is_some_and(|c| c.edge_at_raw_readout_end())
    }
    pub fn pixel_clock_ticks(&self, clocks: u64) -> Option<u64> {
        self.controls
            .as_ref()
            .and_then(|c| c.pixel_clock_ticks(clocks))
    }
    pub fn comparator_edge(&mut self, output: usize, tick: u64) -> Result<(), String> {
        self.controls
            .as_mut()
            .map_or(Ok(()), |c| c.comparator_edge(output, tick))
    }
    pub fn command(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.controls.as_mut().map_or(Ok(()), |c| c.command(bytes))
    }
    pub fn timing(
        &mut self,
        horizontal: u32,
        vertical: u32,
        shutter_drive: Option<u64>,
    ) -> Result<(), String> {
        self.controls
            .as_mut()
            .map_or(Ok(()), |c| c.timing(horizontal, vertical, shutter_drive))
    }
    fn configuration(&self) -> Configuration {
        Configuration {
            width: self.width,
            height: self.height,
            image_area: self.image_area,
            cfa: self.cfa.clone(),
            black: self.black,
            linear: self.linear.iter().flatten().copied().collect(),
            radiometry: self.radiometry.as_ref().map(|r| r.0),
            projection: self.projection.as_ref().map(|p| p.spec().clone()),
        }
    }
    pub fn checkpoint(&self) -> Result<fujimod_emulator_devices::checkpoint::Checkpoint, String> {
        let mut children = Vec::new();
        if let Some(controls) = &self.controls {
            children.push(controls.checkpoint()?);
        }
        if let Some(exposed) = &self.exposed {
            children.push(exposed.checkpoint()?);
        }
        Ok(fujimod_emulator_devices::checkpoint::Checkpoint::encode(
            "image-sensor",
            &Snapshot {
                configuration: self.configuration(),
                controls: self.controls.is_some(),
                exposed: self.exposed.is_some(),
            },
        )?
        .with_children(children))
    }
    pub fn validate_checkpoint(
        &self,
        saved: &fujimod_emulator_devices::checkpoint::Checkpoint,
    ) -> Result<(), String> {
        let Snapshot {
            configuration,
            controls,
            exposed,
        } = saved.decode("image-sensor")?;
        if configuration != self.configuration()
            || controls != self.controls.is_some()
            || exposed && self.radiometry.is_none()
            || saved.children().len() != usize::from(controls) + usize::from(exposed)
            || !saved.blobs().is_empty()
        {
            return Err("image sensor checkpoint wiring or extent differs".into());
        }
        if let Some(controls) = &self.controls {
            controls.validate_checkpoint(&saved.children()[0])?;
        }
        if exposed {
            ExposedFrame::from_checkpoint(&saved.children()[usize::from(controls)])?;
        }
        Ok(())
    }
    pub fn restore_checkpoint(
        &mut self,
        saved: &fujimod_emulator_devices::checkpoint::Checkpoint,
    ) -> Result<(), String> {
        self.validate_checkpoint(saved)?;
        let Snapshot {
            controls, exposed, ..
        } = saved.decode("image-sensor")?;
        let frame = if exposed {
            Some(ExposedFrame::from_checkpoint(
                &saved.children()[usize::from(controls)],
            )?)
        } else {
            None
        };
        if let Some(controls) = &mut self.controls {
            controls.restore_checkpoint(&saved.children()[0])?;
        }
        self.exposed = frame;
        Ok(())
    }
    pub fn fingerprint(&self) -> serde_json::Value {
        let linear: Vec<u16> = self.linear.iter().flatten().copied().collect();
        serde_json::json!({"width":self.width,"height":self.height,"image_area":self.image_area,"cfa":self.cfa,"black":self.black,
            "linear":fujimod_emulator_devices::state::words16(&linear),"radiometry":self.radiometry.as_ref().map(|r|r.0),"frames":self.frames.lock().unwrap().fingerprint(),
            "projection":self.projection.as_ref().map(|p|p.spec()),"controls":self.controls.as_ref().map(|c|c.fingerprint()),"exposed":self.exposed.as_ref().map(|e|e.fingerprint())})
    }
    pub fn controls(&self) -> serde_json::Value {
        serde_json::json!({"controller":self.controls.as_ref().map(|c|c.save()),
            "latched":self.exposed.as_ref().map(|e|(e.exposure,e.aperture_squared,e.focus_shift_mm,e.shutter_closed()))})
    }
    pub fn restore_controls(&mut self, state: &serde_json::Value) -> Result<(), String> {
        if let Some(c) = &mut self.controls {
            c.restore(state.get("controller").ok_or("missing sensor controller")?)?;
        }
        self.exposed = if let Some(sample) = state.get("latched").filter(|v| !v.is_null()) {
            let (exposure, aperture, focus, closed): (_, _, Option<f64>, bool) =
                serde_json::from_value(sample.clone()).map_err(|e| e.to_string())?;
            let calibration = self
                .radiometry
                .as_ref()
                .ok_or("unexpected radiometric exposure")?
                .0;
            let mut frame = ExposedFrame::from_frame(
                self.frames.lock().unwrap().latched.clone(),
                exposure,
                aperture,
                calibration,
            )?;
            if closed {
                frame = frame.close_shutter()?;
            }
            if let Some(focus) = focus {
                if self.projection.is_none() {
                    return Err("sampled focus has no optical projection".into());
                }
                frame.focus_shift_mm = Some(focus);
            }
            Some(frame)
        } else {
            None
        };
        Ok(())
    }
    pub fn physical_exposure(&self) -> Option<serde_json::Value> {
        self.exposed.as_ref().map(|e| {
            let mut state = e.physical_state();
            state["controller"] = self.controls.as_ref().map(|c| c.save()).unwrap_or_default();
            state
        })
    }
    pub fn preview_view(&mut self, horizontal: [usize; 2]) -> Result<(), String> {
        if let Some(controls) = &self.controls {
            self.frames
                .lock()
                .map_err(|_| "sensor frame poisoned")?
                .view = controls.preview_view(horizontal)?;
        }
        Ok(())
    }
    pub fn latch(&mut self, tick: u64) -> Result<Option<FrameEdge>, String> {
        let valid = match &mut self.controls {
            Some(controls) => controls.frame()?,
            None => true,
        };
        // The controller still advances integration during sync acquisition,
        // but no completed readout exists for RAW or live statistics yet.
        if !valid {
            return Ok(None);
        }
        if let Some((calibration, exposure, aperture)) = &self.radiometry {
            let closed = self.controls.as_ref().is_some_and(|c| c.shutter_closed());
            self.exposed = ExposedFrame::capture(&self.frames, exposure, aperture, *calibration)?
                .map(|frame| {
                    if closed {
                        frame.close_shutter()
                    } else {
                        Ok(frame)
                    }
                })
                .transpose()?;
            if let (Some(projection), Some(frame)) = (&self.projection, &mut self.exposed) {
                frame.focus_shift_mm = Some(projection.focus()?);
            }
        }
        self.frames.lock().unwrap().latch(tick).map(Some)
    }
    pub fn freeze_readout(
        &mut self,
        packing: Packing,
        [left, top, width, height]: [usize; 4],
    ) -> Result<FrozenReadout, String> {
        if width == 0
            || width % 2 != 0
            || height == 0
            || left.checked_add(width).is_none_or(|v| v > self.width)
            || top.checked_add(height).is_none_or(|v| v > self.height)
        {
            return Err("sensor output window exceeds physical raster".into());
        }
        if let (Some(projection), Some(frame)) = (&self.projection, &mut self.exposed) {
            let [image_left, image_top, image_width, image_height] = self.image_area;
            let x0 = left.clamp(image_left, image_left + image_width);
            let x1 = (left + width).clamp(image_left, image_left + image_width);
            let y0 = top.clamp(image_top, image_top + image_height);
            let y1 = (top + height).clamp(image_top, image_top + image_height);
            projection.prepare_readout(
                frame,
                frame
                    .focus_shift_mm
                    .ok_or("RAW exposure has no sampled optical focus")?,
                [image_width, image_height],
                [x0 - image_left, y0 - image_top, x1 - x0, y1 - y0],
            )?;
        }
        if self.radiometry.is_some() && self.exposed.is_none() {
            return Err("RAW capture has no completed physical exposure".into());
        }
        let frame = self.frames.lock().unwrap().latched.clone();
        if matches!(frame.pixels, FramePixels::Mosaic { .. }) && self.radiometry.is_none() {
            return Err("mosaic scene input needs a radiometric sensor exposure".into());
        }
        let [image_left, image_top, image_width, image_height] = self.image_area;
        let x0 = left.clamp(image_left, image_left + image_width);
        let x1 = (left + width).clamp(image_left, image_left + image_width);
        let y0 = top.clamp(image_top, image_top + image_height);
        let y1 = (top + height).clamp(image_top, image_top + image_height);
        let samples = if self.radiometry.is_some()
            && !matches!(frame.pixels, FramePixels::Raw16(_))
            && x0 < x1
            && y0 < y1
        {
            self.exposed
                .as_ref()
                .and_then(|frame| {
                    frame.sample_offsets(
                        [image_width, image_height],
                        [x0 - image_left, y0 - image_top, x1 - x0, y1 - y0],
                        1,
                    )
                })
                .map(|samples| ([x0, y0], samples))
        } else {
            None
        };
        Ok(FrozenReadout {
            width: self.width,
            height: self.height,
            image_area: self.image_area,
            cfa: self.cfa.clone(),
            black: self.black,
            linear: self.linear,
            frame,
            exposed: self.exposed.clone(),
            radiometric: self.radiometry.is_some(),
            packing,
            window: [left, top, width, height],
            samples,
        })
    }
    pub fn encode(
        &mut self,
        packing: Packing,
        window: [usize; 4],
        out: &mut [u8],
    ) -> Result<(), String> {
        self.freeze_readout(packing, window)?.encode(out)
    }
}
impl FrozenReadout {
    fn encode(&self, out: &mut [u8]) -> Result<(), String> {
        let [_, _, width, height] = self.window;
        let packing = self.packing;
        if out.len() != packing.row_bytes(width) * height {
            return Err("sensor output buffer size".into());
        }
        self.write_rows(0..height, out);
        Ok(())
    }
    /// Buffer row jobs supply a bounded partition and its exact staging span.
    /// All modeled geometry, projection, and exposure errors were checked on
    /// the owner before freezing; row arithmetic has no fallible live inputs.
    pub fn write_rows(&self, rows: Range<usize>, out: &mut [u8]) {
        let [left, top, width, height] = self.window;
        let packing = self.packing;
        debug_assert!(rows.start <= rows.end && rows.end <= height);
        debug_assert_eq!(out.len(), packing.row_bytes(width) * rows.len());
        if let Some(([sample_left, sample_top], samples)) = &self.samples
            && *sample_left <= left
            && *sample_top <= top
            && left + width <= sample_left + samples.columns.len()
            && top + rows.end <= sample_top + samples.rows.len()
        {
            for (local_y, y) in rows.enumerate() {
                let y = top + y;
                let row = samples.rows[y - sample_top];
                for x in (0..width).step_by(2) {
                    let color = self.cfa.color(left + x, y);
                    let a = self.black.saturating_add(unsafe {
                        samples.channel_unchecked(
                            row,
                            samples.columns[left + x - sample_left],
                            color,
                        )
                    });
                    let color = self.cfa.color(left + x + 1, y);
                    let b = self.black.saturating_add(unsafe {
                        samples.channel_unchecked(
                            row,
                            samples.columns[left + x + 1 - sample_left],
                            color,
                        )
                    });
                    match packing {
                        Packing::U16 => {
                            let i = (local_y * width + x) * 2;
                            out[i..i + 2].copy_from_slice(&a.to_le_bytes());
                            out[i + 2..i + 4].copy_from_slice(&b.to_le_bytes());
                        }
                        Packing::Packed12 => {
                            let (a, b) = (a.min(4095), b.min(4095));
                            let i = (local_y * width + x) * 3 / 2;
                            out[i..i + 3].copy_from_slice(&[
                                a as u8,
                                ((a >> 8) | (b << 4)) as u8,
                                (b >> 4) as u8,
                            ]);
                        }
                    }
                }
            }
            return;
        }
        // Every other source is read a row at a time: a source position
        // depends on the column or the row alone.
        let f = &self.frame;
        let [area_left, area_top, area_width, area_height] = match (&self.samples, &f.pixels) {
            (Some(([left, top], s)), _) => [*left, *top, s.columns.len(), s.rows.len()],
            (None, FramePixels::Raw16(_)) => [0, 0, self.width, self.height],
            (None, _) => self.image_area,
        };
        let exposed = self.exposed.as_ref().filter(|_| self.radiometric);
        let position = |axis: usize, value: usize, grid: usize| match (&f.pixels, exposed) {
            (FramePixels::Rgb24(_) | FramePixels::Mosaic { .. }, Some(exposed)) => {
                exposed.source_position(axis, value, grid)
            }
            _ => {
                let source = [f.width, f.height][axis];
                ((2 * value + 1) * source / (2 * grid)).min(source - 1)
            }
        };
        let start = left.clamp(area_left, area_left + area_width);
        let end = (left + width).clamp(area_left, area_left + area_width);
        let columns: Vec<usize> = match &self.samples {
            Some((_, s)) => s.columns[start - area_left..end - area_left].to_vec(),
            None => (start..end)
                .map(|x| position(0, x - area_left, area_width))
                .collect(),
        };
        let pitch = packing.row_bytes(width);
        let mut line = vec![self.black; width];
        // Rows of one source row and one color order are equal: `written`
        // holds the output offset of each order `last_row` was already read in.
        let mut last_row = None;
        let mut written: Vec<([usize; 6], usize)> = Vec::new();
        for (local_y, y) in rows.enumerate() {
            let (at, y) = (local_y * pitch, top + y);
            line.fill(self.black);
            if !columns.is_empty() && (area_top..area_top + area_height).contains(&y) {
                let row = match &self.samples {
                    Some((_, samples)) => samples.rows[y - area_top],
                    None => position(1, y - area_top, area_height),
                };
                let colors: [usize; 6] = std::array::from_fn(|i| self.cfa.color(start + i, y));
                if last_row != Some(row) {
                    last_row = Some(row);
                    written.clear();
                }
                if let Some((_, from)) = written.iter().find(|(order, _)| *order == colors) {
                    out.copy_within(*from..from + pitch, at);
                    continue;
                }
                written.push((colors, at));
                let lit = &mut line[start - left..end - left];
                let sources = columns.iter().zip(colors.into_iter().cycle());
                match (&self.samples, &f.pixels, exposed) {
                    (Some((_, samples)), _, _) => {
                        for (out, (column, c)) in lit.iter_mut().zip(sources) {
                            *out = out.saturating_add(samples.channel(row, *column, c));
                        }
                    }
                    (None, FramePixels::Raw16(p), _) => {
                        for (out, (column, _)) in lit.iter_mut().zip(sources) {
                            *out = p[row * f.width + column];
                        }
                    }
                    (None, _, Some(exposed)) => {
                        exposed.sample_colors(row, &columns, colors, lit);
                        for out in lit {
                            *out = self.black.saturating_add(*out);
                        }
                    }
                    (None, FramePixels::Rgb24(p), None) => {
                        for (out, (column, c)) in lit.iter_mut().zip(sources) {
                            let level = p[(row * f.width + column) * 3 + c];
                            *out = out.saturating_add(self.linear[c][usize::from(level)]);
                        }
                    }
                    // Mosaic radiance exists only under a radiometric
                    // exposure; freezing a readout without one is refused.
                    (None, FramePixels::Mosaic { .. }, None) => {}
                }
            }
            let out = &mut out[at..][..pitch];
            match packing {
                Packing::U16 => {
                    for (out, value) in out.as_chunks_mut::<2>().0.iter_mut().zip(&line) {
                        *out = value.to_le_bytes();
                    }
                }
                Packing::Packed12 => {
                    let pairs = line.as_chunks::<2>().0;
                    for (out, [a, b]) in out.as_chunks_mut::<3>().0.iter_mut().zip(pairs) {
                        let (a, b) = ((*a).min(4095), (*b).min(4095));
                        *out = [a as u8, ((a >> 8) | (b << 4)) as u8, (b >> 4) as u8];
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fujimod_emulator_imaging::exposure::Exposure;
    use fujimod_emulator_imaging::scene::{Frame, SensorFrames};
    use std::sync::{Arc, Mutex};

    #[test]
    fn cropped_samples_keep_full_raster_projection_and_cfa_phase() {
        use fujimod_emulator_image_processing::raw::RawView;
        let frames = Arc::new(Mutex::new(SensorFrames::new(
            Frame::new(
                8,
                4,
                FramePixels::Rgb24((0..32).flat_map(|i| [32 + i, 96 + i, 192 + i]).collect()),
            )
            .unwrap(),
        )));
        let mut sensor = Sensor::new(
            Options {
                width: 8,
                height: 4,
                image_area: [0, 0, 8, 4],
                cfa: (0..36).map(|i| ((i / 6 + i % 6) % 3) as u8).collect(),
                black: 0,
                full_scale: 4095,
                reference_white: [256; 3],
            },
            frames,
        )
        .unwrap();
        sensor.latch(10).unwrap();
        let mut full = vec![0; 8 * 4 * 2];
        sensor
            .encode(Packing::U16, [0, 0, 8, 4], &mut full)
            .unwrap();
        let mut crop = vec![0; 4 * 2 * 3 / 2];
        sensor
            .encode(Packing::Packed12, [1, 1, 4, 2], &mut crop)
            .unwrap();
        let full = RawView {
            bytes: &full,
            width: 8,
            height: 4,
            pitch: 16,
            packing: Packing::U16,
        };
        let crop = RawView {
            bytes: &crop,
            width: 4,
            height: 2,
            pitch: 6,
            packing: Packing::Packed12,
        };
        for y in 0..2 {
            for x in 0..4 {
                assert_eq!(crop.sample(x, y), full.sample(x + 1, y + 1));
            }
        }
    }

    #[test]
    fn raw_keeps_sampled_exposure_and_focus_across_new_commands_and_restore() {
        let frames = Arc::new(Mutex::new(SensorFrames::new(
            Frame::new(
                64,
                8,
                FramePixels::Rgb24(
                    (0..64 * 8)
                        .flat_map(|i| [if i % 2 == 0 { 0 } else { 255 }; 3])
                        .collect::<Vec<_>>()
                        .into(),
                ),
            )
            .unwrap(),
        )));
        let wire = Arc::new(Mutex::new(Exposure::default()));
        let iris = Arc::new(Mutex::new(8.));
        let mut sensor = Sensor::new(
            Options {
                width: 6,
                height: 6,
                image_area: [0, 0, 6, 6],
                cfa: [0, 1, 2].repeat(12),
                black: 0,
                full_scale: 16380,
                reference_white: [256; 3],
            },
            frames.clone(),
        )
        .unwrap();
        sensor
            .attach_controls(
                Box::new(
                    crate::xtrans16::Sensor::new(
                        crate::xtrans16::Options {
                            pixel_clock_hz: 33_000_000,
                            shutter: None,
                            rolling_references: vec![],
                            mode_change_frames: 0,
                            synced_modes: vec![],
                            preview_field: None,
                            curtains: None,
                        },
                        wire.clone(),
                        iris.clone(),
                    )
                    .unwrap(),
                ),
                Calibration {
                    full_scale: 16380,
                    reference_white: [256; 3],
                    saturation_lux_seconds: 1.,
                    color_sample_weights: [2, 5, 2],
                    response_matrix: None,
                },
                wire.clone(),
                iris,
            )
            .unwrap();
        let focus = Arc::new(Mutex::new(0.));
        sensor.attach_projection(
            fujimod_emulator_image_formation::optics::Projection::new(
                fujimod_emulator_imaging::optics::Spec {
                    focus: "lens".into(),
                    focal_length_mm: 18.5,
                    subject_distance_mm: 2000.,
                    sensor_width_mm: 1.,
                    relative_illumination: fujimod_emulator_imaging::optics::Illumination::Uniform,
                },
                focus.clone(),
            )
            .unwrap(),
        );
        sensor.timing(330, 100, None).unwrap();
        sensor.latch(1).unwrap();
        // Latching captures focus; raster work is deferred until RAW DMA.
        *focus.lock().unwrap() = 18.5 * 18.5 / (2000. - 18.5);
        let mut first = vec![0; 72];
        sensor
            .encode(Packing::U16, [0, 0, 6, 6], &mut first)
            .unwrap();
        let frozen = sensor.freeze_readout(Packing::U16, [0, 0, 6, 6]).unwrap();
        // Prepared readout offsets must preserve the scalar sampling law,
        // including crop coordinates, CFA phase, packing, and row partitions.
        for area in [[0, 0, 6, 6], [1, 1, 4, 4]] {
            sensor.image_area = area;
            for (packing, window) in [
                (Packing::U16, [0, 0, 6, 6]),
                (Packing::Packed12, [0, 0, 6, 6]),
                (Packing::U16, [1, 1, 4, 4]),
                (Packing::Packed12, [1, 1, 4, 4]),
            ] {
                let mut readout = sensor.freeze_readout(packing, window).unwrap();
                assert!(readout.samples.is_some());
                let row = packing.row_bytes(window[2]);
                let mut accelerated = vec![0; row * window[3]];
                readout.write_rows(0..2, &mut accelerated[..row * 2]);
                readout.write_rows(2..window[3], &mut accelerated[row * 2..]);
                readout.samples = None;
                let mut scalar = vec![0; accelerated.len()];
                readout.encode(&mut scalar).unwrap();
                assert_eq!(accelerated, scalar);
            }
        }
        sensor.image_area = [0, 0, 6, 6];
        let saved = sensor.checkpoint().unwrap();
        let saved_frames = frames.lock().unwrap().clone();
        let saved_exposure = *wire.lock().unwrap();
        let before = sensor.fingerprint();
        let corrupt = saved.clone().with_children(vec![]);
        assert!(sensor.restore_checkpoint(&corrupt).is_err());
        assert_eq!(sensor.fingerprint(), before);
        assert_eq!(*wire.lock().unwrap(), saved_exposure);
        sensor.command(&[0x81, 5, 50, 0, 0, 0, 0, 0]).unwrap();
        frames
            .lock()
            .unwrap()
            .set_frame(Frame::new(1, 1, FramePixels::Rgb24(vec![255; 3].into())).unwrap());
        let mut actual = vec![0; 72];
        sensor
            .encode(Packing::U16, [0, 0, 6, 6], &mut actual)
            .unwrap();
        assert_eq!(actual, first);
        sensor.latch(2).unwrap();
        sensor
            .encode(Packing::U16, [0, 0, 6, 6], &mut actual)
            .unwrap();
        assert_ne!(actual, first);
        let mut frozen_pixels = vec![0; 72];
        frozen.encode(&mut frozen_pixels).unwrap();
        assert_eq!(frozen_pixels, first);
        let changed_exposure = *wire.lock().unwrap();
        sensor.restore_checkpoint(&saved).unwrap();
        assert_eq!(*wire.lock().unwrap(), changed_exposure);
        // The graph owns peer wire and scene values; restore them in place.
        *wire.lock().unwrap() = saved_exposure;
        *frames.lock().unwrap() = saved_frames;
        assert_eq!(sensor.fingerprint(), before);
        sensor
            .encode(Packing::U16, [0, 0, 6, 6], &mut actual)
            .unwrap();
        assert_eq!(actual, first);
    }

    #[test]
    fn owned_raw_row_jobs_keep_the_accepted_frame_and_full_raster_coordinates() {
        fujimod_emulator_devices::work::configure(2).unwrap();
        for packing in [Packing::U16, Packing::Packed12] {
            let frames = Arc::new(Mutex::new(SensorFrames::new(
                Frame::new(
                    256,
                    256,
                    FramePixels::Raw16((0..256 * 256).map(|i| (i % 4096) as u16).collect()),
                )
                .unwrap(),
            )));
            let mut sensor = Sensor::new(
                Options {
                    width: 256,
                    height: 256,
                    image_area: [0, 0, 256, 256],
                    cfa: [0, 1, 2].repeat(12),
                    black: 0,
                    full_scale: 4095,
                    reference_white: [256; 3],
                },
                frames.clone(),
            )
            .unwrap();
            sensor.latch(1).unwrap();
            let window = [1, 1, 254, 254];
            let row = packing.row_bytes(window[2]);
            let mut expected = vec![0; row * window[3]];
            sensor.encode(packing, window, &mut expected).unwrap();
            let frozen = sensor.freeze_readout(packing, window).unwrap();
            assert!(frozen.encode(&mut []).is_err());
            let mut actual = fujimod_emulator_devices::work::Buffer::default();
            actual.defer_rows(row, window[3], move |rows, bytes| {
                frozen.write_rows(rows, bytes)
            });
            frames
                .lock()
                .unwrap()
                .set_frame(Frame::new(1, 1, FramePixels::Raw16(vec![0])).unwrap());
            sensor.latch(2).unwrap();
            assert_eq!(actual.as_slice(), expected);
        }
        fujimod_emulator_devices::work::configure(0).unwrap();
    }

    #[test]
    fn rgb_light_fills_only_the_image_area_while_raw_keeps_clock_coordinates() {
        let frames = Arc::new(Mutex::new(SensorFrames::new(
            Frame::new(
                2,
                2,
                FramePixels::Rgb24(vec![0, 0, 0, 85, 85, 85, 170, 170, 170, 255, 255, 255].into()),
            )
            .unwrap(),
        )));
        let options = |area| Options {
            width: 8,
            height: 6,
            image_area: area,
            cfa: [0, 1, 2].repeat(12),
            black: 7,
            full_scale: 4095,
            reference_white: [256; 3],
        };
        for area in [
            [0, 0, 0, 4],
            [7, 0, 2, 1],
            [0, 5, 1, 2],
            [usize::MAX, 0, 2, 1],
        ] {
            assert!(Sensor::new(options(area), frames.clone()).is_err());
        }
        let mut sensor = Sensor::new(options([2, 1, 4, 4]), frames.clone()).unwrap();
        let mut bytes = vec![0; 8 * 6 * 2];
        sensor
            .encode(Packing::U16, [0, 0, 8, 6], &mut bytes)
            .unwrap();
        for y in 0..6 {
            for x in 0..8 {
                let expected = if (2..6).contains(&x) && (1..5).contains(&y) {
                    let level = [0, 85, 170, 255][((y - 1) / 2) * 2 + (x - 2) / 2];
                    7 + sensor.linear[0][level]
                } else {
                    7
                };
                let i = (y * 8 + x) * 2;
                assert_eq!(
                    u16::from_le_bytes([bytes[i], bytes[i + 1]]),
                    expected,
                    "{x},{y}"
                );
            }
        }
        let saved = sensor.checkpoint().unwrap();
        let different = Sensor::new(options([0, 0, 8, 6]), frames.clone()).unwrap();
        assert!(different.validate_checkpoint(&saved).is_err());
        frames
            .lock()
            .unwrap()
            .set_frame(Frame::new(8, 6, FramePixels::Raw16((0..48).collect())).unwrap());
        sensor.latch(1).unwrap();
        sensor
            .encode(Packing::U16, [0, 0, 8, 6], &mut bytes)
            .unwrap();
        assert_eq!(
            bytes,
            (0u16..48).flat_map(u16::to_le_bytes).collect::<Vec<_>>()
        );
    }

    /// Every output pixel is the light at its own raster position in its CFA
    /// color, for each kind of source, crop, packing and row partition.
    #[test]
    fn raw_rows_equal_their_source_sampled_pixel_by_pixel() {
        use fujimod_emulator_image_formation::optics::Projection;
        use fujimod_emulator_image_processing::raw::RawView;
        use fujimod_emulator_imaging::optics::{Illumination, Spec};
        use fujimod_emulator_imaging::scene::{mosaic::Radiance, noise::SensorNoise, view::View};
        use fujimod_emulator_imaging::xtrans::XTRANS;
        #[derive(Clone, Copy, PartialEq)]
        enum Light {
            Linear,
            Exposed,
            Closed,
            Projected,
        }
        const BLACK: u16 = 100;
        const RASTER: [usize; 2] = [26, 21];
        const IMAGE: [usize; 4] = [3, 2, 20, 17];
        const WHITE: [u16; 3] = [256, 200, 300];
        let rgb = |width, height| {
            let bytes = (0..width * height * 3).map(|i| (i * 89 % 256) as u8);
            let pixels = FramePixels::Rgb24(bytes.collect::<Vec<_>>().into());
            Frame::new(width, height, pixels).unwrap()
        };
        let mut noisy = rgb(7, 5);
        noisy.noise = Some(SensorNoise {
            seed: 7,
            realization: 1,
            full_well_electrons: 20000.,
            read_noise_electrons: 3.,
        });
        let radiance = Radiance::from_counts((0..13 * 8).map(|i| i * 131 + 1), 0.5);
        let mosaic = FramePixels::Mosaic {
            cfa: XTRANS,
            radiance,
        };
        let mosaic = Frame::new(13, 8, mosaic).unwrap();
        let recorded = FramePixels::Raw16((0..7 * 5).map(|i| i * 277).collect());
        let recorded = Frame::new(7, 5, recorded).unwrap();
        let view = View::new([40, 30], [5, 3, 22, 19]).unwrap();
        for (name, frame, light, view) in [
            ("reduced", rgb(7, 5), Light::Exposed, None),
            ("enlarged", rgb(61, 47), Light::Exposed, None),
            ("one pixel", rgb(1, 1), Light::Exposed, None),
            ("viewed", rgb(31, 23), Light::Exposed, Some(view)),
            ("noisy", noisy, Light::Exposed, None),
            ("mosaic", mosaic, Light::Exposed, None),
            ("closed", rgb(7, 5), Light::Closed, None),
            ("projected", rgb(31, 23), Light::Projected, None),
            ("linear", rgb(7, 5), Light::Linear, None),
            ("recorded", recorded, Light::Linear, None),
        ] {
            let mut sensor = Sensor::new(
                Options {
                    width: RASTER[0],
                    height: RASTER[1],
                    image_area: IMAGE,
                    cfa: XTRANS.concat(),
                    black: BLACK,
                    full_scale: 16380,
                    reference_white: WHITE,
                },
                Arc::new(Mutex::new(SensorFrames::new(frame))),
            )
            .unwrap();
            let frame = sensor.frames.lock().unwrap().latched.clone();
            if light != Light::Linear {
                let calibration = Calibration {
                    full_scale: 16380,
                    reference_white: WHITE,
                    saturation_lux_seconds: 1.,
                    color_sample_weights: [2, 5, 2],
                    response_matrix: None,
                };
                let exposure = Exposure {
                    seconds: 0.001,
                    analog_gain: 1.,
                };
                let mut exposed =
                    ExposedFrame::from_frame(frame.clone(), exposure, 8., calibration).unwrap();
                exposed.view = view;
                if light == Light::Closed {
                    exposed = exposed.close_shutter().unwrap();
                }
                if light == Light::Projected {
                    exposed.focus_shift_mm = Some(0.);
                    let spec = Spec {
                        focus: "lens".into(),
                        focal_length_mm: 18.5,
                        subject_distance_mm: 2000.,
                        sensor_width_mm: 23.6,
                        relative_illumination: Illumination::Uniform,
                    };
                    sensor.attach_projection(Projection::new(spec, Default::default()).unwrap());
                }
                sensor.radiometry = Some((
                    calibration,
                    Arc::new(Mutex::new(exposure)),
                    Arc::new(Mutex::new(8.)),
                ));
                sensor.exposed = Some(exposed);
            }
            let mut levels = std::collections::BTreeSet::new();
            for window in [
                [0, 0, 26, 21],
                [3, 2, 20, 17],
                [4, 3, 14, 11],
                [9, 0, 16, 3],
                [0, 19, 26, 2],
                [0, 4, 2, 6],
                [24, 4, 2, 6],
            ] {
                let [left, top, width, height] = window;
                for packing in [Packing::U16, Packing::Packed12] {
                    let readout = sensor.freeze_readout(packing, window).unwrap();
                    let pitch = packing.row_bytes(width);
                    let mut bytes = vec![0xa5; pitch * height];
                    let split = height / 3;
                    let (first, second) = bytes.split_at_mut(pitch * split);
                    readout.write_rows(0..split, first);
                    readout.write_rows(split..height, second);
                    let raw = RawView {
                        bytes: &bytes,
                        width,
                        height,
                        pitch,
                        packing,
                    };
                    let nearest = |value: usize, grid: usize, source: usize| {
                        (((value as f64 + 0.5) * source as f64 / grid as f64) as usize)
                            .min(source - 1)
                    };
                    for (x, y) in (0..height).flat_map(|y| (0..width).map(move |x| (x, y))) {
                        let (at_x, at_y) = (left + x, top + y);
                        let color = usize::from(XTRANS[at_y % 6][at_x % 6]);
                        let lit = (3..23).contains(&at_x) && (2..19).contains(&at_y);
                        let value = match (&frame.pixels, &sensor.exposed) {
                            (FramePixels::Raw16(p), _) => {
                                p[nearest(at_y, RASTER[1], 5) * 7 + nearest(at_x, RASTER[0], 7)]
                            }
                            _ if !lit => BLACK,
                            (_, Some(exposed)) => {
                                BLACK + exposed.sample(at_x - 3, at_y - 2, [20, 17])[color]
                            }
                            (FramePixels::Rgb24(p), None) => {
                                let at = nearest(at_y - 2, 17, 5) * 7 + nearest(at_x - 3, 20, 7);
                                BLACK + sensor.linear[color][usize::from(p[at * 3 + color])]
                            }
                            (FramePixels::Mosaic { .. }, None) => unreachable!(),
                        };
                        let limit = match packing {
                            Packing::U16 => u16::MAX,
                            Packing::Packed12 => 4095,
                        };
                        assert_eq!(
                            raw.sample(x, y),
                            value.min(limit),
                            "{name} {window:?} {packing:?} {x},{y}"
                        );
                        levels.insert(value);
                    }
                }
            }
            let dark = light == Light::Closed;
            assert_eq!(levels.len() == 1, dark, "{name}: {levels:?}");
        }
    }
}
