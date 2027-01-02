//! Resolution stage: multi-frame super-resolution of an aligned burst.
//!
//! Every CFA site of every accepted frame is mapped into reference
//! coordinates and splatted, per color, onto an output grid finer than the
//! sensor with a small Gaussian kernel. Hand shake places the samples of
//! different frames at different sub-pixel positions, so each output pixel
//! collects real red, green and blue samples near its center and needs no
//! demosaic. Each frame's contribution is scaled by a robustness weight that
//! compares it with the reference at block resolution and rejects local
//! motion instead of ghosting it. Where samples are sparse, a weak prior from
//! the reference's block means fills in. Kernels follow the reference's local
//! structure (after Wronski et al.): narrow across edges, long along them and
//! wide in flat regions.
//!
//! Red and blue sites are sparse on X-Trans (2 of 9 each), so by default green
//! is merged first and red and blue are merged as white-balanced differences
//! to the merged green at their own sample positions. Color differences vary
//! slowly, so red and blue inherit green's resolution instead of their own.
//!
//! Output rows are produced in strips; each strip reads only the rows of each
//! frame that map into it.

use crate::align::Alignment;
use crate::fit::Affine;
use crate::local::{LocalParams, LocalReport, ShiftField, residual_fields};
use crate::noise::NoiseModel;
use crate::plane::{BlockGrid, block_luma, block_rgb};
use crate::source::FrameSource;
use serde::{Deserialize, Serialize};
use std::io;
use std::time::Instant;

/// A region of the reference in active-area sites.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Region {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RobustParams {
    /// Normalized difference at which the weight falls to `exp(-1/2)`.
    pub threshold: f32,
    /// Fraction of the reference's local standard deviation added to the
    /// expected difference, tolerating residual misalignment at edges.
    pub texture_term: f32,
}

impl Default for RobustParams {
    fn default() -> Self {
        Self {
            threshold: 3.0,
            texture_term: 0.8,
        }
    }
}

/// Kernel shape from the reference's local structure tensor: narrower across
/// edges, longer along them, wider where the reference is flat.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KernelShape {
    /// Along-edge widening at full coherence (`sigma * (1 + stretch)`).
    pub stretch: f64,
    /// Across-edge narrowing at full coherence (`sigma * (1 - shrink)`).
    pub shrink: f64,
    /// Width factor in flat regions.
    pub flat_scale: f64,
}

impl Default for KernelShape {
    fn default() -> Self {
        Self {
            stretch: 1.0,
            shrink: 0.5,
            flat_scale: 1.5,
        }
    }
}

/// Weighting of frames by local sharpness relative to the reference.
///
/// Sharpness is the energy of the block-luma Laplacian averaged over a
/// square of `2 * radius + 1` blocks, each frame measured in its own
/// coordinates and mapped into the reference's. A frame's samples are
/// weighted by `min(1, E_frame / E_reference) ^ (power * confidence)`:
/// where a frame is softer than the reference (defocus, motion blur) it
/// counts less. The confidence `S / (S + 4 N)` compares the reference's
/// energy above noise `S` with the energy noise alone gives, `N` (from the
/// alignment's noise model), so in flat areas, where the energy ratio is
/// noise against noise, every frame keeps contributing to noise reduction.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SharpnessParams {
    pub radius: usize,
    pub power: f32,
}

impl Default for SharpnessParams {
    fn default() -> Self {
        Self {
            radius: 4,
            power: 8.0,
        }
    }
}

/// How red and blue are merged.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ColorMerge {
    /// Each color is splatted from its own samples only.
    Independent,
    /// Green is merged first; red and blue are merged as white-balanced
    /// differences to the merged green.
    #[default]
    GreenGuided,
}

/// How the reference prior's weight follows the number of merged frames.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PriorScaling {
    /// `prior_weight` times the sum of the frame weights (the frame count
    /// when every frame weighs 1): the prior's share of the result does not
    /// depend on how many frames are merged.
    #[default]
    Scaled,
    /// `prior_weight` once: every frame lowers the prior's share. Where no
    /// sample lies within the kernel the prior still fills in.
    Fixed,
}

/// Weight of the frames at the reference position: those whose shift at the
/// picture center is under [`HOME_SHIFT`] on both axes, the reference
/// included.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HomeWeight {
    Weight(f32),
    /// One over the number of such frames, so that together they count as
    /// one position of a shift plan.
    Auto,
}

impl Default for HomeWeight {
    fn default() -> Self {
        Self::Weight(1.0)
    }
}

/// Which kernel splats the samples.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KernelMode {
    /// The structure-adaptive kernel ([`KernelShape`]) everywhere.
    #[default]
    Adaptive,
    /// One round kernel half an output pixel wide (`0.5 / scale` sites)
    /// where the samples of several frames fill the output grid
    /// ([`dense_shares`]), the adaptive kernel elsewhere. The prior then
    /// counts once, as with [`PriorScaling::Fixed`], whatever `prior` says:
    /// a narrow kernel gathers fewer samples against it.
    Dense,
}

/// Largest accepted [`ResolutionParams::sharpen`].
pub const MAX_SHARPEN: f32 = 2.0;

/// Largest shift, in sites, of a frame at the reference position.
const HOME_SHIFT: f64 = 0.2;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResolutionParams {
    /// Output pixels per sensor site along each axis.
    pub scale: f64,
    /// Kernel standard deviation in sensor sites.
    pub sigma: f64,
    /// Structure-adaptive kernel; `None` keeps it isotropic.
    pub shape: Option<KernelShape>,
    /// Kernel support radius in sensor sites.
    pub radius: f64,
    /// Weight of the reference block-mean prior relative to one sample.
    pub prior_weight: f32,
    pub robustness: Option<RobustParams>,
    #[serde(default)]
    pub color: ColorMerge,
    /// Bracketed exposures: each frame is scaled by its alignment gain to the
    /// reference's exposure and its samples are weighted by their noise in
    /// reference units, so long exposures carry the shadows and short ones
    /// the highlights. The output is scaled so that 1.0 is the shortest
    /// exposure's white level.
    #[serde(default)]
    pub bracket: bool,
    /// Local sharpness weighting; `None` weights every frame alike.
    #[serde(default)]
    pub sharpness: Option<SharpnessParams>,
    /// Power of the whole-frame sharpness weight
    /// `clamp((E_frame / E_reference) ^ power, 0.1, 1)`, with `E` the
    /// block-luma Laplacian energy over the detailed blocks of the whole
    /// picture (whatever the merged region); 0 weights every frame alike.
    #[serde(default)]
    pub frame_sharpness: f32,
    #[serde(default)]
    pub prior: PriorScaling,
    #[serde(default)]
    pub home_weight: HomeWeight,
    #[serde(default)]
    pub kernel: KernelMode,
    /// Amount `A` of the last step `v + A (v - blur(v))`, whose blur matches
    /// the kernel's own ([`sharpen_tap`]); 0 skips it.
    #[serde(default)]
    pub sharpen: f32,
    /// Per-tile residual alignment on top of each frame's global transform;
    /// `None` uses the global transforms only.
    #[serde(default)]
    pub local: Option<LocalParams>,
    pub strip_rows: usize,
    pub region: Option<Region>,
}

impl Default for ResolutionParams {
    fn default() -> Self {
        Self {
            scale: 1.5,
            sigma: 0.38,
            shape: Some(KernelShape::default()),
            radius: 1.5,
            prior_weight: 0.02,
            robustness: Some(RobustParams::default()),
            color: ColorMerge::default(),
            bracket: false,
            sharpness: None,
            frame_sharpness: 0.0,
            prior: PriorScaling::default(),
            home_weight: HomeWeight::default(),
            kernel: KernelMode::default(),
            sharpen: 0.0,
            local: None,
            strip_rows: 48,
            region: None,
        }
    }
}

/// Receives the merged image in linear camera RGB (white level 1.0), strip by
/// strip, top to bottom. `rgb` holds `rows * width * 3` values.
pub trait StripSink {
    fn write_strip(&mut self, y0: usize, rows: usize, rgb: &[f32]) -> io::Result<()>;
}

/// Keeps the whole merged image in memory.
pub struct ImageSink {
    pub width: usize,
    pub height: usize,
    pub rgb: Vec<f32>,
}

impl ImageSink {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            rgb: vec![0.0; width * height * 3],
        }
    }
}

impl StripSink for ImageSink {
    fn write_strip(&mut self, y0: usize, rows: usize, rgb: &[f32]) -> io::Result<()> {
        let start = y0 * self.width * 3;
        self.rgb[start..start + rows * self.width * 3].copy_from_slice(rgb);
        Ok(())
    }
}

/// Fans one strip out to several sinks.
pub struct Tee<'a>(pub Vec<&'a mut dyn StripSink>);

impl StripSink for Tee<'_> {
    fn write_strip(&mut self, y0: usize, rows: usize, rgb: &[f32]) -> io::Result<()> {
        for s in self.0.iter_mut() {
            s.write_strip(y0, rows, rgb)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FrameMergeStats {
    pub label: String,
    pub used: bool,
    /// Mean robustness weight over the reference blocks the frame covers.
    pub mean_weight: f32,
    /// Fraction of covered blocks with weight below 0.1.
    pub rejected_fraction: f32,
    /// Exposure factor applied to the frame (1 outside bracket merges).
    #[serde(default)]
    pub gain: f32,
    /// Whole-frame sharpness weight (1 when off).
    #[serde(default = "unit_weight")]
    pub frame_sharpness_weight: f32,
    /// Weight of a frame at the reference position (1 for other frames).
    #[serde(default = "unit_weight")]
    pub home_weight: f32,
}

fn unit_weight() -> f32 {
    1.0
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MergeReport {
    pub width: usize,
    pub height: usize,
    pub region: Region,
    pub scale: f64,
    pub frames: Vec<FrameMergeStats>,
    pub strips: usize,
    pub strip_rows: usize,
    pub threads: usize,
    /// Largest working memory of one strip: accumulators, frame row bands,
    /// block bands and the output strip.
    pub peak_strip_bytes: usize,
    /// Residual alignment, when enabled.
    pub local: Option<LocalReport>,
    /// Factor applied to the output: 1, or for a bracket merge the inverse
    /// of the largest frame gain.
    #[serde(default)]
    pub output_scale: f32,
    pub seconds: f64,
}

/// Output geometry: output pixel `(i, j)` is centered on reference site
/// `(x + (i + 0.5) / scale - 0.5, y + (j + 0.5) / scale - 0.5)`.
#[derive(Clone, Copy, Debug)]
pub struct OutputGrid {
    pub region: Region,
    pub scale: f64,
    pub width: usize,
    pub height: usize,
}

impl OutputGrid {
    pub fn new(region: Region, scale: f64) -> Self {
        Self {
            region,
            scale,
            width: (region.width as f64 * scale).round() as usize,
            height: (region.height as f64 * scale).round() as usize,
        }
    }

    #[inline(always)]
    pub fn to_site(&self, i: f64, j: f64) -> (f64, f64) {
        (
            self.region.x as f64 + (i + 0.5) / self.scale - 0.5,
            self.region.y as f64 + (j + 0.5) / self.scale - 0.5,
        )
    }

    #[inline(always)]
    pub fn to_output(&self, x: f64, y: f64) -> (f64, f64) {
        (
            (x - self.region.x as f64 + 0.5) * self.scale - 0.5,
            (y - self.region.y as f64 + 0.5) * self.scale - 0.5,
        )
    }
}

/// Block means for block rows `j0..j0 + rows` of a frame (whole width).
fn read_block_band(
    frame: &dyn FrameSource,
    grid: &BlockGrid,
    j0: usize,
    rows: usize,
    raw: &mut Vec<u16>,
    out: &mut Vec<[f32; 3]>,
) -> io::Result<()> {
    let w = frame.width();
    let y0 = grid.oy + 3 * j0;
    raw.resize(3 * rows * w, 0);
    frame.read_rows(y0, raw)?;
    block_rgb(
        raw,
        y0,
        w,
        grid,
        frame.cfa(),
        frame.calibration(),
        j0,
        rows,
        out,
    );
    Ok(())
}

#[inline(always)]
fn unclip(v: f32) -> f32 {
    if v < 0.0 { -v - 1.0 } else { v }
}

/// A band of block-resolution values `[jlo, jlo + rows)`, whole width.
struct BlockBand<T> {
    jlo: usize,
    rows: usize,
    width: usize,
    data: Vec<T>,
}

impl BlockBand<[f32; 3]> {
    fn bilinear(&self, u: f64, v: f64) -> Option<[f32; 3]> {
        let v = v - self.jlo as f64;
        if !(u >= 0.0 && v >= 0.0) {
            return None;
        }
        let (x0, y0) = (u.floor() as usize, v.floor() as usize);
        if x0 + 1 >= self.width || y0 + 1 >= self.rows {
            return None;
        }
        let (fx, fy) = ((u - x0 as f64) as f32, (v - y0 as f64) as f32);
        let q = [
            self.data[y0 * self.width + x0],
            self.data[y0 * self.width + x0 + 1],
            self.data[(y0 + 1) * self.width + x0],
            self.data[(y0 + 1) * self.width + x0 + 1],
        ];
        let mut out = [0f32; 3];
        let clipped = q.iter().any(|p| p[0] < 0.0);
        for c in 0..3 {
            let g = |p: [f32; 3]| if c == 0 { unclip(p[0]) } else { p[c] };
            let top = g(q[0]) + (g(q[1]) - g(q[0])) * fx;
            let bottom = g(q[2]) + (g(q[3]) - g(q[2])) * fx;
            out[c] = top + (bottom - top) * fy;
        }
        if clipped {
            out[0] = -1.0 - out[0];
        }
        Some(out)
    }
}

impl BlockBand<f32> {
    fn bilinear(&self, u: f64, v: f64) -> f32 {
        let v = (v - self.jlo as f64).clamp(0.0, (self.rows - 1) as f64);
        let u = u.clamp(0.0, (self.width - 1) as f64);
        let (x0, y0) = (u.floor() as usize, v.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(self.width - 1), (y0 + 1).min(self.rows - 1));
        let (fx, fy) = ((u - x0 as f64) as f32, (v - y0 as f64) as f32);
        let d = &self.data;
        let top =
            d[y0 * self.width + x0] + (d[y0 * self.width + x1] - d[y0 * self.width + x0]) * fx;
        let bottom =
            d[y1 * self.width + x0] + (d[y1 * self.width + x1] - d[y1 * self.width + x0]) * fx;
        top + (bottom - top) * fy
    }
}

/// Laplacian energy of block luma, averaged over a square of
/// `2 * radius + 1` blocks (clamped to the band).
fn local_energy(band: &BlockBand<[f32; 3]>, wb: [f32; 3], radius: usize) -> BlockBand<f32> {
    let (w, rows) = (band.width, band.rows);
    let l: Vec<f32> = band.data.iter().map(|p| block_luma(*p, wb)).collect();
    let at = |r: i64, i: i64| {
        l[(r.clamp(0, rows as i64 - 1) as usize) * w + i.clamp(0, w as i64 - 1) as usize]
    };
    let mut lap2 = vec![0f32; rows * w];
    for r in 0..rows {
        for i in 0..w {
            let (ri, ii) = (r as i64, i as i64);
            let lap = 4.0 * at(ri, ii)
                - at(ri, ii - 1)
                - at(ri, ii + 1)
                - at(ri - 1, ii)
                - at(ri + 1, ii);
            lap2[r * w + i] = lap * lap;
        }
    }
    box_mean(band.jlo, w, rows, &lap2, radius)
}

/// Laplacian energy that noise alone gives block luma, averaged like
/// [`local_energy`]: the Laplacian's taps (4, -1, -1, -1, -1) sum to 20
/// times the variance of independent blocks.
fn noise_energy(
    band: &BlockBand<[f32; 3]>,
    wb: [f32; 3],
    noise: &NoiseModel,
    radius: usize,
) -> BlockBand<f32> {
    // Coefficients of block_luma.
    let k = [2.0 / 9.0, 5.0 / 9.0, 2.0 / 9.0];
    let var: Vec<f32> = band
        .data
        .iter()
        .map(|p| {
            if p[0] < 0.0 {
                return 0.0;
            }
            20.0 * (0..3)
                .map(|c| (k[c] * wb[c]).powi(2) * noise.variance(c, p[c]))
                .sum::<f32>()
        })
        .collect();
    box_mean(band.jlo, band.width, band.rows, &var, radius)
}

/// Sharpness of the reference band: local energy and the confidence
/// `S / (S + NOISE_MARGIN * N)` that a frame's lower energy is lost detail
/// rather than noise, where `N` is the noise energy and `S` the energy
/// above it. Without a noise model the confidence is 1.
struct ReferenceSharpness {
    energy: BlockBand<f32>,
    confidence: Option<Vec<f32>>,
}

const NOISE_MARGIN: f32 = 4.0;

impl ReferenceSharpness {
    fn new(
        band: &BlockBand<[f32; 3]>,
        wb: [f32; 3],
        noise: Option<&NoiseModel>,
        radius: usize,
    ) -> Self {
        let energy = local_energy(band, wb, radius);
        let confidence = noise.map(|n| {
            let ne = noise_energy(band, wb, n, radius);
            energy
                .data
                .iter()
                .zip(&ne.data)
                .map(|(&e, &n)| {
                    let s = (e - n).max(0.0);
                    if s > 0.0 {
                        s / (s + NOISE_MARGIN * n)
                    } else {
                        0.0
                    }
                })
                .collect()
        });
        Self { energy, confidence }
    }
}

/// Mean of `values` (a `width` x `rows` band) over a square of
/// `2 * radius + 1` cells, clamped to the band.
fn box_mean(jlo: usize, w: usize, rows: usize, values: &[f32], radius: usize) -> BlockBand<f32> {
    // Integral image, one row and column of zeros in front.
    let mut sum = vec![0f64; (rows + 1) * (w + 1)];
    for r in 0..rows {
        let mut row = 0f64;
        for i in 0..w {
            row += values[r * w + i] as f64;
            sum[(r + 1) * (w + 1) + i + 1] = sum[r * (w + 1) + i + 1] + row;
        }
    }
    let mut data = vec![0f32; rows * w];
    for r in 0..rows {
        let (r0, r1) = (r.saturating_sub(radius), (r + radius + 1).min(rows));
        for i in 0..w {
            let (i0, i1) = (i.saturating_sub(radius), (i + radius + 1).min(w));
            let total = sum[r1 * (w + 1) + i1] - sum[r0 * (w + 1) + i1] - sum[r1 * (w + 1) + i0]
                + sum[r0 * (w + 1) + i0];
            data[r * w + i] = (total / ((r1 - r0) * (i1 - i0)) as f64) as f32;
        }
    }
    BlockBand {
        jlo,
        rows,
        width: w,
        data,
    }
}

/// Sharpness weights of one frame for the reference block band:
/// `min(1, E_frame / E_reference) ^ (power * confidence)`, with the frame's
/// energy in reference units (`gain` scales frame values to the reference).
fn sharpness_weights(
    reference: &ReferenceSharpness,
    frame: &BlockBand<[f32; 3]>,
    to_frame_blocks: &Affine,
    wb: [f32; 3],
    params: &SharpnessParams,
    gain: f32,
) -> BlockBand<f32> {
    let energy = local_energy(frame, wb, params.radius);
    let re = &reference.energy;
    let (w, rows) = (re.width, re.rows);
    let mut data = vec![1f32; w * rows];
    for r in 0..rows {
        for i in 0..w {
            let k = r * w + i;
            let er = re.data[k];
            let confidence = reference.confidence.as_ref().map_or(1.0, |c| c[k]);
            if er <= 0.0 || confidence <= 0.0 {
                continue;
            }
            let (u, v) = to_frame_blocks.apply(i as f64, (re.jlo + r) as f64);
            let ek = energy.bilinear(u, v) * gain * gain;
            data[k] = (ek / er).clamp(0.0, 1.0).powf(params.power * confidence);
        }
    }
    BlockBand {
        jlo: re.jlo,
        rows,
        width: w,
        data,
    }
}

/// Lowest whole-frame sharpness weight: a soft frame keeps some weight so
/// that its shift position does not vanish from the plan.
const FRAME_SHARPNESS_FLOOR: f32 = 0.1;
/// Reference confidence from which a block counts as detailed.
const DETAIL_CONFIDENCE: f32 = 0.5;
/// Reference block rows handled at once by [`frame_sharpness_weights`].
const SHARPNESS_BAND: usize = 64;

/// Whole-frame sharpness weights
/// `clamp((E_frame / E_reference) ^ power, FRAME_SHARPNESS_FLOOR, 1)`. The
/// energies are summed over the unclipped reference blocks with high
/// confidence that the frame covers, each frame measured in its own
/// coordinates at the position its transform gives. A frame that covers no
/// such block keeps weight 1.
fn frame_sharpness_weights(
    frames: &[&dyn FrameSource],
    alignment: &Alignment,
    used: &[(usize, Affine)],
    grid: &BlockGrid,
    block_scale: &(impl Fn(&Affine) -> Affine + Sync),
    gains: &[f32],
    power: f32,
) -> io::Result<Vec<f32>> {
    let reference = frames[alignment.reference];
    let wb = reference.calibration().wb;
    let radius = SharpnessParams::default().radius;
    let margin = radius + 1;
    let others: Vec<(usize, Affine)> = used
        .iter()
        .filter(|&&(k, _)| k != alignment.reference)
        .map(|(k, t)| (*k, block_scale(t)))
        .collect();
    let mut weights = vec![1f32; frames.len()];
    if others.is_empty() {
        return Ok(weights);
    }
    // Per frame: energy of the frame and of the reference.
    let mut sums = vec![(0f64, 0f64); others.len()];
    let per_thread = others.len().div_ceil(threads());
    let mut raw = Vec::new();
    for b0 in (0..grid.height).step_by(SHARPNESS_BAND) {
        let b1 = (b0 + SHARPNESS_BAND).min(grid.height);
        let read = |frame: &dyn FrameSource, lo: usize, hi: usize, raw: &mut Vec<u16>| {
            let mut data = Vec::new();
            read_block_band(frame, grid, lo, hi - lo, raw, &mut data)?;
            Ok::<_, io::Error>(BlockBand {
                jlo: lo,
                rows: hi - lo,
                width: grid.width,
                data,
            })
        };
        let lo = b0.saturating_sub(margin);
        let band = read(reference, lo, (b1 + margin).min(grid.height), &mut raw)?;
        let re = ReferenceSharpness::new(&band, wb, alignment.noise.as_ref(), radius);
        let detailed: Vec<(usize, usize, f32)> = (b0..b1)
            .flat_map(|j| (0..grid.width).map(move |i| (i, j)))
            .filter_map(|(i, j)| {
                let n = (j - lo) * grid.width + i;
                let confidence = re.confidence.as_ref().map_or(1.0, |c| c[n]);
                (confidence >= DETAIL_CONFIDENCE && band.data[n][0] >= 0.0).then_some((
                    i,
                    j,
                    re.energy.data[n],
                ))
            })
            .collect();
        if detailed.is_empty() {
            continue;
        }
        std::thread::scope(|scope| {
            let handles: Vec<_> = others
                .chunks(per_thread)
                .zip(sums.chunks_mut(per_thread))
                .map(|(share, sums)| {
                    let (detailed, read) = (&detailed, &read);
                    scope.spawn(move || -> io::Result<()> {
                        let mut raw = Vec::new();
                        for (&(k, t), sum) in share.iter().zip(sums) {
                            // Frame block rows the reference rows map to.
                            let (mut vmin, mut vmax) = (f64::MAX, f64::MIN);
                            for i in [0, grid.width - 1] {
                                for j in [b0, b1 - 1] {
                                    let v = t.apply(i as f64, j as f64).1;
                                    vmin = vmin.min(v);
                                    vmax = vmax.max(v);
                                }
                            }
                            let clamp = |v: f64| (v.max(0.0) as usize).min(grid.height);
                            let flo = clamp(vmin.floor() - margin as f64);
                            let fhi = clamp(vmax.floor() + 2.0 + margin as f64);
                            if fhi < flo + 2 {
                                continue;
                            }
                            let band = read(frames[k], flo, fhi, &mut raw)?;
                            let energy = local_energy(&band, wb, radius);
                            let g2 = (gains[k] * gains[k]) as f64;
                            for &(i, j, er) in detailed {
                                let (u, v) = t.apply(i as f64, j as f64);
                                if band.bilinear(u, v).is_some_and(|p| p[0] >= 0.0) {
                                    sum.0 += energy.bilinear(u, v) as f64 * g2;
                                    sum.1 += er as f64;
                                }
                            }
                        }
                        Ok(())
                    })
                })
                .collect();
            handles.into_iter().try_for_each(|h| h.join().unwrap())
        })?;
    }
    for (&(k, _), &(frame, reference)) in others.iter().zip(&sums) {
        if reference > 0.0 {
            weights[k] = ((frame / reference) as f32)
                .powf(power)
                .clamp(FRAME_SHARPNESS_FLOOR, 1.0);
        }
    }
    Ok(weights)
}

/// Weights of the frames at the reference position; 1 for all others.
fn home_weights(alignment: &Alignment, used: &[(usize, Affine)], weight: HomeWeight) -> Vec<f32> {
    let (cx, cy) = (
        (alignment.width as f64 - 1.0) / 2.0,
        (alignment.height as f64 - 1.0) / 2.0,
    );
    let home: Vec<usize> = used
        .iter()
        .filter(|(_, t)| {
            let (u, v) = t.apply(cx, cy);
            (u - cx).abs() < HOME_SHIFT && (v - cy).abs() < HOME_SHIFT
        })
        .map(|&(k, _)| k)
        .collect();
    let value = match weight {
        HomeWeight::Weight(w) => w,
        HomeWeight::Auto => 1.0 / home.len().max(1) as f32,
    };
    let mut weights = vec![1f32; alignment.frames.len()];
    for k in home {
        weights[k] = value;
    }
    weights
}

/// Robustness weights of one frame for the reference block band.
fn robustness(
    reference: &BlockBand<[f32; 3]>,
    frame: &BlockBand<[f32; 3]>,
    to_frame_blocks: &Affine,
    noise: &NoiseModel,
    wb: [f32; 3],
    params: &RobustParams,
    gain: f32,
) -> (BlockBand<f32>, f32, f32) {
    let (w, rows) = (reference.width, reference.rows);
    let mut raw = vec![0f32; w * rows];
    let t2 = params.threshold * params.threshold;
    for r in 0..rows {
        for i in 0..w {
            let k = r * w + i;
            let refpx = reference.data[k];
            let j = (reference.jlo + r) as f64;
            let (u, v) = to_frame_blocks.apply(i as f64, j);
            let Some(mut fpx) = frame.bilinear(u, v) else {
                continue;
            };
            if fpx[0] >= 0.0 {
                fpx = fpx.map(|p| p * gain);
            }
            if refpx[0] < 0.0 || fpx[0] < 0.0 {
                // Clipped highlights cannot be compared; keep the samples
                // (clipped sites themselves are never merged).
                raw[k] = 1.0;
                continue;
            }
            // Local texture: standard deviation of reference luma over the
            // 3x3 block neighborhood.
            let (mut s, mut ss, mut n) = (0f32, 0f32, 0f32);
            for dr in r.saturating_sub(1)..(r + 2).min(rows) {
                for di in i.saturating_sub(1)..(i + 2).min(w) {
                    let l = block_luma(reference.data[dr * w + di], wb);
                    s += l;
                    ss += l * l;
                    n += 1.0;
                }
            }
            let mean = s / n;
            let local_var = (ss / n - mean * mean).max(0.0);
            let mut d2 = 0f32;
            for c in 0..3 {
                let expected = noise.variance(c, refpx[c])
                    + noise.scaled_variance(c, refpx[c], gain)
                    + params.texture_term * params.texture_term * local_var / (wb[c] * wb[c]);
                d2 += (fpx[c] - refpx[c]).powi(2) / expected;
            }
            d2 /= 3.0;
            raw[k] = (-0.5 * (d2 - 1.0).max(0.0) / t2).exp();
        }
    }
    // Dilate rejections: each block takes the minimum of its neighborhood.
    let mut out = vec![0f32; w * rows];
    let (mut sum, mut low, mut covered) = (0f32, 0usize, 0usize);
    for r in 0..rows {
        for i in 0..w {
            let mut m = f32::MAX;
            for dr in r.saturating_sub(1)..(r + 2).min(rows) {
                for di in i.saturating_sub(1)..(i + 2).min(w) {
                    m = m.min(raw[dr * w + di]);
                }
            }
            out[r * w + i] = m;
            if raw[r * w + i] > 0.0 {
                covered += 1;
                sum += m;
                if m < 0.1 {
                    low += 1;
                }
            }
        }
    }
    let mean = if covered > 0 {
        sum / covered as f32
    } else {
        0.0
    };
    let rejected = if covered > 0 {
        low as f32 / covered as f32
    } else {
        1.0
    };
    (
        BlockBand {
            jlo: reference.jlo,
            rows,
            width: w,
            data: out,
        },
        mean,
        rejected,
    )
}

const LUT: usize = 2048;
const LUT_RANGE: f64 = 8.0;

/// Per output pixel of a strip: half the inverse kernel covariance
/// `[xx, xy, yy]` in site units.
fn strip_kernels(
    params: &ResolutionParams,
    out: &OutputGrid,
    grid: &BlockGrid,
    band: &BlockBand<[f32; 3]>,
    noise: Option<&NoiseModel>,
    wb: [f32; 3],
    j0: usize,
    rows: usize,
) -> Vec<[f32; 3]> {
    let sigma = params.sigma;
    let max_sigma = params.radius / 2.0;
    let iso = (0.5 / (sigma * sigma)) as f32;
    let Some(shape) = &params.shape else {
        return vec![[iso, 0.0, iso]; rows * out.width];
    };
    // Structure tensor per block, from white-balanced luma gradients per site,
    // summed over 3x3 blocks.
    let (w, h) = (band.width, band.rows);
    let l: Vec<f32> = band.data.iter().map(|p| block_luma(*p, wb)).collect();
    let mut g = vec![[0f32; 3]; w * h];
    for r in 1..h.saturating_sub(1) {
        for i in 1..w - 1 {
            let gx = (l[r * w + i + 1] - l[r * w + i - 1]) / 6.0;
            let gy = (l[(r + 1) * w + i] - l[(r - 1) * w + i]) / 6.0;
            g[r * w + i] = [gx * gx, gx * gy, gy * gy];
        }
    }
    let mut tensor = vec![[0f32; 4]; w * h];
    for r in 0..h {
        for i in 0..w {
            let mut t = [0f32; 3];
            for rr in r.saturating_sub(1)..(r + 2).min(h) {
                for ii in i.saturating_sub(1)..(i + 2).min(w) {
                    let v = g[rr * w + ii];
                    t[0] += v[0];
                    t[1] += v[1];
                    t[2] += v[2];
                }
            }
            tensor[r * w + i] = [t[0] / 9.0, t[1] / 9.0, t[2] / 9.0, l[r * w + i]];
        }
    }
    let mut kernels = Vec::with_capacity(rows * out.width);
    for jr in 0..rows {
        for i in 0..out.width {
            let (x, y) = out.to_site(i as f64, (j0 + jr) as f64);
            let (u, v) = grid.to_block(x, y);
            let bi = (u.round().max(0.0) as usize).min(w - 1);
            let br = ((v.round() - band.jlo as f64).max(0.0) as usize).min(h - 1);
            let [txx, txy, tyy, lum] = tensor[br * w + bi];
            let half_tr = 0.5 * (txx + tyy);
            let disc = (0.25 * (txx - tyy).powi(2) + txy * txy).sqrt();
            let (l1, l2) = (half_tr + disc, (half_tr - disc).max(0.0));
            let coherence = if l1 + l2 > 1e-20 {
                ((l1 - l2) / (l1 + l2)) as f64
            } else {
                0.0
            };
            // Detail: gradient magnitude against the gradient noise of block
            // luma (noise of a 3-site difference of block means).
            let detail = match noise {
                Some(n) => {
                    let gn =
                        (2.0 * n.variance(1, lum.max(0.0) / wb[1].max(1e-6))).sqrt() * wb[1] / 6.0;
                    ((l1.sqrt() - 2.0 * gn) / (6.0 * gn).max(1e-9)).clamp(0.0, 1.0) as f64
                }
                None => 1.0,
            };
            let lerp = |a: f64, b: f64| a + (b - a) * detail;
            let across =
                (sigma * lerp(shape.flat_scale, 1.0 - shape.shrink * coherence)).min(max_sigma);
            let along =
                (sigma * lerp(shape.flat_scale, 1.0 + shape.stretch * coherence)).min(max_sigma);
            // Unit gradient direction.
            let (ex, ey) = if disc > 1e-20 {
                let (a, b) = (txy as f64, (l1 - txx) as f64);
                let n = (a * a + b * b).sqrt();
                if n > 1e-20 {
                    (a / n, b / n)
                } else {
                    (1.0, 0.0)
                }
            } else {
                (1.0, 0.0)
            };
            let (ia, il) = (0.5 / (across * across), 0.5 / (along * along));
            kernels.push([
                (ia * ex * ex + il * ey * ey) as f32,
                ((ia - il) * ex * ey) as f32,
                (ia * ey * ey + il * ex * ex) as f32,
            ]);
        }
    }
    kernels
}

/// [`strip_kernels`] for the dense kernel: the same everywhere.
fn dense_kernels(params: &ResolutionParams, pixels: usize) -> Vec<[f32; 3]> {
    let iso = (0.5 / dense_sigma(params).powi(2)) as f32;
    vec![[iso, 0.0, iso]; pixels]
}

/// Width of the dense kernel in sites: half an output pixel.
fn dense_sigma(params: &ResolutionParams) -> f64 {
    0.5 / params.scale
}

/// Summed dense-kernel weight of one color at which an output pixel starts to
/// use the dense kernel, and at which it uses nothing else. One sample per
/// output pixel area sums to 2 pi / 4 = 1.57 on average whatever the scale,
/// and to 1.5 at every pixel when each place of the output grid holds exactly
/// one. A place without a sample leaves pixels near 0.8 or lower, one frame
/// at scale 2 at most 0.4.
const DENSE_WEIGHT: (f32, f32) = (0.5, 1.0);
/// The same for the coverage: the mean over one CFA period of how far the
/// pixels pass [`DENSE_WEIGHT`]. The 20-position X-Trans plan reaches 1.00
/// in every color (0.97 at the worst place with position errors of 0.1
/// sites RMS); the 16 positions of the 31-frame plan reach 1.00 in green but
/// 0.92 to 0.94 in red and blue, which keep the adaptive kernel.
const DENSE_COVERAGE: (f32, f32) = (0.95, 0.98);

fn ramp(v: f32, (lo, hi): (f32, f32)) -> f32 {
    ((v - lo) / (hi - lo)).clamp(0.0, 1.0)
}

/// Output rows and columns the coverage average reaches to each side: one
/// 6-site CFA period in all, the outermost pixels counting in part.
fn coverage_reach(scale: f64) -> usize {
    (3.0 * scale + 0.5).ceil() as usize - 1
}

/// Share of the dense kernel per output pixel, `[red and blue, green]`, from
/// the dense accumulator (6 values per pixel, the weights in the last 3). A
/// share is the pixel's own ramp times that of the coverage around it, so it
/// changes gradually and a regular pattern of gaps cannot print itself into
/// the picture. Red and blue share one value, so that they keep one kernel.
/// Rows closer than [`coverage_reach`] to a cut of the strip are not exact.
fn dense_shares(acc: &[f32], width: usize, scale: f64) -> Vec<[f32; 2]> {
    let rows = acc.len() / 6 / width;
    let own: Vec<[f32; 2]> = acc
        .as_chunks::<6>()
        .0
        .iter()
        .map(|a| [a[3].min(a[5]), a[4]].map(|w| ramp(w, DENSE_WEIGHT)))
        .collect();
    let reach = coverage_reach(scale) as i64;
    let tap = |d: i64| ((3.0 * scale + 0.5) - d.abs() as f64).min(1.0) as f32;
    // Mean along one axis over the pixels that exist.
    let mean = |n: usize, at: usize, get: &dyn Fn(usize) -> [f32; 2]| {
        let (mut sum, mut total) = ([0f32; 2], 0f32);
        for d in -reach..=reach {
            let k = at as i64 + d;
            if k < 0 || k >= n as i64 {
                continue;
            }
            let (v, t) = (get(k as usize), tap(d));
            sum = [sum[0] + t * v[0], sum[1] + t * v[1]];
            total += t;
        }
        sum.map(|s| s / total)
    };
    let across: Vec<[f32; 2]> = (0..rows * width)
        .map(|n| mean(width, n % width, &|i| own[n / width * width + i]))
        .collect();
    (0..rows * width)
        .map(|n| {
            let c = mean(rows, n / width, &|j| across[j * width + n % width]);
            [0, 1].map(|k| own[n][k] * ramp(c[k], DENSE_COVERAGE))
        })
        .collect()
}

/// `adaptive` and `dense` mixed by the share of the dense kernel.
#[inline(always)]
fn mix(adaptive: f32, dense: f32, share: f32) -> f32 {
    if share > 0.0 {
        adaptive + (dense - adaptive) * share
    } else {
        adaptive
    }
}

/// Outer tap `w` of the sharpening blur `[w, 1 - 2 w, w]`, in output pixels:
/// the 3-tap blur with the variance of the merge kernel at its narrowest
/// (0.19 sites across an edge, or the dense width). It follows the
/// parameters, not the kernel a pixel got, so one frame alone is sharpened
/// exactly like the merge. Limited to 1/4, beyond which the blur would
/// invert the finest pattern.
fn sharpen_tap(params: &ResolutionParams) -> f32 {
    let sigma = match params.kernel {
        KernelMode::Dense => dense_sigma(params),
        KernelMode::Adaptive => {
            params.sigma * params.shape.as_ref().map_or(1.0, |s| 1.0 - s.shrink)
        }
    };
    ((sigma * params.scale).powi(2) / 2.0).min(0.25) as f32
}

/// `v + amount (v - blur(v))`, not below 0, for `rows` rows of `rgb` from row
/// `first`; `rgb` holds one row more on each side except at the picture's
/// border, where the last row or column is repeated.
fn sharpen_rows(
    rgb: &[f32],
    width: usize,
    first: usize,
    rows: usize,
    amount: f32,
    w: f32,
) -> Vec<f32> {
    let height = rgb.len() / 3 / width;
    let blur = |a: f32, b: f32, c: f32| b + w * ((a - b) + (c - b));
    let mut across = Vec::with_capacity(rgb.len());
    for row in rgb.chunks_exact(3 * width) {
        for i in 0..width {
            let (l, r) = (i.saturating_sub(1), (i + 1).min(width - 1));
            for c in 0..3 {
                across.push(blur(row[3 * l + c], row[3 * i + c], row[3 * r + c]));
            }
        }
    }
    let mut out = Vec::with_capacity(rows * width * 3);
    for j in first..first + rows {
        let (up, down) = (j.saturating_sub(1), (j + 1).min(height - 1));
        for k in 0..3 * width {
            let at = |j: usize| across[j * 3 * width + k];
            let v = rgb[j * 3 * width + k];
            out.push((v + amount * (v - blur(at(up), at(j), at(down)))).max(0.0));
        }
    }
    out
}

fn threads() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(16)
}

/// One frame's rows for a strip, with its robustness map.
struct PreparedFrame<'a> {
    k: usize,
    to_ref: Affine,
    /// Exposure factor and per-channel noise weights `(a, b)` of the
    /// scaled samples, relative to the reference (bracket merges only).
    gain: f32,
    noise_weight: Option<([f32; 3], [f32; 3])>,
    /// Weight of the whole frame (sharpness and reference position).
    frame_weight: f32,
    field: Option<&'a ShiftField>,
    fy0: usize,
    fy1: usize,
    raw: Vec<u16>,
    weights: Option<BlockBand<f32>>,
}

/// Gaussian splatting onto output rows `j0..j0 + rows` of an accumulator
/// holding `stride` values per pixel: weighted sums first, weights `half`
/// values later.
struct Splatter<'a> {
    out: &'a OutputGrid,
    /// Kernels for output rows from `kernel_j0`.
    kernels: &'a [[f32; 3]],
    kernel_j0: usize,
    lut: &'a [f32],
    scale: f64,
    radius: f64,
}

impl Splatter<'_> {
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn splat(
        &self,
        acc: &mut [f32],
        stride: usize,
        half: usize,
        slot: usize,
        j0: usize,
        rows: usize,
        (qx, qy): (f64, f64),
        value: f32,
        weight: f32,
    ) {
        let s = self.scale;
        let rs = self.radius * s;
        let r2 = self.radius * self.radius;
        let width = self.out.width;
        let i0 = ((qx - rs).ceil() as i64).max(0);
        let i1 = ((qx + rs).floor() as i64).min(width as i64 - 1);
        let jj0 = ((qy - rs).ceil() as i64).max(j0 as i64);
        let jj1 = ((qy + rs).floor() as i64).min((j0 + rows) as i64 - 1);
        for j in jj0..=jj1 {
            let dy = (j as f64 - qy) / s;
            let row = (j as usize - j0) * width;
            let krow = (j as usize - self.kernel_j0) * width;
            for i in i0..=i1 {
                let dx = (i as f64 - qx) / s;
                if dx * dx + dy * dy >= r2 {
                    continue;
                }
                let k = self.kernels[krow + i as usize];
                let (dx, dy) = (dx as f32, dy as f32);
                let arg = k[0] * dx * dx + 2.0 * k[1] * dx * dy + k[2] * dy * dy;
                if arg >= LUT_RANGE as f32 {
                    continue;
                }
                let g = self.lut[(arg * (LUT as f64 / LUT_RANGE) as f32) as usize] * weight;
                let a = (row + i as usize) * stride;
                acc[a + slot] += g * value;
                acc[a + half + slot] += g;
            }
        }
    }
}

/// Calls `f(color, reference position, linear value, sample weight)` for
/// every unclipped sample of `frame` that maps inside `[x_lo, x_hi] x [y_lo,
/// y_hi]` of the reference and has a usable weight.
fn for_each_sample(
    frame: &dyn FrameSource,
    pf: &PreparedFrame,
    grid: &BlockGrid,
    (x_lo, x_hi, y_lo, y_hi): (f64, f64, f64, f64),
    mut f: impl FnMut(usize, (f64, f64), f32, f32),
) {
    let w = frame.width();
    let cal = frame.calibration();
    let fcfa = frame.cfa();
    for y in pf.fy0..pf.fy1 {
        let row = &pf.raw[(y - pf.fy0) * w..(y - pf.fy0 + 1) * w];
        let (mut px, mut py) = pf.to_ref.apply(0.0, y as f64);
        let (ddx, ddy) = (pf.to_ref.0[0], pf.to_ref.0[2]);
        for (x, &value) in row.iter().enumerate() {
            if x > 0 {
                px += ddx;
                py += ddy;
            }
            // The residual field shifts the frame position; map it back
            // through the linear part of the global transform.
            let (px, py) = match pf.field {
                Some(field) => {
                    let (dx, dy) = field.at(px, py);
                    let m = &pf.to_ref.0;
                    (px - m[0] * dx - m[1] * dy, py - m[2] * dx - m[3] * dy)
                }
                None => (px, py),
            };
            if py < y_lo || py > y_hi || px < x_lo || px > x_hi {
                continue;
            }
            let (v, clipped) = cal.linear(value, x, y);
            if clipped {
                continue;
            }
            let c = fcfa.color(x, y) as usize;
            let v = v * pf.gain;
            // Inverse variance relative to a reference sample at the same
            // level: (a L + b) / (g a L + g^2 b).
            let wn = match pf.noise_weight {
                Some((a, b)) => {
                    let l = v.max(0.0);
                    (a[c] * l + b[c]) / (pf.gain * a[c] * l + pf.gain * pf.gain * b[c])
                }
                None => 1.0,
            };
            let wr = wn
                * match &pf.weights {
                    Some(map) => {
                        let (bu, bv) = grid.to_block(px, py);
                        map.bilinear(bu, bv)
                    }
                    None => 1.0,
                };
            if wr < 1e-3 {
                continue;
            }
            // After the cut, so that a low frame weight drops no sample.
            f(c, (px, py), v, wr * pf.frame_weight);
        }
    }
}

/// Bilinear lookup in a `width`-wide plane of `rows` rows, clamped to its
/// edges.
#[inline(always)]
fn plane_bilinear(plane: &[f32], width: usize, rows: usize, x: f64, y: f64) -> f32 {
    let x = x.clamp(0.0, (width - 1) as f64);
    let y = y.clamp(0.0, (rows - 1) as f64);
    let (x0, y0) = (x.floor() as usize, y.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(width - 1), (y0 + 1).min(rows - 1));
    let (fx, fy) = ((x - x0 as f64) as f32, (y - y0 as f64) as f32);
    let top = plane[y0 * width + x0] + (plane[y0 * width + x1] - plane[y0 * width + x0]) * fx;
    let bottom = plane[y1 * width + x0] + (plane[y1 * width + x1] - plane[y1 * width + x0]) * fx;
    top + (bottom - top) * fy
}

type PrepareResult<'a> = io::Result<(
    Vec<f32>,
    Vec<f32>,
    Vec<(usize, f32, f32)>,
    usize,
    Vec<PreparedFrame<'a>>,
)>;

/// Merges the accepted frames of `alignment` into `sink`.
pub fn merge_resolution(
    frames: &[&dyn FrameSource],
    alignment: &Alignment,
    params: &ResolutionParams,
    sink: &mut dyn StripSink,
) -> io::Result<MergeReport> {
    let started = Instant::now();
    let reference = frames[alignment.reference];
    let (w, h) = (reference.width(), reference.height());
    let cfa = reference.cfa();
    let grid =
        BlockGrid::new(cfa, w, h).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let region = params.region.unwrap_or(Region {
        x: 0,
        y: 0,
        width: w,
        height: h,
    });
    if region.x + region.width > w
        || region.y + region.height > h
        || region.width < 6
        || region.height < 6
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "region lies outside the frame",
        ));
    }
    if !(0.0..=MAX_SHARPEN).contains(&params.sharpen) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "sharpen: expected 0 to {MAX_SHARPEN}, got {}",
                params.sharpen
            ),
        ));
    }
    let out = OutputGrid::new(region, params.scale);
    let s = params.scale;
    let radius = params.radius;
    let guided = params.color == ColorMerge::GreenGuided;
    // exp(-a) for a in [0, LUT_RANGE].
    let lut: Vec<f32> = (0..=LUT)
        .map(|k| (-(k as f64) / LUT as f64 * LUT_RANGE).exp() as f32)
        .collect();
    let used: Vec<(usize, Affine)> = alignment
        .frames
        .iter()
        .enumerate()
        .filter_map(|(k, f)| f.to_frame.map(|t| (k, t)))
        .collect();
    let robust = match (&params.robustness, &alignment.noise) {
        (Some(p), Some(n)) => Some((p, n)),
        (Some(_), None) if used.len() > 1 => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "robustness needs a noise model, but alignment produced none",
            ));
        }
        _ => None,
    };
    let block_scale = |t: &Affine| {
        // Site transform to block-plane transform.
        t.rescaled(
            1.0 / 3.0,
            -(grid.ox as f64 + 1.0) / 3.0,
            -(grid.oy as f64 + 1.0) / 3.0,
        )
    };
    let (fields, local_report) = match &params.local {
        Some(p) if used.len() > 1 => {
            let (f, r) = residual_fields(frames, alignment, region, radius + 2.0, p)?;
            (f, Some(r))
        }
        _ => (vec![None; frames.len()], None),
    };
    // Frame rows a residual shift can move into the strip.
    let shift_rows = params
        .local
        .as_ref()
        .map_or(0, |p| p.max_shift.ceil() as i64);
    let gains: Vec<f32> = alignment
        .frames
        .iter()
        .map(|f| if params.bracket { f.gain as f32 } else { 1.0 })
        .collect();
    // The shortest used exposure has the largest gain; its white is 1.0.
    let output_scale = match used.iter().map(|&(k, _)| gains[k]).reduce(f32::max) {
        Some(g) if params.bracket && g > 0.0 => 1.0 / g,
        _ => 1.0,
    };
    let noise_weight = match (&alignment.noise, params.bracket) {
        (Some(n), true) => Some((n.a, n.b)),
        _ => None,
    };
    // Block rows the sharpness average reaches beyond a band.
    let sharp_margin = params.sharpness.as_ref().map_or(0, |p| p.radius as i64);
    let nthreads = threads().min(used.len()).max(1);
    let wb = reference.calibration().wb;
    let sharpness_weight = if params.frame_sharpness > 0.0 {
        frame_sharpness_weights(
            frames,
            alignment,
            &used,
            &grid,
            &block_scale,
            &gains,
            params.frame_sharpness,
        )?
    } else {
        vec![1.0; frames.len()]
    };
    let home_weight = home_weights(alignment, &used, params.home_weight);
    let frame_weights: Vec<f32> = sharpness_weight
        .iter()
        .zip(&home_weight)
        .map(|(a, b)| a * b)
        .collect();
    let prior_scaling = match params.kernel {
        KernelMode::Adaptive => params.prior,
        KernelMode::Dense => PriorScaling::Fixed,
    };
    // One frame never fills the output grid.
    let dense = params.kernel == KernelMode::Dense && used.len() > 1;
    let eps = match prior_scaling {
        // The prior scales with the frame count (the sum of the frame
        // weights) so that a burst of identical frames merges to exactly the
        // single-frame result.
        PriorScaling::Scaled => {
            params.prior_weight * used.iter().map(|&(k, _)| frame_weights[k]).sum::<f32>()
        }
        PriorScaling::Fixed => params.prior_weight,
    };
    // Green-guided red and blue look up the merged green within a kernel
    // radius (plus a bilinear step) of the strip, so green is merged over
    // that many extra output rows on each side.
    let green_margin = if guided {
        (radius * s).ceil() as usize + 2
    } else {
        0
    };
    // The dense kernel's coverage average reaches further still, around the
    // rows of green that red and blue look up.
    let margin = green_margin + if dense { coverage_reach(s) } else { 0 };
    let sharpen_margin = usize::from(params.sharpen > 0.0);
    let mut stats: Vec<(f32, f32, usize)> = vec![(0.0, 0.0, 0); frames.len()];
    let mut peak = 0usize;
    let mut strips = 0usize;
    let mut raw = Vec::new();
    let mut strip_j0 = 0usize;
    let x_lo = region.x as f64 - radius;
    let x_hi = (region.x + region.width - 1) as f64 + radius;
    let site_rows = |ja: usize, jb: usize| {
        let (_, lo) = out.to_site(0.0, ja as f64);
        let (_, hi) = out.to_site(0.0, (jb - 1) as f64);
        (lo - radius, hi + radius)
    };
    while strip_j0 < out.height {
        let strip_rows = params.strip_rows.min(out.height - strip_j0);
        // Output rows to merge: the strip, widened for sharpening.
        let j0 = strip_j0.saturating_sub(sharpen_margin);
        let rows = (strip_j0 + strip_rows + sharpen_margin).min(out.height) - j0;
        // Output rows of the first pass, widened for green and coverage.
        let ej0 = j0.saturating_sub(margin);
        let ej1 = (j0 + rows + margin).min(out.height);
        let erows = ej1 - ej0;
        let (y_lo, y_hi) = site_rows(j0, j0 + rows);
        let (ey_lo, ey_hi) = site_rows(ej0, ej1);
        // Reference block band with a margin for neighborhoods and bilinear
        // lookups.
        let jb_lo =
            ((grid.to_block(0.0, ey_lo).1).floor() as i64 - 2 - sharp_margin).max(0) as usize;
        let jb_hi = (((grid.to_block(0.0, ey_hi).1).ceil() as i64 + 2 + sharp_margin).max(0)
            as usize)
            .min(grid.height - 1);
        let mut ref_blocks = Vec::new();
        read_block_band(
            reference,
            &grid,
            jb_lo,
            jb_hi + 1 - jb_lo,
            &mut raw,
            &mut ref_blocks,
        )?;
        let ref_band = BlockBand {
            jlo: jb_lo,
            rows: jb_hi + 1 - jb_lo,
            width: grid.width,
            data: ref_blocks,
        };
        let ref_energy = params
            .sharpness
            .as_ref()
            .map(|sp| ReferenceSharpness::new(&ref_band, wb, alignment.noise.as_ref(), sp.radius));
        let kernels = strip_kernels(
            params,
            &out,
            &grid,
            &ref_band,
            alignment.noise.as_ref(),
            wb,
            ej0,
            erows,
        );
        let splatter = Splatter {
            out: &out,
            kernels: &kernels,
            kernel_j0: ej0,
            lut: &lut,
            scale: s,
            radius,
        };
        let dense_kernels = if dense {
            dense_kernels(params, erows * out.width)
        } else {
            Vec::new()
        };
        let dense_splatter = dense.then(|| Splatter {
            kernels: &dense_kernels,
            // Where the lookup table ends.
            radius: radius.min((2.0 * LUT_RANGE).sqrt() * dense_sigma(params)),
            ..splatter
        });
        let prior = |i: usize, j: usize| -> [f32; 3] {
            let (x, y) = out.to_site(i as f64, j as f64);
            let (bu, bv) = grid.to_block(x, y);
            ref_band
                .bilinear(
                    bu.clamp(0.0, grid.width as f64 - 1.001),
                    bv.clamp(
                        ref_band.jlo as f64,
                        (ref_band.jlo + ref_band.rows) as f64 - 1.001,
                    ),
                )
                .map(|p| [unclip(p[0]), p[1], p[2]])
                .unwrap_or([0.0; 3])
        };
        // In a bracket merge a clipped reference block only bounds the
        // radiance from below; its prior then barely counts.
        let prior_weight = |i: usize, j: usize| -> f32 {
            if !params.bracket {
                return eps;
            }
            let (x, y) = out.to_site(i as f64, j as f64);
            let (bu, bv) = grid.to_block(x, y);
            let clipped = ref_band
                .bilinear(
                    bu.clamp(0.0, grid.width as f64 - 1.001),
                    bv.clamp(
                        ref_band.jlo as f64,
                        (ref_band.jlo + ref_band.rows) as f64 - 1.001,
                    ),
                )
                .is_some_and(|p| p[0] < 0.0);
            if clipped { eps * 1e-3 } else { eps }
        };
        // First pass: all colors over the strip, or green over the widened
        // strip.
        let (stride1, len1) = if guided {
            (2, erows * out.width)
        } else {
            (6, rows * out.width)
        };
        // The dense kernel's own sums: 3 colors, then their weights.
        let dense_len = if dense { erows * out.width * 6 } else { 0 };
        let acc1_bytes = (len1 * stride1 + dense_len) * 4;

        // Each worker merges a share of the frames into its own accumulator.
        let shares: Vec<Vec<(usize, Affine)>> = (0..nthreads)
            .map(|t| used.iter().copied().skip(t).step_by(nthreads).collect())
            .collect();
        let results: Vec<PrepareResult<'_>> = std::thread::scope(|scope| {
            let handles: Vec<_> = shares
                .iter()
                .map(|share| {
                    let (
                        ref_band,
                        grid,
                        splatter,
                        dense_splatter,
                        fields,
                        gains,
                        frame_weights,
                        ref_energy,
                    ) = (
                        &ref_band,
                        &grid,
                        &splatter,
                        dense_splatter.as_ref(),
                        &fields,
                        &gains,
                        &frame_weights,
                        ref_energy.as_ref(),
                    );
                    scope.spawn(move || -> PrepareResult {
                        let mut acc = vec![0f32; len1 * stride1];
                        let mut dense_acc = vec![0f32; dense_len];
                        let mut frame_stats = Vec::new();
                        let mut worker_peak = 0usize;
                        let mut prepared = Vec::new();
                        let mut fb_raw = Vec::new();
                        let mut fb = Vec::new();
                        for &(k, to_frame) in share {
                            let frame = frames[k];
                            let to_ref = to_frame.inverse().ok_or_else(|| {
                                io::Error::new(io::ErrorKind::InvalidData, "singular transform")
                            })?;
                            // Frame rows that map into the widened strip.
                            let corners =
                                [(x_lo, ey_lo), (x_hi, ey_lo), (x_lo, ey_hi), (x_hi, ey_hi)];
                            let (mut vmin, mut vmax) = (f64::MAX, f64::MIN);
                            for (x, y) in corners {
                                let (_, v) = to_frame.apply(x, y);
                                vmin = vmin.min(v);
                                vmax = vmax.max(v);
                            }
                            let fy0 =
                                (vmin.floor() as i64 - 1 - shift_rows).clamp(0, h as i64) as usize;
                            let fy1 =
                                (vmax.ceil() as i64 + 2 + shift_rows).clamp(0, h as i64) as usize;
                            if fy1 <= fy0 {
                                frame_stats.push((k, 0.0, 1.0));
                                continue;
                            }
                            let mut raw = vec![0u16; (fy1 - fy0) * w];
                            frame.read_rows(fy0, &mut raw)?;
                            // Robustness against the reference.
                            let weights = match (robust, &params.sharpness) {
                                (r, s)
                                    if k != alignment.reference && (r.is_some() || s.is_some()) =>
                                {
                                    let to_blocks = block_scale(&to_frame);
                                    let (_, bv0) = grid.to_block(0.0, vmin);
                                    let (_, bv1) = grid.to_block(0.0, vmax);
                                    let fj0 =
                                        (bv0.floor() as i64 - 2 - sharp_margin).max(0) as usize;
                                    let fj1 = ((bv1.ceil() as i64 + 2 + sharp_margin).max(0)
                                        as usize)
                                        .min(grid.height - 1);
                                    read_block_band(
                                        frame,
                                        grid,
                                        fj0,
                                        fj1 + 1 - fj0,
                                        &mut fb_raw,
                                        &mut fb,
                                    )?;
                                    let fband = BlockBand {
                                        jlo: fj0,
                                        rows: fj1 + 1 - fj0,
                                        width: grid.width,
                                        data: std::mem::take(&mut fb),
                                    };
                                    let mut map = match r {
                                        Some((p, noise)) => {
                                            let (map, mean, rejected) = robustness(
                                                ref_band, &fband, &to_blocks, noise, wb, p,
                                                gains[k],
                                            );
                                            frame_stats.push((k, mean, rejected));
                                            Some(map)
                                        }
                                        None => {
                                            frame_stats.push((k, 1.0, 0.0));
                                            None
                                        }
                                    };
                                    if let (Some(sp), Some(re)) = (s, ref_energy) {
                                        let sw = sharpness_weights(
                                            re, &fband, &to_blocks, wb, sp, gains[k],
                                        );
                                        map = Some(match map {
                                            Some(mut m) => {
                                                for (a, b) in m.data.iter_mut().zip(&sw.data) {
                                                    *a *= b;
                                                }
                                                m
                                            }
                                            None => sw,
                                        });
                                    }
                                    worker_peak =
                                        worker_peak.max(fb_raw.len() * 2 + fband.data.len() * 16);
                                    fb = fband.data;
                                    map
                                }
                                _ => {
                                    frame_stats.push((k, 1.0, 0.0));
                                    None
                                }
                            };
                            let pf = PreparedFrame {
                                k,
                                to_ref,
                                field: fields[k].as_ref(),
                                gain: gains[k],
                                noise_weight: if k == alignment.reference {
                                    None
                                } else {
                                    noise_weight
                                },
                                frame_weight: frame_weights[k],
                                fy0,
                                fy1,
                                raw,
                                weights,
                            };
                            if guided {
                                for_each_sample(
                                    frame,
                                    &pf,
                                    grid,
                                    (x_lo, x_hi, ey_lo, ey_hi),
                                    |c, (px, py), v, wr| {
                                        let q = out.to_output(px, py);
                                        if c == 1 {
                                            splatter.splat(&mut acc, 2, 1, 0, ej0, erows, q, v, wr);
                                        }
                                        if let Some(d) = dense_splatter {
                                            d.splat(&mut dense_acc, 6, 3, c, ej0, erows, q, v, wr);
                                        }
                                    },
                                );
                            } else {
                                for_each_sample(
                                    frame,
                                    &pf,
                                    grid,
                                    // The strip's own rows without `dense`.
                                    (x_lo, x_hi, ey_lo, ey_hi),
                                    |c, (px, py), v, wr| {
                                        let q = out.to_output(px, py);
                                        splatter.splat(&mut acc, 6, 3, c, j0, rows, q, v, wr);
                                        if let Some(d) = dense_splatter {
                                            d.splat(&mut dense_acc, 6, 3, c, ej0, erows, q, v, wr);
                                        }
                                    },
                                );
                            }
                            prepared.push(pf);
                        }
                        let held: usize = prepared
                            .iter()
                            .map(|p| {
                                p.raw.len() * 2 + p.weights.as_ref().map_or(0, |m| m.data.len() * 4)
                            })
                            .sum();
                        worker_peak = worker_peak.max(held + fb_raw.len() * 2);
                        Ok((acc, dense_acc, frame_stats, worker_peak, prepared))
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let mut total = vec![0f32; len1 * stride1];
        let mut dense_total = vec![0f32; dense_len];
        let mut worker_bytes = 0usize;
        let mut prepared_shares = Vec::with_capacity(nthreads);
        for r in results {
            let (acc, dense_acc, fs, wp, prepared) = r?;
            for (t, a) in total.iter_mut().zip(&acc) {
                *t += a;
            }
            for (t, a) in dense_total.iter_mut().zip(&dense_acc) {
                *t += a;
            }
            for (k, mean, rej) in fs {
                stats[k].0 += mean;
                stats[k].1 += rej;
                stats[k].2 += 1;
            }
            worker_bytes += wp + acc1_bytes;
            prepared_shares.push(prepared);
        }
        let dense_share = if dense {
            dense_shares(&dense_total, out.width, s)
        } else {
            Vec::new()
        };
        let mut rgb = vec![0f32; rows * out.width * 3];
        let mut extra_bytes = 0usize;
        if !guided {
            // Normalize with the reference block prior.
            for jr in 0..rows {
                for i in 0..out.width {
                    let p = prior(i, j0 + jr);
                    let e = prior_weight(i, j0 + jr);
                    let a = (jr * out.width + i) * 6;
                    for c in 0..3 {
                        let mut v = (total[a + c] + e * p[c]) / (total[a + 3 + c] + e);
                        if dense {
                            let n = (j0 - ej0 + jr) * out.width + i;
                            let d = (dense_total[6 * n + c] + e * p[c])
                                / (dense_total[6 * n + 3 + c] + e);
                            v = mix(v, d, dense_share[n][usize::from(c == 1)]);
                        }
                        rgb[(jr * out.width + i) * 3 + c] = v * output_scale;
                    }
                }
            }
        } else {
            // Merged green over the widened strip.
            let green: Vec<f32> = (0..erows * out.width)
                .map(|n| {
                    let (i, j) = (n % out.width, ej0 + n / out.width);
                    let (p, e) = (prior(i, j), prior_weight(i, j));
                    let g = (total[2 * n] + e * p[1]) / (total[2 * n + 1] + e);
                    if !dense {
                        return g;
                    }
                    let d = (dense_total[6 * n + 1] + e * p[1]) / (dense_total[6 * n + 4] + e);
                    mix(g, d, dense_share[n][1])
                })
                .collect();
            drop(total);
            drop(dense_total);
            // Second pass: white-balanced red and blue differences to the
            // merged green at each red and blue sample.
            let len2 = rows * out.width;
            // The adaptive kernel's differences and weights, then the dense
            // kernel's.
            let stride2 = if dense { 8 } else { 4 };
            let results: Vec<io::Result<Vec<f32>>> = std::thread::scope(|scope| {
                let handles: Vec<_> = prepared_shares
                    .iter()
                    .map(|prepared| {
                        let (grid, splatter, dense_splatter, green) =
                            (&grid, &splatter, dense_splatter.as_ref(), &green);
                        scope.spawn(move || -> io::Result<Vec<f32>> {
                            let mut acc = vec![0f32; len2 * stride2];
                            for pf in prepared {
                                for_each_sample(
                                    frames[pf.k],
                                    pf,
                                    grid,
                                    (x_lo, x_hi, y_lo, y_hi),
                                    |c, (px, py), v, wr| {
                                        if c == 1 {
                                            return;
                                        }
                                        let (qx, qy) = out.to_output(px, py);
                                        let g = plane_bilinear(
                                            green,
                                            out.width,
                                            erows,
                                            qx,
                                            qy - ej0 as f64,
                                        );
                                        let d = v * wb[c] - g * wb[1];
                                        let q = (qx, qy);
                                        splatter.splat(
                                            &mut acc,
                                            stride2,
                                            2,
                                            c / 2,
                                            j0,
                                            rows,
                                            q,
                                            d,
                                            wr,
                                        );
                                        if let Some(ds) = dense_splatter {
                                            ds.splat(
                                                &mut acc,
                                                stride2,
                                                2,
                                                4 + c / 2,
                                                j0,
                                                rows,
                                                q,
                                                d,
                                                wr,
                                            );
                                        }
                                    },
                                );
                            }
                            Ok(acc)
                        })
                    })
                    .collect();
                handles.into_iter().map(|h| h.join().unwrap()).collect()
            });
            let mut diff = vec![0f32; len2 * stride2];
            for r in results {
                for (t, a) in diff.iter_mut().zip(&r?) {
                    *t += a;
                }
            }
            for jr in 0..rows {
                for i in 0..out.width {
                    let p = prior(i, j0 + jr);
                    let e = prior_weight(i, j0 + jr);
                    let n = (j0 - ej0 + jr) * out.width + i;
                    let g = green[n];
                    let a = (jr * out.width + i) * stride2;
                    let o = (jr * out.width + i) * 3;
                    rgb[o + 1] = g * output_scale;
                    for (slot, c) in [(0, 0), (1, 2)] {
                        let pd = e * (p[c] * wb[c] - p[1] * wb[1]);
                        let mut d = (diff[a + slot] + pd) / (diff[a + 2 + slot] + e);
                        if dense {
                            let narrow = (diff[a + 4 + slot] + pd) / (diff[a + 6 + slot] + e);
                            d = mix(d, narrow, dense_share[n][0]);
                        }
                        rgb[o + c] = (g * wb[1] + d) / wb[c].max(1e-6) * output_scale;
                    }
                }
            }
            extra_bytes = green.len() * 4 + diff.len() * 4 * (1 + nthreads);
        }
        drop(prepared_shares);
        peak = peak.max(
            worker_bytes
                + (len1 * stride1 + dense_len) * 4
                + extra_bytes
                + rgb.len() * 4
                + (kernels.len() + dense_kernels.len()) * 12
                + dense_share.len() * 8
                + ref_band.data.len() * 28
                + raw.len() * 2,
        );
        if params.sharpen > 0.0 {
            rgb = sharpen_rows(
                &rgb,
                out.width,
                strip_j0 - j0,
                strip_rows,
                params.sharpen,
                sharpen_tap(params),
            );
        }
        sink.write_strip(strip_j0, strip_rows, &rgb)?;
        strips += 1;
        strip_j0 += strip_rows;
    }
    Ok(MergeReport {
        width: out.width,
        height: out.height,
        region,
        scale: s,
        frames: alignment
            .frames
            .iter()
            .enumerate()
            .map(|(k, f)| FrameMergeStats {
                label: f.label.clone(),
                used: f.to_frame.is_some(),
                mean_weight: if stats[k].2 > 0 {
                    stats[k].0 / stats[k].2 as f32
                } else {
                    0.0
                },
                rejected_fraction: if stats[k].2 > 0 {
                    stats[k].1 / stats[k].2 as f32
                } else {
                    1.0
                },
                gain: gains[k],
                frame_sharpness_weight: sharpness_weight[k],
                home_weight: home_weight[k],
            })
            .collect(),
        strips,
        strip_rows: params.strip_rows,
        threads: nthreads,
        peak_strip_bytes: peak,
        local: local_report,
        output_scale,
        seconds: started.elapsed().as_secs_f64(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::align::{FrameAlignment, MatchStats};
    use crate::measure::{luma, slanted_edge};
    use crate::source::Calibration;
    use crate::source::MemoryFrame;
    use crate::synthetic::{BLACK, CHANNEL_GAIN, NoiseSpec, Scene, WB, WHITE, render};
    use crate::xtrans::XTrans;

    const W: usize = 240;
    const H: usize = 150;
    const NOISE: NoiseSpec = NoiseSpec {
        shot: 2e-5,
        read: 0.001,
    };
    /// The slanted edge of `Scene::chart(4 * W, H)`, which fills the frame.
    const EDGE: Region = Region {
        x: 60,
        y: 15,
        width: 120,
        height: 120,
    };
    /// Half-site steps of a 20-position X-Trans shift plan, home first.
    const XTRANS20: [(i32, i32); 20] = [
        (0, 0),
        (-2, 0),
        (0, 2),
        (2, 0),
        (0, -2),
        (-1, 0),
        (-3, 0),
        (-1, 2),
        (1, 0),
        (-1, -2),
        (0, 1),
        (-2, 1),
        (0, 3),
        (2, 1),
        (0, -1),
        (-1, 1),
        (-3, 1),
        (-1, 3),
        (1, 1),
        (-1, -1),
    ];

    fn xtrans20() -> Vec<Affine> {
        XTRANS20
            .iter()
            .map(|&(x, y)| Affine::translation(x as f64 / 2.0, y as f64 / 2.0))
            .collect()
    }

    /// Renders the slanted edge at `transforms`; the frames in `blurred` are
    /// the mean of four renders moved by 0.4 sites on both axes, a blur of
    /// 0.4 sites standard deviation per axis.
    fn burst(
        transforms: &[Affine],
        blurred: &[usize],
        noise: Option<NoiseSpec>,
    ) -> Vec<MemoryFrame> {
        let scene = Scene::chart(4 * W, H);
        std::thread::scope(|s| {
            let handles: Vec<_> = transforms
                .iter()
                .enumerate()
                .map(|(k, t)| {
                    let scene = &scene;
                    s.spawn(move || {
                        if !blurred.contains(&k) {
                            return render(scene, W, H, t, k, noise, 7);
                        }
                        let mut moved: Vec<MemoryFrame> =
                            [(-0.4, -0.4), (0.4, -0.4), (-0.4, 0.4), (0.4, 0.4)]
                                .iter()
                                .map(|&(x, y)| {
                                    let t = Affine::translation(x, y).compose(t);
                                    render(scene, W, H, &t, k, noise, 7)
                                })
                                .collect();
                        let data = (0..W * H)
                            .map(|n| {
                                (moved.iter().map(|m| m.data[n] as u32).sum::<u32>() / 4) as u16
                            })
                            .collect();
                        MemoryFrame {
                            data,
                            ..moved.remove(0)
                        }
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        })
    }

    /// The exact alignment of a rendered burst, reference frame 0.
    fn exact(transforms: &[Affine]) -> Alignment {
        Alignment {
            reference: 0,
            width: W,
            height: H,
            frames: transforms
                .iter()
                .enumerate()
                .map(|(k, t)| FrameAlignment {
                    label: format!("synthetic-{k:02}"),
                    to_frame: Some(*t),
                    block_fit: None,
                    block_refined: None,
                    matches: MatchStats::default(),
                    inliers: 0,
                    fit_rms: 0.0,
                    refine: None,
                    fine: None,
                    rejected: None,
                    gain: 1.0,
                })
                .collect(),
            // Block means of 2 red, 5 green and 2 blue sites.
            noise: Some(NoiseModel {
                a: [2.0, 5.0, 2.0].map(|n| NOISE.shot / n),
                b: [2.0, 5.0, 2.0].map(|n| NOISE.read * NOISE.read / n),
            }),
            peak_bytes: 0,
        }
    }

    fn merge(
        frames: &[MemoryFrame],
        alignment: &Alignment,
        params: &ResolutionParams,
        region: Region,
    ) -> (Vec<f32>, MergeReport) {
        let refs: Vec<&dyn FrameSource> = frames.iter().map(|f| f as &dyn FrameSource).collect();
        let p = ResolutionParams {
            region: Some(region),
            ..params.clone()
        };
        let grid = OutputGrid::new(region, p.scale);
        let mut sink = ImageSink::new(grid.width, grid.height);
        let report = merge_resolution(&refs, alignment, &p, &mut sink).unwrap();
        (sink.rgb, report)
    }

    fn mtf50(rgb: &[f32], scale: f64) -> f64 {
        let grid = OutputGrid::new(EDGE, scale);
        slanted_edge(&luma(rgb, WB), grid.width, grid.height)
            .unwrap()
            .mtf50
            * scale
    }

    fn max_diff(a: &[f32], b: &[f32]) -> f32 {
        assert_eq!(a.len(), b.len());
        a.iter()
            .zip(b)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max)
    }

    fn bits(v: &[f32]) -> Vec<u32> {
        v.iter().map(|v| v.to_bits()).collect()
    }

    fn fixed() -> ResolutionParams {
        ResolutionParams {
            prior: PriorScaling::Fixed,
            ..ResolutionParams::default()
        }
    }

    #[test]
    fn default_options_change_nothing() {
        let d = ResolutionParams::default();
        // Parameters written before the options existed read back as off.
        let mut json = serde_json::to_value(&d).unwrap();
        for name in [
            "frame_sharpness",
            "prior",
            "home_weight",
            "kernel",
            "sharpen",
        ] {
            assert!(json.as_object_mut().unwrap().remove(name).is_some());
        }
        let old: ResolutionParams = serde_json::from_value(json).unwrap();
        assert_eq!(old.frame_sharpness, 0.0);
        assert_eq!(old.prior, PriorScaling::Scaled);
        assert_eq!(old.home_weight, HomeWeight::Weight(1.0));
        assert_eq!((old.kernel, old.sharpen), (KernelMode::Adaptive, 0.0));

        // The frame weights are exactly 1 and the prior is exactly the old
        // `prior_weight * frame count`: spelled out by hand, the same bytes.
        let t = &xtrans20()[..7];
        let (frames, a) = (burst(t, &[2], Some(NOISE)), exact(t));
        for color in [ColorMerge::GreenGuided, ColorMerge::Independent] {
            let d = ResolutionParams { color, ..d.clone() };
            let by_hand = ResolutionParams {
                prior: PriorScaling::Fixed,
                prior_weight: d.prior_weight * t.len() as f32,
                ..d.clone()
            };
            let (default, report) = merge(&frames, &a, &d, EDGE);
            assert_eq!(bits(&default), bits(&merge(&frames, &a, &by_hand, EDGE).0));
            for f in &report.frames {
                assert_eq!((f.frame_sharpness_weight, f.home_weight), (1.0, 1.0));
            }
        }
    }

    #[test]
    fn fixed_prior_is_sharper_and_leaves_no_hole() {
        let mut t = xtrans20();
        let frames = burst(&t, &[], Some(NOISE));
        let a = exact(&t);
        let d = ResolutionParams::default();
        let scaled = mtf50(&merge(&frames, &a, &d, EDGE).0, d.scale);
        let sharp = mtf50(&merge(&frames, &a, &fixed(), EDGE).0, d.scale);
        println!("20 frames: MTF50 prior scaled {scaled:.4}, fixed {sharp:.4}");
        assert!(sharp > 1.01 * scaled, "fixed {sharp} vs scaled {scaled}");

        // Only the reference covers the left part of the picture.
        for t in &mut t[1..] {
            *t = Affine::translation(-120.0, 0.0).compose(t);
        }
        let (frames, a) = (burst(&t, &[], Some(NOISE)), exact(&t));
        let mut alone = a.clone();
        for f in &mut alone.frames[1..] {
            f.to_frame = None;
        }
        let left = Region {
            x: 0,
            width: 100,
            ..EDGE
        };
        // The narrow kernel leaves output pixels without a red or blue sample.
        for sigma in [d.sigma, 0.12] {
            let p = ResolutionParams { sigma, ..fixed() };
            let (rgb, _) = merge(&frames, &a, &p, left);
            let (one, _) = merge(&frames, &alone, &p, left);
            assert_eq!(bits(&rgb), bits(&one));
            // This side of the edge is a flat 0.06.
            let l = luma(&rgb, WB);
            let (lo, hi) = l
                .iter()
                .fold((f32::MAX, f32::MIN), |(a, b), &v| (a.min(v), b.max(v)));
            println!("one frame, sigma {sigma}: luma {lo:.4} to {hi:.4}");
            assert!(l.iter().all(|v| v.is_finite()) && lo > 0.04 && hi < 0.08);
        }
    }

    #[test]
    fn frame_sharpness_discounts_soft_frames() {
        let t = xtrans20();
        let soft: Vec<usize> = (1..20).step_by(2).collect();
        let (frames, a) = (burst(&t, &soft, Some(NOISE)), exact(&t));
        let off = ResolutionParams::default();
        let on = ResolutionParams {
            frame_sharpness: 4.0,
            ..off.clone()
        };
        let (plain, _) = merge(&frames, &a, &off, EDGE);
        let (weighted, report) = merge(&frames, &a, &on, EDGE);
        let w: Vec<f32> = report
            .frames
            .iter()
            .map(|f| f.frame_sharpness_weight)
            .collect();
        let (p, s) = (mtf50(&plain, off.scale), mtf50(&weighted, off.scale));
        println!("frame weights {w:.3?}; MTF50 unweighted {p:.4}, weighted {s:.4}");
        assert_eq!(w[0], 1.0);
        for (k, &w) in w.iter().enumerate() {
            if soft.contains(&k) {
                assert!((FRAME_SHARPNESS_FLOOR..0.8).contains(&w), "frame {k}: {w}");
            } else {
                assert!(w > 0.9, "frame {k}: {w}");
            }
        }
        assert!(s > 1.01 * p, "weighted {s} vs unweighted {p}");

        // The weight belongs to the frame, not to the merged region.
        let small = Region {
            x: 0,
            y: 0,
            width: 30,
            height: 30,
        };
        let (_, other) = merge(&frames, &a, &on, small);
        for (f, w) in other.frames.iter().zip(&w) {
            assert_eq!(f.frame_sharpness_weight, *w);
        }

        // However soft the frame, it keeps the floor.
        let steep = ResolutionParams {
            frame_sharpness: 1000.0,
            ..off
        };
        let (_, r) = merge(&frames, &a, &steep, small);
        assert_eq!(r.frames[1].frame_sharpness_weight, FRAME_SHARPNESS_FLOOR);
    }

    #[test]
    fn home_weight_auto_counts_repeats_once() {
        // Home, then every position followed by a return home.
        let mut t = vec![Affine::IDENTITY];
        for p in &xtrans20()[1..8] {
            t.extend([*p, Affine::IDENTITY]);
        }
        let (frames, a) = (burst(&t, &[], Some(NOISE)), exact(&t));
        let mut once = a.clone();
        for f in once.frames.iter_mut().skip(2).step_by(2) {
            f.to_frame = None;
        }
        let d = ResolutionParams::default();
        let auto = ResolutionParams {
            home_weight: HomeWeight::Auto,
            ..d.clone()
        };
        let (plain, _) = merge(&frames, &a, &d, EDGE);
        let (balanced, report) = merge(&frames, &a, &auto, EDGE);
        let (without, _) = merge(&frames, &once, &d, EDGE);
        let rms = |a: &[f32], b: &[f32]| crate::measure::rmse(a, b);
        let (near, far) = (rms(&balanced, &without), rms(&plain, &without));
        println!("home weight against repeats left out: auto rms {near:.5}, 1 rms {far:.5}");
        for (k, f) in report.frames.iter().enumerate() {
            assert_eq!(f.home_weight, if k % 2 == 0 { 0.125 } else { 1.0 });
        }
        // One frame's noise at the bright side is sqrt(2e-5 * 0.5 + 1e-6).
        assert!(near < 0.0033, "rms {near}");
        assert!(far > 3.0 * near, "auto {near} vs 1 {far}");

        // Without noise the repeats are identical and so is the merge.
        let clean = burst(&t, &[], None);
        let diff = max_diff(
            &merge(&clean, &a, &auto, EDGE).0,
            &merge(&clean, &once, &d, EDGE).0,
        );
        assert!(diff < 1e-5, "max difference {diff}");

        let one = ResolutionParams {
            home_weight: HomeWeight::Weight(1.0),
            ..d
        };
        assert_eq!(bits(&plain), bits(&merge(&frames, &a, &one, EDGE).0));
    }

    /// Fine-grating frequency, cycles per site, and its false copy in one
    /// frame.
    const GRATING: (f64, f64) = (0.7, 0.3);

    /// A gray field of 0.3 with a vertical grating of `contrast`, recorded
    /// at `transforms`.
    fn field(transforms: &[Affine], contrast: f64, noise: Option<NoiseSpec>) -> Vec<MemoryFrame> {
        let cfa = XTrans::standard();
        let frame = |(k, t): (usize, &Affine)| {
            let to_ref = t.inverse().unwrap();
            let mut state = 99 ^ (k as u64 + 1).wrapping_mul(0x2545f4914f6cdd1d);
            // Xorshift; twelve uniform values make one nearly Gaussian.
            let mut gaussian = || {
                let sum: f64 = (0..12)
                    .map(|_| {
                        state ^= state << 13;
                        state ^= state >> 7;
                        state ^= state << 17;
                        (state >> 11) as f64 / (1u64 << 53) as f64
                    })
                    .sum();
                (sum - 6.0) as f32
            };
            let data = (0..W * H)
                .map(|n| {
                    let (x, y) = (n % W, n / W);
                    let phase =
                        std::f64::consts::TAU * GRATING.0 * to_ref.apply(x as f64, y as f64).0;
                    let mut v = 0.3
                        * (1.0 + contrast * phase.sin()) as f32
                        * CHANNEL_GAIN[cfa.color(x, y) as usize];
                    if let Some(n) = noise {
                        v += (n.shot * v + n.read * n.read).sqrt() * gaussian();
                    }
                    (BLACK + v * (WHITE - BLACK)).round().clamp(0.0, WHITE) as u16
                })
                .collect();
            MemoryFrame {
                label: format!("field-{k:02}"),
                width: W,
                height: H,
                cfa: XTrans::standard(),
                calibration: Calibration::uniform(BLACK, WHITE, WB),
                data,
            }
        };
        transforms.iter().enumerate().map(frame).collect()
    }

    /// Amplitude of a vertical line pattern of `f` cycles per site relative
    /// to the mean.
    fn line(rgb: &[f32], grid: &OutputGrid, f: f64) -> f64 {
        let l = luma(rgb, WB);
        let mean = l.iter().map(|&v| v as f64).sum::<f64>() / l.len() as f64;
        let (mut re, mut im, mut total) = (0f64, 0f64, 0f64);
        for (n, &v) in l.iter().enumerate() {
            let i = (n % grid.width) as f64;
            let tau = std::f64::consts::TAU;
            let w = 0.5 - 0.5 * (tau * (i + 0.5) / grid.width as f64).cos();
            let (s, c) = (tau * f * grid.to_site(i, 0.0).0).sin_cos();
            re += w * (v as f64 - mean) * c;
            im += w * (v as f64 - mean) * s;
            total += w;
        }
        2.0 * re.hypot(im) / total / mean
    }

    /// Scale 2 with the prior counted once, so that only the kernel differs.
    fn at_two(kernel: KernelMode) -> ResolutionParams {
        ResolutionParams {
            scale: 2.0,
            kernel,
            ..fixed()
        }
    }

    #[test]
    fn dense_kernel_resolves_a_grating_beyond_one_frame() {
        let t = xtrans20();
        let (frames, a) = (field(&t, 0.04, Some(NOISE)), exact(&t));
        let grid = OutputGrid::new(EDGE, 2.0);
        for color in [ColorMerge::GreenGuided, ColorMerge::Independent] {
            let lines = [KernelMode::Adaptive, KernelMode::Dense].map(|kernel| {
                let p = ResolutionParams {
                    color,
                    ..at_two(kernel)
                };
                let (rgb, _) = merge(&frames, &a, &p, EDGE);
                [GRATING.0, GRATING.1].map(|f| 100.0 * line(&rgb, &grid, f))
            });
            let [adaptive, dense] = lines;
            println!(
                "{color:?}, 4% grating at 0.7: adaptive {:.3}% (false line at 0.3 {:.3}%), dense {:.3}% ({:.3}%)",
                adaptive[0], adaptive[1], dense[0], dense[1]
            );
            assert!(dense[0] > 5.0 * adaptive[0], "{lines:?}");
            // The plan has more samples at some half-site phases than at
            // others, so a little of the false line is left.
            assert!(dense[1] < 0.15 * dense[0], "{lines:?}");
        }
    }

    #[test]
    fn dense_kernel_noise() {
        let t = xtrans20();
        let (frames, a) = (field(&t, 0.0, Some(NOISE)), exact(&t));
        let mut alone = a.clone();
        for f in &mut alone.frames[1..] {
            f.to_frame = None;
        }
        let width = OutputGrid::new(EDGE, 2.0).width;
        let noise = |a: &Alignment, p: &ResolutionParams| {
            let rgb = merge(&frames, a, p, EDGE).0;
            100.0 * crate::measure::patch_noise(&rgb, width, WB).luma_relative_std
        };
        let adaptive = noise(&a, &at_two(KernelMode::Adaptive));
        let dense = noise(&a, &at_two(KernelMode::Dense));
        let one = noise(&alone, &at_two(KernelMode::Dense));
        let ratio = dense / adaptive;
        println!(
            "flat noise: one frame {one:.3}%, adaptive {adaptive:.3}%, dense {dense:.3}% ({ratio:.2}x)"
        );
        assert!(dense > adaptive && dense < one);
    }

    #[test]
    fn dense_kernel_needs_dense_samples() {
        // One frame: the adaptive kernel everywhere.
        let t = xtrans20();
        let (frames, a) = (burst(&t[..1], &[], Some(NOISE)), exact(&t[..1]));
        for color in [ColorMerge::GreenGuided, ColorMerge::Independent] {
            for scale in [1.0, 1.5, 2.0, 3.0] {
                let p = ResolutionParams {
                    scale,
                    color,
                    ..ResolutionParams::default()
                };
                let dense = ResolutionParams {
                    kernel: KernelMode::Dense,
                    ..p.clone()
                };
                assert_eq!(
                    bits(&merge(&frames, &a, &p, EDGE).0),
                    bits(&merge(&frames, &a, &dense, EDGE).0)
                );
            }
        }

        // The shares of a whole plan, away from the border.
        let shares = |positions: &[Affine], scale: f64| {
            let p = ResolutionParams {
                scale,
                ..at_two(KernelMode::Dense)
            };
            let region = Region {
                x: 0,
                y: 0,
                width: 36,
                height: 36,
            };
            let out = OutputGrid::new(region, scale);
            let kernels = dense_kernels(&p, out.width * out.height);
            let lut: Vec<f32> = (0..=LUT)
                .map(|k| (-(k as f64) / LUT as f64 * LUT_RANGE).exp() as f32)
                .collect();
            let splatter = Splatter {
                out: &out,
                kernels: &kernels,
                kernel_j0: 0,
                lut: &lut,
                scale,
                radius: p.radius,
            };
            let cfa = XTrans::standard();
            let mut acc = vec![0f32; kernels.len() * 6];
            for t in positions {
                for (x, y) in (0..36 * 36).map(|n| (n % 36, n / 36)) {
                    let (px, py) = t.inverse().unwrap().apply(x as f64, y as f64);
                    let c = cfa.color(x, y) as usize;
                    let q = out.to_output(px, py);
                    splatter.splat(&mut acc, 6, 3, c, 0, out.height, q, 1.0, 1.0);
                }
            }
            let all = dense_shares(&acc, out.width, scale);
            let m = (8.0 * scale) as usize;
            let mut range = [(1f32, 0f32); 2];
            for j in m..out.height - m {
                for i in m..out.width - m {
                    for (r, v) in range.iter_mut().zip(all[j * out.width + i]) {
                        *r = (r.0.min(v), r.1.max(v));
                    }
                }
            }
            range
        };
        let sixteen = |repeats: usize| -> Vec<Affine> {
            (0..16)
                .map(|k| Affine::translation((k % 4) as f64 / 2.0, (k / 4) as f64 / 2.0))
                .chain((0..repeats).map(|_| Affine::IDENTITY))
                .collect()
        };
        // [red and blue, green], lowest and highest share.
        assert_eq!(shares(&t, 2.0), [(1.0, 1.0); 2]);
        assert_eq!(shares(&sixteen(0), 2.0), [(0.0, 0.0), (1.0, 1.0)]);
        assert_eq!(shares(&sixteen(15), 2.0), [(0.0, 0.0), (1.0, 1.0)]);
        // Many frames at one position fill nothing.
        assert_eq!(shares(&[Affine::IDENTITY; 16], 2.0), [(0.0, 0.0); 2]);
    }

    #[test]
    fn dense_kernel_and_sharpening_do_not_depend_on_strips() {
        let t = xtrans20();
        let (frames, a) = (burst(&t, &[], Some(NOISE)), exact(&t));
        for color in [ColorMerge::GreenGuided, ColorMerge::Independent] {
            for kernel in [KernelMode::Adaptive, KernelMode::Dense] {
                let [whole, small, one] = [1000, 17, 1].map(|strip_rows| {
                    // One row per strip is slow: a few sites are enough.
                    let p = ResolutionParams {
                        color,
                        sharpen: 1.0,
                        strip_rows,
                        ..at_two(kernel)
                    };
                    let region = Region {
                        x: 100,
                        width: 40,
                        height: 24,
                        ..EDGE
                    };
                    bits(&merge(&frames, &a, &p, region).0)
                });
                assert!(whole == small, "{color:?} {kernel:?}: 17 rows per strip");
                assert!(whole == one, "{color:?} {kernel:?}: 1 row per strip");
            }
        }
    }

    #[test]
    fn sharpening_is_small_and_off_at_zero() {
        let t = xtrans20();
        let (frames, a) = (burst(&t, &[], None), exact(&t));
        for kernel in [KernelMode::Adaptive, KernelMode::Dense] {
            let off = at_two(kernel);
            let zero = ResolutionParams {
                sharpen: 0.0,
                ..off.clone()
            };
            let on = ResolutionParams {
                sharpen: 1.0,
                ..off.clone()
            };
            let plain = merge(&frames, &a, &off, EDGE).0;
            assert_eq!(bits(&plain), bits(&merge(&frames, &a, &zero, EDGE).0));
            let sharp = merge(&frames, &a, &on, EDGE).0;
            // The levels beside the edge, and the furthest values beyond
            // them in percent of the step. Green: 0.06 and 0.5.
            let overshoot = |rgb: &[f32]| {
                let g = rgb.iter().skip(1).step_by(3);
                let (lo, hi) = g.fold((f32::MAX, 0f32), |(a, b), &v| (a.min(v), b.max(v)));
                100.0 * (0.06 - lo).max(hi - 0.5) / 0.44
            };
            let (before, after) = (overshoot(&plain), overshoot(&sharp));
            let (m0, m1) = (mtf50(&plain, 2.0), mtf50(&sharp, 2.0));
            println!(
                "{kernel:?}: --sharpen 1 overshoot {before:.2}% to {after:.2}%, MTF50 {m0:.4} to {m1:.4}"
            );
            assert!(after < 2.0, "{kernel:?}: overshoot {after}%");
            assert!(m1 > 1.005 * m0, "{kernel:?}: MTF50 {m0} to {m1}");
        }
        for amount in [-0.1, 2.1, f32::NAN] {
            let p = ResolutionParams {
                sharpen: amount,
                ..fixed()
            };
            let refs: Vec<&dyn FrameSource> = frames.iter().map(|f| f as _).collect();
            let mut sink = ImageSink::new(1, 1);
            let e = merge_resolution(&refs, &a, &p, &mut sink).unwrap_err();
            assert!(e.to_string().contains("sharpen"), "{e}");
        }
    }
}
