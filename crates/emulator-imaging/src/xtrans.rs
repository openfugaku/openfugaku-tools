//! Declared X-Trans RAW law of the modelled still data path.
//!
//! Two halves of one round trip, so a scene survives sensor RAW and development:
//!
//! - [`mosaic_line`] samples an sRGB picture line as X-Trans sensor samples: each site takes
//!   its own color, linearised from sRGB and scaled between [`BLACK`] and [`WHITE`], as 14-bit
//!   values in little-endian 16-bit containers; [`pack12_line`] turns such a line into packed
//!   12-bit samples (the top 12 bits, two samples in three bytes).
//! - [`Raw::rgb`] and [`develop_422_line`] develop such samples: each output pixel takes the
//!   nearest site of each color, the response is inverted to sRGB and encoded as BT.601
//!   full-range (JFIF) YCbCr, the pixel pair's chroma averaged.
//!
//! Colour response and exposure ([`Response`]). The declared law above is
//! [`Response::NEUTRAL`]: every colour spans [`BLACK`]..[`WHITE`] for sRGB 0..255. A model of
//! a real sensor uses [`Response::xt5`]: `raw_c = BLACK + clamp(L_c x k_c x E x S, 0,
//! WHITE - BLACK)`, where `L_c` is the linear scene value of colour `c`, `k_c` the colour gain
//! ([`XT5_COLOUR_GAIN`], from the X-T5 WB_GRBLevelsStandard daylight entry 302 647 460: the
//! green sites collect the most light), `E` the exposure relative to the reference
//! ([`crate::exposure::Exposure::relative`]) and `S` ([`XT5_SCENE_WHITE`]) puts scene white one
//! stop below clipping at the reference exposure. Development with the same response divides by
//! `k_c x E x S`, so a picture that does not clip develops back to the scene (the JPEG stays
//! neutral) while the RAW samples carry the colour response and the exposure.
//!
//! The law is the X-Processor Pro's declared still law (`fujimod_emulator_xpp::development::
//! develop`, profile `xpp-declared-xtrans-nearest-srgb-jfif-422-v1`, and the sensor response
//! of `fujimod_emulator_xpp::imaging`) restated here so XP5 models can use it without the XPP
//! board crate; a test in that crate checks the two agree. Lens corrections, noise reduction,
//! sharpening, film simulation and white balance are not modelled.
use std::sync::OnceLock;

/// X-Trans 6x6 color sites: 0 red, 1 green, 2 blue.
pub const XTRANS: [[u8; 6]; 6] = [
    [0, 2, 1, 2, 0, 1],
    [1, 1, 0, 1, 1, 2],
    [1, 1, 2, 1, 1, 0],
    [2, 0, 1, 0, 2, 1],
    [1, 1, 2, 1, 1, 0],
    [1, 1, 0, 1, 1, 2],
];
/// Standard 2x2 Bayer RGGB color sites: 0 red, 1 green, 2 blue.
pub const BAYER_RGGB: [[u8; 2]; 2] = [[0, 1], [1, 2]];

/// Color filter array mosaic pattern of a sensor readout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Cfa {
    /// Fujifilm X-Trans 6x6 color filter array.
    #[default]
    XTrans,
    /// Standard 2x2 Bayer RGGB color filter array (row 0: R G, row 1: G B).
    BayerRggb,
}

impl Cfa {
    /// Tile period in samples along each axis (6 for X-Trans, 2 for Bayer).
    pub const fn tile_size(self) -> usize {
        match self {
            Self::XTrans => 6,
            Self::BayerRggb => 2,
        }
    }

    /// Color channel (0 = red, 1 = green, 2 = blue) at `(line, column)`.
    pub const fn color(self, line: usize, column: usize) -> u8 {
        match self {
            Self::XTrans => XTRANS[line % 6][column % 6],
            Self::BayerRggb => BAYER_RGGB[line % 2][column % 2],
        }
    }

    /// Human-readable label for diagnostics.
    pub const fn label(self) -> &'static str {
        match self {
            Self::XTrans => "X-Trans",
            Self::BayerRggb => "Bayer RGGB",
        }
    }

    /// `(line, sample)` offset of the nearest site of each color (R, G, B) from `(line, column)`.
    pub fn nearest_offsets(self, line: usize, column: usize) -> [(i64, i64); 3] {
        match self {
            Self::XTrans => nearest()[line % 6][column % 6],
            Self::BayerRggb => nearest_bayer()[line % 2][column % 2],
        }
    }

    /// Samples contributed to AE plane `plane` (0 = R, 1 = Gr, 2 = B, 3 = Gb) of a cell with
    /// `area` samples.
    pub const fn ae_plane_samples(self, area: u32, plane: usize) -> u32 {
        match self {
            Self::XTrans => area * [2, 5, 2, 5][plane] / 9,
            Self::BayerRggb => area / 4,
        }
    }
}
/// Tile site (line, sample) of the first sample of an X-T5 RAF payload, and of the sensor
/// frame it is cut from. The X-T5 4.31 RAF strip is 7872 x 5196 little-endian 16-bit samples;
/// the payload (the RIFP RAW-to-RAW copy of the sensor frame from sample 24 of line 66, 7752 x
/// 5184) starts at line 5, sample 0 of the strip (the same in the emulator's FINE+RAW file
/// and in a camera file: lines 0..4 and samples 7752.. are zero). The RAF tag XTransLayout
/// stores the strip's tile in reverse order: read back to front it is `GGRGGB GGBGGR BRGRBG
/// GGBGGR GGRGGB RBGBRG` (checked against the green sites of a camera file), so line 5 of the
/// strip is `RBGBRG`: site (0, 0) of [`XTRANS`]. 66 and 24 are whole tiles, so the sensor
/// frame starts at the same site.
pub const XT5_RAF_SITE: (u8, u8) = (0, 0);
/// Declared sample of sRGB black.
pub const BLACK: u16 = 1024;
/// Declared sample of sRGB white (the 14-bit maximum).
pub const WHITE: u16 = 16383;

/// Colour gains `k_c` (red, green, blue) of the X-T5 sensor model: the reciprocals of the
/// daylight white-balance multipliers 647 / 302 (red) and 460 / 302 (blue) over green 302.
pub const XT5_COLOUR_GAIN: [f64; 3] = [302. / 647., 1., 302. / 460.];
/// Signal of linear scene white (before colour gain and exposure) in the X-T5 sensor model:
/// half the range above black, so white is one stop below clipping at the reference exposure.
pub const XT5_SCENE_WHITE: f64 = 0.5 * (WHITE - BLACK) as f64;

/// A sensor colour response and exposure (see the module notes): colour `c` at linear scene
/// level `L` gives sample `BLACK + clamp(L x colour_gain[c] x exposure x white, 0, WHITE -
/// BLACK)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Response {
    pub colour_gain: [f64; 3],
    /// Exposure relative to the reference ([`crate::exposure::Exposure::relative`]).
    pub exposure: f64,
    /// Signal of linear scene white at unit colour gain and reference exposure.
    pub white: f64,
}
impl Response {
    /// The declared law: every colour spans [`BLACK`]..[`WHITE`].
    pub const NEUTRAL: Self = Self {
        colour_gain: [1.; 3],
        exposure: 1.,
        white: (WHITE - BLACK) as f64,
    };
    /// The X-T5 sensor model at `exposure` (relative to the reference).
    pub fn xt5(exposure: f64) -> Self {
        Self {
            colour_gain: XT5_COLOUR_GAIN,
            ..Self::daylight([302, 647, 460], exposure)
        }
    }
    /// A sensor whose daylight white balance is `levels` (green, red, blue, as a RAF's
    /// WB_GRBLevelsStandard daylight entry), at `exposure` (relative to the reference): its
    /// colour gains are the reciprocals of the multipliers over green, the X-T5 model's law for
    /// another body (X-T4: 302 617 486).
    pub fn daylight(levels: [u16; 3], exposure: f64) -> Self {
        let [g, r, b] = levels.map(f64::from);
        Self {
            colour_gain: [g / r, 1., g / b],
            exposure: if exposure.is_finite() && exposure > 0. {
                exposure
            } else {
                1.
            },
            white: XT5_SCENE_WHITE,
        }
    }
    fn is_neutral(&self) -> bool {
        *self == Self::NEUTRAL
    }
    /// Signal of linear level 1 of colour `c`.
    fn scale(&self, c: usize) -> f64 {
        self.colour_gain[c] * self.exposure * self.white
    }
    /// Sample of linear scene level `linear` of colour `c` (clipped to [`WHITE`]).
    pub fn sample(&self, c: usize, linear: f64) -> u16 {
        BLACK
            + (linear * self.scale(c))
                .round()
                .clamp(0., f64::from(WHITE - BLACK)) as u16
    }
    /// Linear scene level of sample `sample` of colour `c` (not clamped).
    pub fn linear(&self, c: usize, sample: u16) -> f64 {
        (f64::from(sample) - f64::from(BLACK)) / self.scale(c)
    }
    /// The sample of each sRGB byte for each colour ([`mosaic_line_with`]).
    pub fn mosaic_lut(&self) -> MosaicLut {
        if self.is_neutral() {
            return MosaicLut([*response(); 3]);
        }
        let linear = linear_lut();
        MosaicLut(std::array::from_fn(|c| {
            std::array::from_fn(|v| self.sample(c, linear[v]))
        }))
    }
    /// The sRGB byte of each sample for each colour ([`Raw::with_response`]).
    fn inverse_lut(&self) -> Box<[Vec<u8>; 3]> {
        Box::new(std::array::from_fn(|c| {
            (0..=u16::MAX)
                .map(|sample| srgb_byte(self.linear(c, sample)))
                .collect()
        }))
    }
}

/// Samples of each sRGB byte for each colour (red, green, blue) of one [`Response`].
pub struct MosaicLut(pub [[u16; 256]; 3]);

/// Linear level of each sRGB byte.
fn linear_lut() -> &'static [f64; 256] {
    static LUT: OnceLock<[f64; 256]> = OnceLock::new();
    LUT.get_or_init(|| std::array::from_fn(|v| srgb_to_linear(v as u8)))
}

/// Linear level of an sRGB byte.
pub fn srgb_to_linear(v: u8) -> f64 {
    let srgb = f64::from(v) / 255.;
    if srgb <= 0.04045 {
        srgb / 12.92
    } else {
        ((srgb + 0.055) / 1.055).powf(2.4)
    }
}

/// sRGB byte of a linear level (clamped to 0..1).
pub fn srgb_byte(linear: f64) -> u8 {
    let linear = linear.clamp(0., 1.);
    let srgb = if linear <= 0.0031308 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1. / 2.4) - 0.055
    };
    (srgb * 255.).round() as u8
}

/// Sample of each sRGB byte.
fn response() -> &'static [u16; 256] {
    static LUT: OnceLock<[u16; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        std::array::from_fn(|v| {
            let srgb = v as f64 / 255.;
            let linear = if srgb <= 0.04045 {
                srgb / 12.92
            } else {
                ((srgb + 0.055) / 1.055).powf(2.4)
            };
            BLACK + (linear * f64::from(WHITE - BLACK)).round() as u16
        })
    })
}

/// sRGB byte of each sample.
fn inverse_response() -> &'static [u8] {
    static LUT: OnceLock<Vec<u8>> = OnceLock::new();
    LUT.get_or_init(|| {
        let (black, white) = (f64::from(BLACK), f64::from(WHITE));
        (0..=u16::MAX)
            .map(|sample| {
                let linear = ((f64::from(sample) - black) / (white - black)).clamp(0., 1.);
                let srgb = if linear <= 0.0031308 {
                    linear * 12.92
                } else {
                    1.055 * linear.powf(1. / 2.4) - 0.055
                };
                (srgb * 255.).round() as u8
            })
            .collect()
    })
}

/// (line, sample) offset of the nearest site of each color from each site of the tile.
fn nearest() -> &'static [[[(i64, i64); 3]; 6]; 6] {
    static OFFSETS: OnceLock<[[[(i64, i64); 3]; 6]; 6]> = OnceLock::new();
    OFFSETS.get_or_init(|| {
        let mut offsets = [[[(0, 0); 3]; 6]; 6];
        for (y, row) in offsets.iter_mut().enumerate() {
            for (x, site) in row.iter_mut().enumerate() {
                for (color, offset) in site.iter_mut().enumerate() {
                    let mut best = (i64::MAX, 0, 0);
                    for dy in -3i64..=3 {
                        for dx in -3i64..=3 {
                            let (sy, sx) =
                                ((y as i64 + dy).rem_euclid(6), (x as i64 + dx).rem_euclid(6));
                            if usize::from(XTRANS[sy as usize][sx as usize]) == color {
                                best = best.min((dy * dy + dx * dx, dy, dx));
                            }
                        }
                    }
                    *offset = (best.1, best.2);
                }
            }
        }
        offsets
    })
}

/// (line, sample) offset of the nearest site of each color from each site of the 2x2 Bayer RGGB tile.
fn nearest_bayer() -> &'static [[[(i64, i64); 3]; 2]; 2] {
    static OFFSETS: OnceLock<[[[(i64, i64); 3]; 2]; 2]> = OnceLock::new();
    OFFSETS.get_or_init(|| {
        let mut offsets = [[[(0, 0); 3]; 2]; 2];
        for (y, row) in offsets.iter_mut().enumerate() {
            for (x, site) in row.iter_mut().enumerate() {
                for (color, offset) in site.iter_mut().enumerate() {
                    let mut best = (i64::MAX, 0, 0);
                    for dy in -1i64..=1 {
                        for dx in -1i64..=1 {
                            let (sy, sx) =
                                ((y as i64 + dy).rem_euclid(2), (x as i64 + dx).rem_euclid(2));
                            if usize::from(BAYER_RGGB[sy as usize][sx as usize]) == color {
                                best = best.min((dy * dy + dx * dx, dy, dx));
                            }
                        }
                    }
                    *offset = (best.1, best.2);
                }
            }
        }
        offsets
    })
}

/// Radius, in sites, of the opt-in linear ("bilinear") same-colour interpolation stencil
/// ([`bilinear_stencil`]).
pub const BILINEAR_RADIUS: i64 = 2;

/// One term of a linear same-colour interpolation stencil: the (line, sample) offset of a
/// site of the colour from the developed pixel and the weight of its sample.
pub type BilinearTerm = (i64, i64, f64);

/// The opt-in linear ("bilinear") same-colour interpolation stencil of the tile site `(tile_y,
/// tile_x)` for `color`: every site of that colour within [`BILINEAR_RADIUS`] of the pixel,
/// weighted by inverse squared distance `1 / (dy^2 + dx^2)` and normalised to sum one. This is
/// the radius-2 distance-weighted same-colour average measured in Session 42
/// (`wsl/s42_demosaic.py`: PROVIA Cr mean abs 3.39 -> 2.37 with Y unchanged). The default law
/// stays [`nearest`]; the stencil is opt-in so other bodies keep the declared development.
fn bilinear() -> &'static [[[Vec<BilinearTerm>; 3]; 6]; 6] {
    static STENCILS: OnceLock<[[[Vec<BilinearTerm>; 3]; 6]; 6]> = OnceLock::new();
    STENCILS.get_or_init(|| {
        std::array::from_fn(|y| {
            std::array::from_fn(|x| {
                std::array::from_fn(|color| {
                    let mut points: Vec<BilinearTerm> = Vec::new();
                    for dy in -BILINEAR_RADIUS..=BILINEAR_RADIUS {
                        for dx in -BILINEAR_RADIUS..=BILINEAR_RADIUS {
                            if (dy, dx) == (0, 0) || dy.abs().max(dx.abs()) > BILINEAR_RADIUS {
                                continue;
                            }
                            let (sy, sx) = (
                                (y as i64 + dy).rem_euclid(6) as usize,
                                (x as i64 + dx).rem_euclid(6) as usize,
                            );
                            if usize::from(XTRANS[sy][sx]) == color {
                                points.push((dy, dx, 1. / (dy * dy + dx * dx) as f64));
                            }
                        }
                    }
                    let total: f64 = points.iter().map(|p| p.2).sum();
                    for point in &mut points {
                        point.2 /= total;
                    }
                    points
                })
            })
        })
    })
}

/// The linear same-colour interpolation stencil of the pixel at sample `x` of line `y` of a
/// window whose first sample is tile site `phase`, for `color`.
pub fn bilinear_stencil(
    phase: (usize, usize),
    x: usize,
    y: usize,
    color: usize,
) -> &'static [BilinearTerm] {
    &bilinear()[(y + phase.0) % 6][(x + phase.1) % 6][color]
}

/// Line `line` of a mosaic whose first sample is tile site (0, 0): `rgb` holds `width` sRGB
/// pixels (3 bytes each), `out` receives `width` little-endian 16-bit samples.
pub fn mosaic_line(rgb: &[u8], line: usize, out: &mut [u8]) {
    let lut = response();
    mosaic_line_sites(Cfa::XTrans, rgb, (line, 0), out, |_, v| lut[usize::from(v)]);
}

/// [`mosaic_line`] with a response's samples (`lut`, [`Response::mosaic_lut`]) and whose first
/// sample is tile site `site` (line, sample).
pub fn mosaic_line_with(rgb: &[u8], site: (usize, usize), out: &mut [u8], lut: &MosaicLut) {
    mosaic_line_cfa(Cfa::XTrans, rgb, site, out, lut);
}

/// Sample one sRGB picture line through color filter array `cfa` with `lut`, starting at tile
/// site `site` (line, sample).
pub fn mosaic_line_cfa(
    cfa: Cfa,
    rgb: &[u8],
    site: (usize, usize),
    out: &mut [u8],
    lut: &MosaicLut,
) {
    mosaic_line_sites(cfa, rgb, site, out, |c, v| lut.0[c][usize::from(v)]);
}

fn mosaic_line_sites(
    cfa: Cfa,
    rgb: &[u8],
    (line, column): (usize, usize),
    out: &mut [u8],
    sample: impl Fn(usize, u8) -> u16,
) {
    for (x, (container, pixel)) in out
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(rgb.as_chunks::<3>().0)
        .enumerate()
    {
        let c = usize::from(cfa.color(line, x + column));
        *container = sample(c, pixel[c]).to_le_bytes();
    }
}

/// Geometry and sensor parameters for writing a mosaicked [`crate::frame::Scene`] to guest RAM.
#[derive(Clone, Copy, Debug)]
pub struct MosaicFrame {
    pub address: u64,
    pub pitch: u64,
    pub width: u32,
    pub lines: u32,
    pub packed12: bool,
    pub optical_black: (u32, u32),
    pub response: Response,
    pub cfa: Cfa,
    /// Write lines `y % step == phase` (`(1, 0)` writes every line).
    pub interleave: (usize, usize),
    /// When true, line `y` lands at row `y / step` (interleaved fields); otherwise at row `y`.
    pub compact: bool,
}

impl MosaicFrame {
    /// Write `scene` into guest RAM according to this frame layout, returning the optical-black
    /// margins `(left, top)` used.
    pub fn write(
        self,
        cx: &mut fujimod_emulator_devices::Cx<'_>,
        scene: &crate::frame::Scene,
    ) -> Result<(usize, usize), String> {
        let (step, phase) = self.interleave;
        let lut = self.response.mosaic_lut();
        let (left, top) = match self.optical_black {
            (l, t) if !self.packed12 && self.width > 2 * l && self.lines > 2 * t => {
                (l as usize, t as usize)
            }
            _ => (0, 0),
        };
        let line_addr =
            |y: usize| self.address + self.pitch * (if self.compact { y / step } else { y }) as u64;
        let mut samples = BLACK.to_le_bytes().repeat(self.width as usize);
        for y in (phase..top).step_by(step) {
            cx.ram_write(line_addr(y), &samples)?;
        }
        let mut packed = vec![
            0u8;
            if self.packed12 {
                packed12_bytes(self.width as usize)
            } else {
                0
            }
        ];
        crate::frame::render_rgb_lines(
            scene,
            self.width as usize - left,
            self.lines as usize - top,
            |y, rgb| {
                let y = y + top;
                if y % step != phase {
                    return Ok(());
                }
                mosaic_line_cfa(self.cfa, rgb, (y, left), &mut samples[2 * left..], &lut);
                if self.packed12 {
                    pack12_line(&samples, &mut packed);
                    cx.ram_write(line_addr(y), &packed)
                } else {
                    cx.ram_write(line_addr(y), &samples)
                }
            },
        )?;
        Ok((left, top))
    }
}

/// Bytes of a packed 12-bit line of `width` samples (an odd last sample takes a whole pair).
pub fn packed12_bytes(width: usize) -> usize {
    width.div_ceil(2) * 3
}

/// Pack a line of little-endian 16-bit 14-bit samples (`samples`, as [`mosaic_line`] writes)
/// into 12-bit samples, two in three bytes, little-endian: bytes `a[7:0]`, `b[3:0] a[11:8]`,
/// `b[11:4]`, where `a` and `b` are the samples' top 12 of 14 bits. This is the packing of the
/// sensor input RAW DMA channels' packed lines. `out` holds [`packed12_bytes`] of the width.
pub fn pack12_line(samples: &[u8], out: &mut [u8]) {
    let twelve = |pair: &[u8]| u16::from_le_bytes([pair[0], pair[1]]) >> 2;
    for (pair, packed) in samples.chunks(4).zip(out.as_chunks_mut::<3>().0.iter_mut()) {
        let a = twelve(pair);
        let b = if pair.len() == 4 {
            twelve(&pair[2..])
        } else {
            0
        };
        packed[0] = a as u8;
        packed[1] = (a >> 8) as u8 | (b << 4) as u8;
        packed[2] = (b >> 4) as u8;
    }
}

/// Sample `x` of a packed 12-bit line, scaled to the 14-bit range of the law (the top two
/// bits repeated into the bottom two, so 0 and 4095 map to 0 and [`WHITE`]).
fn unpack12(line: &[u8], x: usize) -> u16 {
    let at = x / 2 * 3;
    let twelve = if x.is_multiple_of(2) {
        u16::from(line[at]) | (u16::from(line[at + 1]) & 0xf) << 8
    } else {
        u16::from(line[at + 1]) >> 4 | u16::from(line[at + 2]) << 4
    };
    twelve << 2 | twelve >> 10
}

/// BT.601 full-range (JFIF) Y, Cb and Cr of an sRGB pixel.
pub fn ycbcr_jfif([r, g, b]: [u8; 3]) -> [i32; 3] {
    let (r, g, b) = (i32::from(r), i32::from(g), i32::from(b));
    [
        (19595 * r + 38470 * g + 7471 * b + 32768) >> 16,
        ((-11059 * r - 21709 * g + 32768 * b + 32768) >> 16) + 128,
        ((32768 * r - 27439 * g - 5329 * b + 32768) >> 16) + 128,
    ]
}

fn byte(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

/// A window of CFA mosaic samples: `lines` lines of `width` samples, `pitch` bytes apart, whose
/// first sample is tile site `phase` (line, sample). Samples are 14-bit values in little-endian
/// 16-bit containers ([`Raw::new`]) or packed 12-bit ([`Raw::packed12`], scaled to 14 bits).
pub struct Raw<'a> {
    bytes: &'a [u8],
    pitch: usize,
    width: usize,
    lines: usize,
    phase: (usize, usize),
    cfa: Cfa,
    packed12: bool,
    /// The sRGB byte of each sample for each colour ([`Raw::with_response`]); `None` is the
    /// declared law's.
    inverse: Option<Box<[Vec<u8>; 3]>>,
}

impl<'a> Raw<'a> {
    /// A window of 16-bit samples for color filter array `cfa`.
    pub fn new(
        bytes: &'a [u8],
        pitch: usize,
        width: usize,
        lines: usize,
        phase: (usize, usize),
        cfa: Cfa,
    ) -> Result<Self, String> {
        let min_tile = cfa.tile_size();
        if lines < min_tile
            || width < min_tile
            || pitch < 2 * width
            || bytes.len() < pitch * (lines - 1) + 2 * width
        {
            return Err(format!(
                "{} RAW window {width}x{lines} pitch {pitch} ({} bytes) is not developable",
                cfa.label(),
                bytes.len()
            ));
        }
        Ok(Self {
            bytes,
            pitch,
            width,
            lines,
            phase,
            cfa,
            packed12: false,
            inverse: None,
        })
    }
    /// The color filter array mosaic pattern of this window.
    pub fn cfa(&self) -> Cfa {
        self.cfa
    }
    /// A window of packed 12-bit samples ([`pack12_line`]) for color filter array `cfa`;
    /// otherwise as [`Raw::new`].
    pub fn packed12(
        bytes: &'a [u8],
        pitch: usize,
        width: usize,
        lines: usize,
        phase: (usize, usize),
        cfa: Cfa,
    ) -> Result<Self, String> {
        let min_tile = cfa.tile_size();
        let line = packed12_bytes(width);
        if lines < min_tile
            || width < min_tile
            || pitch < line
            || bytes.len() < pitch * (lines - 1) + line
        {
            return Err(format!(
                "packed 12-bit {} RAW window {width}x{lines} pitch {pitch} ({} bytes) is not developable",
                cfa.label(),
                bytes.len()
            ));
        }
        Ok(Self {
            bytes,
            pitch,
            width,
            lines,
            phase,
            cfa,
            packed12: true,
            inverse: None,
        })
    }
    /// Develop with `response` (divide by its colour gains and exposure) instead of the
    /// declared law.
    pub fn with_response(mut self, response: Response) -> Self {
        self.inverse = (!response.is_neutral()).then(|| response.inverse_lut());
        self
    }
    pub fn width(&self) -> usize {
        self.width
    }
    /// The 14-bit sample at sample `x` of line `y` (packed 12-bit samples scaled to 14 bits).
    pub fn sample_at(&self, x: usize, y: usize) -> u16 {
        self.sample(y as i64, x as i64)
    }
    pub fn lines(&self) -> usize {
        self.lines
    }
    fn sample(&self, y: i64, x: i64) -> u16 {
        // Extend by whole tiles so border sites keep their color.
        let tile = self.cfa.tile_size() as i64;
        let fold = |v: i64, n: usize| {
            if v < 0 {
                v + tile
            } else if v >= n as i64 {
                v - tile
            } else {
                v
            }
        };
        let (y, x) = (fold(y, self.lines) as usize, fold(x, self.width) as usize);
        if self.packed12 {
            return unpack12(&self.bytes[y * self.pitch..], x);
        }
        let i = y * self.pitch + 2 * x;
        u16::from_le_bytes([self.bytes[i], self.bytes[i + 1]])
    }
    fn nearest_offsets(&self, x: usize, y: usize) -> [(i64, i64); 3] {
        self.cfa.nearest_offsets(y + self.phase.0, x + self.phase.1)
    }
    /// The samples of the nearest site of each color (red, green, blue) of the pixel at
    /// sample `x` of line `y`.
    pub fn sites(&self, x: usize, y: usize) -> [u16; 3] {
        let site = self.nearest_offsets(x, y);
        [0, 1, 2].map(|c| self.sample(y as i64 + site[c].0, x as i64 + site[c].1))
    }
    /// For each color (red, green, blue) of the pixel at sample `x` of line `y`, the linear
    /// interpolation of its same-colour sites ([`bilinear_stencil`]): each stencil site's raw
    /// sample mapped through `value(color, sample)`, weighted and summed (not rounded).
    pub fn sites_bilinear(
        &self,
        x: usize,
        y: usize,
        value: impl Fn(usize, u16) -> f64,
    ) -> [f64; 3] {
        [0, 1, 2].map(|c| {
            bilinear_stencil(self.phase, x, y, c)
                .iter()
                .map(|&(dy, dx, weight)| {
                    weight * value(c, self.sample(y as i64 + dy, x as i64 + dx))
                })
                .sum()
        })
    }
    /// For each color (red, green, blue) of the pixel at sample `x` of line `y`, the uniform
    /// mean of that colour's samples within `radius`: every site of the colour in the
    /// `(2 radius + 1)` square window, its sample mapped through `value(color, sample)` (not
    /// rounded). This is the smoothed same-colour average `Cbar` of the X70-law colour ratio
    /// (`chroma = Y * Cbar / Ybar`), where [`Raw::sites_bilinear`] is the sharp interpolation.
    pub fn sites_window(
        &self,
        x: usize,
        y: usize,
        radius: i64,
        value: impl Fn(usize, u16) -> f64,
    ) -> [f64; 3] {
        let (tile_y, tile_x) = (
            y as i64 + self.phase.0 as i64,
            x as i64 + self.phase.1 as i64,
        );
        let (mut sums, mut counts) = ([0f64; 3], [0usize; 3]);
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                let color = usize::from(
                    XTRANS[(tile_y + dy).rem_euclid(6) as usize]
                        [(tile_x + dx).rem_euclid(6) as usize],
                );
                sums[color] += value(color, self.sample(y as i64 + dy, x as i64 + dx));
                counts[color] += 1;
            }
        }
        std::array::from_fn(|c| sums[c] / counts[c] as f64)
    }
    /// sRGB of the pixel at sample `x` of line `y`, from the nearest site of each color.
    pub fn rgb(&self, x: usize, y: usize) -> [u8; 3] {
        let site = self.nearest_offsets(x, y);
        let neutral = inverse_response();
        [0, 1, 2].map(|c| {
            let inverse = self.inverse.as_ref().map_or(neutral, |lut| &lut[c][..]);
            inverse[usize::from(self.sample(y as i64 + site[c].0, x as i64 + site[c].1))]
        })
    }
}

/// One packed 4:2:2 line (Y0 Y1 Cb Cr) of `width` pixels (rounded up to a pair; an odd last
/// pixel repeats) developed from line `y` of `raw`, pixel `x` taken from sample `column(x)`.
pub fn develop_422_line(
    raw: &Raw<'_>,
    y: usize,
    width: usize,
    column: impl Fn(usize) -> usize,
) -> Vec<u8> {
    let pairs = width.div_ceil(2);
    let mut line = Vec::with_capacity(4 * pairs);
    for pair in 0..pairs {
        let [a, b] = [0, 1].map(|i| {
            let x = (2 * pair + i).min(width - 1);
            ycbcr_jfif(raw.rgb(column(x), y))
        });
        line.extend_from_slice(&[
            byte(a[0]),
            byte(b[0]),
            byte((a[1] + b[1] + 1) >> 1),
            byte((a[2] + b[2] + 1) >> 1),
        ]);
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A flat sRGB colour survives the mosaic and development exactly away from the borders.
    #[test]
    fn a_flat_colour_round_trips_through_the_mosaic() {
        let (width, lines, pitch) = (24, 12, 64);
        let colour = [200u8, 100, 30];
        let rgb = colour.repeat(width);
        let mut bytes = vec![0u8; pitch * lines];
        for y in 0..lines {
            mosaic_line(&rgb, y, &mut bytes[y * pitch..y * pitch + 2 * width]);
        }
        // Site (0, 0) is red, (0, 1) blue, (1, 0) green.
        assert_eq!(u16::from_le_bytes([bytes[0], bytes[1]]), response()[200]);
        assert_eq!(u16::from_le_bytes([bytes[2], bytes[3]]), response()[30]);
        assert_eq!(
            u16::from_le_bytes([bytes[pitch], bytes[pitch + 1]]),
            response()[100]
        );
        let raw = Raw::new(&bytes, pitch, width, lines, (0, 0), Cfa::XTrans).unwrap();
        for y in 0..lines {
            for x in 0..width {
                assert_eq!(raw.rgb(x, y), colour, "pixel ({x}, {y})");
            }
        }
        let line = develop_422_line(&raw, 5, 8, |x| x);
        let [yy, cb, cr] = ycbcr_jfif(colour).map(byte);
        assert_eq!(line, [yy, yy, cb, cr].repeat(4));
    }

    /// Packed 12-bit lines keep the top 12 bits; a flat colour still develops exactly.
    #[test]
    fn a_flat_colour_round_trips_through_packed_12_bit_samples() {
        let mut packed = [0u8; 3];
        pack12_line(&[0xff, 0x3f, 0x04, 0x00], &mut packed);
        // 16383 -> 4095, 4 -> 1.
        assert_eq!(packed, [0xff, 0x1f, 0x00]);
        assert_eq!((unpack12(&packed, 0), unpack12(&packed, 1)), (WHITE, 4));
        let mut odd = [0u8; 3];
        pack12_line(&[0x00, 0x10], &mut odd);
        assert_eq!(odd, [0x00, 0x04, 0x00]);
        let (width, lines, pitch) = (24, 12, 40);
        let colour = [200u8, 100, 30];
        let rgb = colour.repeat(width);
        let (mut samples, mut bytes) = (vec![0u8; 2 * width], vec![0u8; pitch * lines]);
        for y in 0..lines {
            mosaic_line(&rgb, y, &mut samples);
            pack12_line(
                &samples,
                &mut bytes[y * pitch..y * pitch + packed12_bytes(width)],
            );
        }
        let raw = Raw::packed12(&bytes, pitch, width, lines, (0, 0), Cfa::XTrans).unwrap();
        for y in 0..lines {
            for x in 0..width {
                assert_eq!(raw.rgb(x, y), colour, "pixel ({x}, {y})");
            }
        }
        assert!(Raw::packed12(&bytes, 35, width, lines, (0, 0), Cfa::XTrans).is_err());
    }

    #[test]
    fn bayer_rggb_mosaic_and_development_round_trip_16bit_and_packed12() {
        let (width, lines, pitch) = (16, 8, 40);
        let colour = [210u8, 120, 45];
        let rgb = colour.repeat(width);
        let lut = Response::NEUTRAL.mosaic_lut();

        // 16-bit Bayer RGGB: (0,0)=R, (0,1)=G, (1,0)=G, (1,1)=B, repeating every 2x2.
        let mut bytes = vec![0u8; pitch * lines];
        for y in 0..lines {
            mosaic_line_cfa(
                Cfa::BayerRggb,
                &rgb,
                (y, 0),
                &mut bytes[y * pitch..y * pitch + 2 * width],
                &lut,
            );
        }
        let sample_at = |x: usize, y: usize| {
            let i = y * pitch + 2 * x;
            u16::from_le_bytes([bytes[i], bytes[i + 1]])
        };
        assert_eq!(sample_at(0, 0), lut.0[0][210]);
        assert_eq!(sample_at(1, 0), lut.0[1][120]);
        assert_eq!(sample_at(0, 1), lut.0[1][120]);
        assert_eq!(sample_at(1, 1), lut.0[2][45]);
        assert_eq!(sample_at(2, 0), lut.0[0][210]);
        assert_eq!(sample_at(3, 1), lut.0[2][45]);

        let raw = Raw::new(&bytes, pitch, width, lines, (0, 0), Cfa::BayerRggb).unwrap();
        for y in 0..lines {
            for x in 0..width {
                assert_eq!(raw.rgb(x, y), colour, "16-bit bayer pixel ({x}, {y})");
            }
        }
        let line = develop_422_line(&raw, 3, 8, |x| x);
        let [yy, cb, cr] = ycbcr_jfif(colour).map(byte);
        assert_eq!(line, [yy, yy, cb, cr].repeat(4));

        // Sub-crops at non-zero phases (GRBG, GBRG, BGGR) preserve exact colors.
        for phase in [(0, 1), (1, 0), (1, 1)] {
            let mut phased = vec![0u8; pitch * lines];
            for y in 0..lines {
                mosaic_line_cfa(
                    Cfa::BayerRggb,
                    &rgb,
                    (y + phase.0, phase.1),
                    &mut phased[y * pitch..y * pitch + 2 * width],
                    &lut,
                );
            }
            let raw_phased = Raw::new(&phased, pitch, width, lines, phase, Cfa::BayerRggb).unwrap();
            for y in 0..lines {
                for x in 0..width {
                    assert_eq!(raw_phased.rgb(x, y), colour, "phase {phase:?} ({x}, {y})");
                }
            }
        }

        // Packed 12-bit Bayer RGGB round-trip.
        let p12_pitch = packed12_bytes(width) + 4;
        let (mut samples, mut p12) = (vec![0u8; 2 * width], vec![0u8; p12_pitch * lines]);
        for y in 0..lines {
            mosaic_line_cfa(Cfa::BayerRggb, &rgb, (y, 0), &mut samples, &lut);
            pack12_line(
                &samples,
                &mut p12[y * p12_pitch..y * p12_pitch + packed12_bytes(width)],
            );
        }
        let raw12 = Raw::packed12(&p12, p12_pitch, width, lines, (0, 0), Cfa::BayerRggb).unwrap();
        for y in 0..lines {
            for x in 0..width {
                assert_eq!(raw12.rgb(x, y), colour, "packed12 bayer ({x}, {y})");
            }
        }
    }

    #[test]
    fn the_response_spans_black_to_white() {
        assert_eq!(response()[0], BLACK);
        assert_eq!(response()[255], WHITE);
        for v in [0u8, 1, 17, 128, 254, 255] {
            assert_eq!(
                inverse_response()[usize::from(response()[usize::from(v)])],
                v
            );
        }
    }

    /// Every sRGB byte survives the X-T5 response at and above the reference exposure, at
    /// every site colour; below it, the coarser red steps keep it within one step.
    #[test]
    fn every_byte_round_trips_through_the_xt5_response() {
        for (exposure, tolerance) in [(1., 0), (1.134, 0), (1.9, 0), (0.5, 1)] {
            let response = Response::xt5(exposure);
            let (lut, inverse) = (response.mosaic_lut(), response.inverse_lut());
            for c in 0..3 {
                for v in 0..=255u8 {
                    let back = inverse[c][usize::from(lut.0[c][usize::from(v)])];
                    assert!(
                        back.abs_diff(v) <= tolerance,
                        "exposure {exposure} colour {c} byte {v} -> {back}"
                    );
                }
            }
        }
    }

    /// Scene white sits one stop below clipping on green at the reference exposure; red and
    /// blue take their colour gains; black is the pedestal; two stops more clip white.
    #[test]
    fn the_xt5_response_scales_by_colour_gain_and_exposure() {
        let lut = Response::xt5(1.).mosaic_lut();
        assert_eq!(lut.0.map(|c| c[0]), [BLACK; 3]);
        assert_eq!(lut.0[1][255], BLACK + 7680);
        assert_eq!(
            lut.0[0][255],
            BLACK + (XT5_SCENE_WHITE * 302. / 647.).round() as u16
        );
        assert_eq!(
            lut.0[2][255],
            BLACK + (XT5_SCENE_WHITE * 302. / 460.).round() as u16
        );
        let doubled = Response::xt5(2.).mosaic_lut();
        for c in 0..3 {
            for v in [64usize, 128, 200] {
                let (one, two) = (lut.0[c][v] - BLACK, doubled.0[c][v] - BLACK);
                assert!(
                    two.abs_diff(2 * one) <= 1,
                    "colour {c} byte {v}: {one} -> {two}"
                );
            }
        }
        assert_eq!(Response::xt5(4.).mosaic_lut().0[1][255], WHITE);
        assert_eq!(Response::xt5(f64::NAN), Response::xt5(1.));
    }

    /// A flat colour mosaiced with the X-T5 response at an offset site develops back exactly
    /// with the same response, and the neutral law's mosaic is unchanged.
    #[test]
    fn a_flat_colour_round_trips_through_the_xt5_response() {
        let (width, lines, pitch) = (24, 12, 64);
        let colour = [200u8, 100, 30];
        let rgb = colour.repeat(width);
        let response = Response::xt5(1.25);
        let lut = response.mosaic_lut();
        let mut bytes = vec![0u8; pitch * lines];
        for y in 0..lines {
            mosaic_line_with(
                &rgb,
                (y + 2, 3),
                &mut bytes[y * pitch..y * pitch + 2 * width],
                &lut,
            );
        }
        // Site (2, 3) is green, (2, 5) red, (3, 3) red, (2, 2) blue.
        let at = |y: usize, x: usize| {
            u16::from_le_bytes([bytes[y * pitch + 2 * x], bytes[y * pitch + 2 * x + 1]])
        };
        assert_eq!(at(0, 0), lut.0[1][100]);
        assert_eq!(at(0, 2), lut.0[0][200]);
        assert_eq!(at(1, 0), lut.0[0][200]);
        assert!(at(0, 0) < 7680 + BLACK);
        let raw = Raw::new(&bytes, pitch, width, lines, (2, 3), Cfa::XTrans)
            .unwrap()
            .with_response(response);
        for y in 0..lines {
            for x in 0..width {
                assert_eq!(raw.rgb(x, y), colour, "pixel ({x}, {y})");
            }
        }
        let (mut neutral, mut with) = ([0u8; 48], [0u8; 48]);
        mosaic_line(&rgb, 4, &mut neutral);
        mosaic_line_with(&rgb, (4, 0), &mut with, &Response::NEUTRAL.mosaic_lut());
        assert_eq!(neutral, with);
    }

    #[test]
    fn a_short_window_refuses() {
        assert!(Raw::new(&[0; 71], 12, 6, 6, (0, 0), Cfa::XTrans).is_err());
        assert!(Raw::new(&[0; 200], 10, 6, 6, (0, 0), Cfa::XTrans).is_err());
    }

    fn raw_of(
        width: usize,
        lines: usize,
        pitch: usize,
        f: impl Fn(usize, usize) -> u16,
    ) -> Vec<u8> {
        let mut bytes = vec![0u8; pitch * lines];
        for y in 0..lines {
            for x in 0..width {
                let i = y * pitch + 2 * x;
                bytes[i..i + 2].copy_from_slice(&f(x, y).to_le_bytes());
            }
        }
        bytes
    }

    /// Every bilinear stencil is a non-empty, normalised average of same-colour sites within
    /// the radius; the nearest law it is opt-in beside is unchanged.
    #[test]
    fn the_bilinear_stencil_is_a_normalised_same_colour_average() {
        for y in 0..6 {
            for x in 0..6 {
                for color in 0..3 {
                    let stencil = bilinear_stencil((0, 0), x, y, color);
                    assert!(!stencil.is_empty(), "site ({y}, {x}) colour {color}");
                    let total: f64 = stencil.iter().map(|t| t.2).sum();
                    assert!((total - 1.).abs() < 1e-12, "weights sum {total}");
                    for &(dy, dx, weight) in stencil {
                        assert!((dy, dx) != (0, 0));
                        assert!(dy.abs().max(dx.abs()) <= BILINEAR_RADIUS);
                        assert!(weight > 0.);
                        let (sy, sx) = (
                            (y as i64 + dy).rem_euclid(6) as usize,
                            (x as i64 + dx).rem_euclid(6) as usize,
                        );
                        assert_eq!(usize::from(XTRANS[sy][sx]), color);
                    }
                }
            }
        }
        // The nearest-site law is untouched: it reads the site `nearest()` declares, not the
        // bilinear average.
        let (width, lines, pitch) = (24usize, 12usize, 64usize);
        let bytes = raw_of(width, lines, pitch, |x, y| (1000 + 40 * y + 3 * x) as u16);
        let raw = Raw::new(&bytes, pitch, width, lines, (0, 0), Cfa::XTrans).unwrap();
        let (x, y) = (7usize, 5usize);
        let site = &nearest()[y % 6][x % 6];
        let expected = [0, 1, 2].map(|c| {
            raw.sample_at(
                (x as i64 + site[c].1) as usize,
                (y as i64 + site[c].0) as usize,
            )
        });
        assert_eq!(raw.sites(x, y), expected);
        let bilinear: [f64; 3] = raw.sites_bilinear(x, y, |_, s| f64::from(s));
        assert!(
            bilinear
                .iter()
                .zip(expected)
                .any(|(b, n)| (b - f64::from(n)).abs() > 1.)
        );
    }

    /// The bilinear average keeps a flat gray field exact and blends across horizontal,
    /// vertical and diagonal steps (it does not jump like the nearest-site law).
    #[test]
    fn the_bilinear_sampler_blends_gray_and_steps() {
        let (width, lines, pitch) = (24usize, 12usize, 64usize);
        // Flat gray: every colour, every pixel (borders included, through the tile fold).
        let flat = raw_of(width, lines, pitch, |_, _| 5000);
        let raw = Raw::new(&flat, pitch, width, lines, (0, 0), Cfa::XTrans).unwrap();
        for y in 0..lines {
            for x in 0..width {
                let got = raw.sites_bilinear(x, y, |_, s| f64::from(s));
                assert_eq!(
                    got.map(|v| v.round() as u16),
                    [5000; 3],
                    "flat pixel ({x}, {y})"
                );
            }
        }

        let interpolate = |raw: &Raw<'_>, x: usize, y: usize| -> [f64; 3] {
            raw.sites_bilinear(x, y, |_, s| f64::from(s))
        };
        let level = |v: [f64; 3]| v.map(|x| x.round() as i64);

        // Horizontal step at line 6: lines inside a side develop exactly; the rows beside the
        // step mix the two sides for every colour.
        let horizontal = raw_of(width, lines, pitch, |_, y| if y < 6 { 1000 } else { 9000 });
        let raw = Raw::new(&horizontal, pitch, width, lines, (0, 0), Cfa::XTrans).unwrap();
        for x in 2..width - 2 {
            for y in [1usize, 2, 3] {
                assert_eq!(level(interpolate(&raw, x, y)), [1000; 3], "top ({x}, {y})");
            }
            for y in [9usize, 10] {
                assert_eq!(
                    level(interpolate(&raw, x, y)),
                    [9000; 3],
                    "bottom ({x}, {y})"
                );
            }
            for y in [5usize, 6] {
                for (c, v) in interpolate(&raw, x, y).into_iter().enumerate() {
                    assert!(
                        v > 1000. && v < 9000.,
                        "horizontal edge colour {c} at ({x}, {y}): {v}"
                    );
                }
            }
        }

        // Vertical step at sample 12.
        let vertical = raw_of(width, lines, pitch, |x, _| if x < 12 { 1000 } else { 9000 });
        let raw = Raw::new(&vertical, pitch, width, lines, (0, 0), Cfa::XTrans).unwrap();
        for (x, want) in [(9usize, 1000i64), (14, 9000), (15, 9000)] {
            assert_eq!(level(interpolate(&raw, x, 5)), [want; 3], "vertical x={x}");
        }
        for x in [10usize, 11, 12, 13] {
            for (c, v) in interpolate(&raw, x, 5).into_iter().enumerate() {
                assert!(
                    v > 1000. && v < 9000.,
                    "vertical edge colour {c} at ({x}, 5): {v}"
                );
            }
        }
        // And the nearest-site law still jumps at the same step (no blending).
        let nearest: Vec<u16> = (9..14).map(|x| raw.sites(x, 5)[0]).collect();
        assert!(nearest.iter().all(|v| *v == 1000 || *v == 9000));
        assert!(nearest.contains(&1000) && nearest.contains(&9000));

        // Diagonal step: x + y < 20.
        let diagonal = raw_of(
            width,
            lines,
            pitch,
            |x, y| if x + y < 20 { 1000 } else { 9000 },
        );
        let raw = Raw::new(&diagonal, pitch, width, lines, (0, 0), Cfa::XTrans).unwrap();
        assert_eq!(level(interpolate(&raw, 4, 4)), [1000; 3]);
        assert_eq!(level(interpolate(&raw, 16, 10)), [9000; 3]);
        let mixed = interpolate(&raw, 10, 10);
        assert!(mixed.iter().any(|v| *v > 1000. && *v < 9000.));
        assert!(mixed.iter().all(|v| (1000. ..=9000.).contains(v)));
    }
}
