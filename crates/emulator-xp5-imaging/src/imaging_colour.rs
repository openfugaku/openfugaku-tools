//! Colour path of the RIFP still develop: the words the stock firmware programs into the
//! RIFP sub-block pages, and what a develop run does with them.
//!
//! One model serves every X-Processor 5 body: each stage below is selected by the registers
//! the run programs (its enable bit or its words), never by the firmware's name. A body whose
//! catalog record carries a `picture_calibration` option adds the two measured constants that
//! its registers cannot tell ([`CardRawCalibration`]): the level gain of a card RAW and a
//! quadratic lens-shading field to use when the run programs no radial table.
//!
//! # Where the words come from (static decode; `[S]` seen in the disassembly, `[G]` guess)
//!
//! A develop job builds a hardware parameter block (0xf70 bytes) from its function switches and
//! from the camera parameter store (a byte / a 16-bit value read by parameter id). One routine
//! packs each part of that block into a register image and the images are written through one
//! table per block of `{address, image offset, count}` rows (with a register queue the writes go
//! through the RIFP I/O DMA) `[S]`:
//!
//! | Image | Registers |
//! |---|---|
//! | +0x000 | 0xffd04000..0xffd040e8 |
//! | +0x0ec | 0xffd06000..0xffd060a8 (clip words 0xffd06088..) |
//! | +0x198 | 0xffd06100..0xffd06174, 0xffd06200..0xffd06330, 0xffd06400 |
//! | +0x348 | 0xffd07000.. and 0xffd0b800 |
//! | +0x3c8 | 0xffd07100, 0xffd07200..0xffd07274, 0xffd07300..0xffd0736c |
//! | +0x4b4, +0x4f4 | 0xffd08000.., 0xffd08100.. |
//! | +0x59c | 0xffd0a010..0xffd0a098 |
//! | +0x5f8..+0x8f8 | 0xffd0b000..0xffd0b724 |
//!
//! Offsets below are from 0xffd02000 (the RIFP window, which holds these pages). `[S]` marks a
//! role read from the disassembly, `[G]` a guess.
//!
//! # The stages the RIFP words select
//!
//! * Colour gains, 0xffd06168 bits 9..0 and 25..16 and 0xffd0616c bits 9..0: three 10-bit
//!   fields; unity 0x100 (what the firmware programs when it has no white balance result); the
//!   order red, green, blue is `[G]`.
//! * Stage switches, 0xffd06200: bit 8 from the job's matrix switch, bit 16 from its tone curve
//!   switch (the parameter builder calls the matrix builder and the curve builder when those
//!   switches are 1) `[S]`.
//! * Colour matrix, 0xffd06204..0xffd06218: nine 13-bit signed coefficients, two a word (bits
//!   12..0 and 28..16), the third of each row alone in the next word `[S]`; unity 0x400 `[G]`
//!   (the scale of the YCbCr matrix below).
//! * Tone curves, three tables of 31 points of 14 bits, two a word: 0xffd06224..0xffd06260,
//!   0xffd06264..0xffd062a0 and 0xffd062a4..0xffd062e0 (the builder copies one table to all
//!   three; red, green, blue in that order is `[G]`) `[S]`. The tables come from the firmware's
//!   list of 34 curves (0x4c bytes each: id, ten step bytes, 31 points) `[S]`. Ten 4-bit step
//!   fields, 0xffd0621c / 0xffd06220: each field is the binary logarithm of the input width of
//!   three consecutive segments, in units of the input range over the sum of the widths. Every
//!   curve of the list sums to 1536 units, and the list's straight line (id 16) has points that
//!   rise by 16383 / 1536 a unit `[S]`. That the 1536 units span the whole 14-bit input (not
//!   three quarters of it) is `[G]`.
//! * YCbCr block switches, 0xffd07100: bit 4 is the chroma matrix switch, bit 8 the 9 x 9 luma
//!   low-pass ([`LumaFilter`]), bit 14 the extra-colour bank ([`ExtraColour`]) `[S]`.
//! * YCbCr matrix, 0xffd07200..0xffd07210: nine 13-bit signed coefficients, two a word, in the
//!   order Y(R, G, B), Cb(R, G, B), Cr(R, G, B) `[S]`; unity 0x400: the firmware programs
//!   306, 601, 117 / -173, -339, 512 / 512, -429, -83, BT.601 full range `[S]`.
//! * Chroma matrix, 0xffd07234 (m00 bits 12..0, m01 bits 28..16) and 0xffd07238 (m11 bits
//!   12..0, m10 bits 28..16), 13-bit signed, unity 0x400: the builder writes the identity
//!   0x400, 0, 0, 0x400 when the stage is off, else a table entry of the job's film simulation
//!   scaled by the three saturation bytes; the monochrome film simulations get a zero matrix
//!   `[S]`. Row 0 is Cr and row 1 is Cb, each acting on `(Cr, Cb)` (the same layout and law
//!   as the X-Processor 4 YCbCr page in `emulator-xpp`). The firmware keeps the RGB matrix
//!   mild and sets the saturation here `[S]`.
//! * Luma bands, 0xffd07258: four luma bounds (one byte each) and five `(shift, gain)` pairs.
//!   Word i at 0xffd0725c + 4 i holds the shift in its low half (11-bit signed) and the gain in
//!   its high half (10-bit unsigned), both Q8: the band of the output luma Y (the first band
//!   whose bound is above Y, bounds are upper edges) scales the chroma differences by
//!   `f(Y) = gain[band] + ((shift[band] * Y) >> 8)` (`Cb = (Cb * f + 128) >> 8`, same for Cr,
//!   luma unchanged); the builder selects a per-film record from the camera store `[S]`,
//!   neutral is no bounds and `gain 0x100, shift 0`. The firmware's own words for the films
//!   (PROVIA bounds 64,128,192,230 shifts 128,64,0,-64,-256 gains 208,224,256,304,476;
//!   NOSTALGIC Neg 50,150,200,250 / 0,-150,-150,-150,-150 / 256,285,285,285,285; ETERNA BLEACH
//!   BYPASS 45,105,150,212 / 0,-150,0,150,0 / 256,282,220,132,256; monochrome neutral) are the
//!   law the model applies.
//! * Gain row, 0xffd06004..0xffd06054: 40 u16 points and the weights word
//!   0xffd06004 (6, 14, 12). Thirteen cubic Bezier segments with widths
//!   `[4,4,8,16,32,64,128,256,512,512,512,1024,1024]` (sum 4096, `T_BITS = 9`, 512 = x1) give
//!   `g(b)` from a 12-bit weighted luma `b`:
//!   `b = clamp(((wR >> 2) * 6 + (wG >> 2) * 14 + (wB >> 2) * 12) >> 5, 0, 4095)`. Applied
//!   after colour gains and before the film matrix and curves at 14-bit precision:
//!   `x14 = clamp((w * g + 256) >> 9, 0, 16383)`. Inert when all 40 u16 are 0 or all `0x0200`
//!   (the unity record).
//! * Tone white-balance gains, 0xffd06088 (R bits 13..0, G bits 29..16) and 0xffd0608c (B bits
//!   13..0) ([`tone_wb_gains`]): three 14-bit unsigned absolute Q12 white-balance factors
//!   (the same tone-page `+0x088/+0x08c` registers and law as `emulator-xpp`'s
//!   `with_absolute_white_balance`). On card-RAW develops, when all three channels are
//!   non-zero and not the neutral `0x3fff` fill, each sample maps directly to its unclamped
//!   14-bit level `((s - black) * 16383 / (white - black)) * gain / 4096` without a separate
//!   calibrated `card_raw_level_gain`.
//! * Processing group 13 wrapper, 0xffd0b500..0xffd0b5f4 ([`Group13`]): 62 words, two Q10
//!   matrices, two tone curves (31 points in ten cubic Bezier pieces: ten step fields, three
//!   control points a piece plus the shared start) and two
//!   enable bits. Inert when enable A (`0xffd0b500` bit 0) is clear.
//! * Extra-colour bank 0, 0xffd07300..0xffd07334 ([`ExtraColour`]): 16-bit slots holding a
//!   Q9 2 x 2 rotation `(u, v)` of `(Cr, Cb)`, the two tangent-window widths, amplitude and
//!   the two band tables (group A on luma `Y`, group B on `t = width * |v| / u` for `u > 0`,
//!   matching `emulator-xpp`'s `HueWindow`). Inert when header bit 14 is clear, the amplitude
//!   is zero or the matrix is the 128-identity.
//! * Selective colour, 0xffd08100..0xffd081a4 ([`SelectiveColour`]): the node law of the
//!   color-chrome library, header planes, six node rows, boundaries in degrees and a tint. Inert
//!   when the enable is clear, the mode is not 1, or the rows are not scaled copies of the two
//!   weak shapes.
//! * Luma low-pass, 0xffd07100 bit 8 and 0xffd07214..0xffd07232 ([`LumaFilter`]): a 15-tap
//!   octant-symmetric Q10 kernel for the developed 8-bit luma, `Y' = (sum k * Y + 420) >> 10`
//!   (`(i, j)` with `i <= j` in the order `(0,0) (0,1) (1,1) (0,2) .. (4,4)`); inert when bit 8
//!   is clear or the kernel is the identity.
//! * First-set 3D table, 0xffd08000..0xffd0803c ([`first_set_lut`]): enable bit 0, nine signed
//!   13-bit Q10 matrices each way, and the table pointer. The card-RAW develop takes the
//!   selector's answer: the `17^3` 12-bit node table at the pointer (or the firmware stored
//!   copy), or no table when the enable is clear or the pointer is 0. The still-channel
//!   develop keeps the static `0xff960000` table ([`FilmLut`]) the boot code leaves there.
//! * Radial lens-shading table, 0xffd0509c..0xffd050d0 ([`radial_shading_table`]): 13 nodes of
//!   two interleaved Q11 curves at `r^2 = k / 12` on the sensor frame, the two halves averaged
//!   into one field. The firmware programs a different table per focal length. Inert when the
//!   words are zero.
//!
//! # What a run does
//!
//! Input: the RAW samples of the frame. With the bilinear demosaic ([`ColourPath::bilinear`])
//! each colour is the inverse-distance-weighted average of its same-colour sites within two
//! sites (`xtrans::Raw::sites_bilinear`); with the colour-ratio refinement
//! ([`ColourPath::chroma_ratio`]) the pixel keeps that luma and takes the ratio of the radius-4
//! (9 x 9) same-colour average; otherwise the shared nearest-site law develops it. The lens
//! shading field and the level gain, when present, scale the linear level and the clip comes
//! after both. Then, in this order `[G]`: colour gains; the gain row; the colour matrix when
//! its switch is set; the tone curves when their switch is set, else the declared sRGB
//! encoding; 14 to 8 bits; the YCbCr matrix when programmed, else BT.601 full range; the chroma
//! matrix when its switch is set; the luma bands when programmed; the 3D table (first-set
//! selector or the static `0xff960000` one). On the packed 4:2:2 output the selective-colour
//! node law runs on the pair's shared chroma, then the group 13 wrapper (or the extra-colour
//! law) on the pixel YCbCr; the packed chroma is the average of the two outputs
//! ([`PairLaw::SharedAverage`]; the selective-colour and extra-colour laws change no chroma
//! order). The luma low-pass, when enabled, filters the developed 8-bit luma plane in the
//! caller ([`LumaFilter::plane`]).
//!
//! A path no stage changes is the declared law ([`ColourPath::is_declared`]): the caller keeps
//! the declared development, bit for bit ([`ColourPath::ycbcr`]).
//!
//! # Evidence and limits
//!
//! Against the physical X-T50 1.32 (in-camera RAW conversion of a card RAF, strict emulator,
//! every stage's words read from the registers the run programs):
//!
//! * The calibrated develop agrees with the camera's five film planes (PROVIA, CLASSIC CHROME,
//!   NOSTALGIC Neg, ETERNA BLEACH BYPASS, ACROS) to a mean absolute Y error of 1.6 to 2.6
//!   levels of 255, with Cb and Cr mean absolute errors of at most 3.6 levels.
//! * What the model does not have: noise reduction, sharpening, film grain, the 4:2:2
//!   rounding of each stage, and the sensor's own high-frequency detail (about 1.4x the model's
//!   on the reference scene). The colour residual on film 9 is the extra-colour stage's bias:
//!   the model's chroma spread is wider than the camera's.
//! * The main tone curves are the firmware's 31 points interpolated linearly between points
//!   (interpolating them as the cubic pieces their table describes was not closer against the
//!   camera); the group 13 wrapper's two curves are the ten cubic Bezier pieces their step
//!   fields and points describe.
//! * The lens-shading field is fitted on luma: the camera's shading sits before its colour
//!   matrix and chroma noise reduction, so the model's chroma error rises slightly on the
//!   films whose colour residual is the extra-colour stage.
//! * Nothing here was confirmed against another body's camera planes; on another body the same
//!   model reads that body's own register words and its catalog calibration, if any. A body
//!   whose card-RAW develop programs no first-set selector words selects no 3D table there:
//!   the static `0xff960000` table stays the still-channel develop's.
use fujimod_emulator_imaging::xtrans;
use std::sync::{Arc, Mutex};

/// Measured calibration of a body's card-RAW develop: the level gain the camera applies to a
/// RAW the still channel did not record, and the quadratic lens-shading field to use when the
/// firmware's register words carry no radial table. The model itself is the same for every
/// body (its stages are read from the registers the firmware programs); this is the per-body
/// option a firmware catalog record declares as `picture_calibration`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CardRawCalibration {
    /// Level gain E: the 14-bit linear level of a sample before the programmed pipeline is
    /// `clip(round(lin_raw * E), 0, 16383)`.
    pub level_gain: f64,
    /// Fitted quadratic shading field `(c1, c2, c3, c4, c5)`; `None` for no field.
    pub shading: Option<[f64; 5]>,
}

impl Default for CardRawCalibration {
    /// The neutral calibration: level gain 1 and no fitted shading field.
    fn default() -> Self {
        Self {
            level_gain: 1.0,
            shading: None,
        }
    }
}

impl CardRawCalibration {
    /// Exposure `1 / E` that makes [`linear_levels`] produce `clip(round(lin_raw * E), 0, FULL)`.
    pub fn exposure(&self) -> f64 {
        1.0 / self.level_gain
    }
}

/// RIFP word offset (from `0xffd02000`) of the tone page's absolute Q12 white-balance gains
/// (`0xffd06088`: bits 13..0 = red, bits 29..16 = green; `0xffd0608c`: bits 13..0 = blue;
/// 14-bit unsigned each). Same tone-page `+0x088/+0x08c` registers as X-Processor 4
/// (`emulator-xpp::FirmwareColor::with_absolute_white_balance`).
pub const TONE_WB_GAINS: u64 = 0x4088;

/// Parse the tone page's absolute Q12 white-balance gains ([`TONE_WB_GAINS`]) from the RIFP
/// words `word` (offsets from `0xffd02000`) as `[red, green, blue]`. Returns `None` when any
/// channel is zero or all three hold the firmware's neutral `0x3fff` fill.
pub fn tone_wb_gains(word: impl Fn(u64) -> u32) -> Option<[u16; 3]> {
    let rg = word(TONE_WB_GAINS);
    let r = (rg & 0x3fff) as u16;
    let g = ((rg >> 16) & 0x3fff) as u16;
    let b = (word(TONE_WB_GAINS + 4) & 0x3fff) as u16;
    if r == 0 || g == 0 || b == 0 || [r, g, b] == [FULL as u16; 3] {
        return None;
    }
    Some([r, g, b])
}

/// RIFP word offset (from `0xffd02000`) of the firmware's focal/lens-dependent radial
/// lens-shading table (`0xffd0509c`): 13 nodes of two interleaved Q11 curves, low half and
/// high half of each 32-bit word, at isotropic `r^2 = k / 12` (k = 0..12) on the sensor
/// frame; the 14th word at `+0x34` repeats the corner node. Frames at 17.0, 25.1, 27.4,
/// 44.0, 53.2 and 70.0 mm each program a distinct table; equal focal lengths are
/// byte-identical.
pub const RADIAL_SHADING_TABLE: u64 = 0x309c;
/// Number of radial nodes of [`RADIAL_SHADING_TABLE`] (`k = 0..12` at `r^2 = k / 12`).
pub const RADIAL_SHADING_NODES: usize = 13;

/// Parse the radial lens-shading table ([`RADIAL_SHADING_TABLE`]) from the RIFP words `word`
/// (offsets from `0xffd02000`): 13 words, low and high 16-bit halves the two Q11 curves,
/// reduced to their scalar average `0.5 * (low + high) / 2048` per node (1.0 = 2048). `None`
/// when every word is zero (a develop that programs no table). The two curves differ by
/// ~5-20 % at the edge; the average is the field, since no colour-channel, axis or spatial
/// split matched the camera planes better.
pub fn radial_shading_table(word: impl Fn(u64) -> u32) -> Option<[f64; RADIAL_SHADING_NODES]> {
    let words: [u32; RADIAL_SHADING_NODES] =
        std::array::from_fn(|k| word(RADIAL_SHADING_TABLE + 4 * k as u64));
    if words.iter().all(|word| *word == 0) {
        return None;
    }
    Some(std::array::from_fn(|k| {
        let word = words[k];
        (f64::from(word & 0xffff) + f64::from(word >> 16)) / (2.0 * 2048.0)
    }))
}

/// The lens-shading (peripheral-illumination) field of a develop: a smooth multiplicative
/// gain on the linear level of every RAW sample. With the radial table the firmware programs
/// ([`Shading::radial`]) it is the piecewise-linear curve over isotropic
/// `r^2 = ((x - W/2)^2 + (y - H/2)^2) / ((W/2)^2 + (H/2)^2)` (1 at the frame corners), nodes
/// `k / 12` (`k = 0..12`). Without one, a body's catalog calibration may supply the fitted
/// quadratic field ([`Shading::quadratic`]) `exp(c1 u + c2 v + c3 u^2 + c4 v^2 + c5 u v)` with
/// `u = (x - W/2) / (W/2)` and `v = (y - H/2) / (H/2)` on the sensor frame.
///
/// The field is applied to the RAW-derived linear level before the programmed tone curve,
/// with the exposure: the developed 14-bit level of a sample is
/// `clip(round(lin_raw * at(x, y) * E), 0, FULL)` = `clip(round(lin_raw * gain(x, y)), 0, FULL)`
/// with `lin_raw` the unclamped linear level ([`linear_levels_unclipped`]) and `E = 1 /
/// exposure` ([`develop_422_line_unclipped`]). f64 field per sample pixel, one multiply per
/// channel. Opt-in ([`ColourPath::with_shading`]); without the stage [`ColourPath::shading`]
/// is `None`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shading {
    /// Coefficients `(c1, c2, c3, c4, c5)` of the quadratic form; all zero when [`Shading::table`]
    /// is set.
    pub c: [f64; 5],
    /// Half the sensor frame the field is defined on (pixels, lines): `u` and `v` run -1..1.
    pub half: [f64; 2],
    /// Exposure (`1 / E`) applied after the field and before the clip.
    pub exposure: f64,
    /// Radial table ([`radial_shading_table`]): 13 nodes at `r^2 = k / 12`; `None` evaluates
    /// the quadratic form `c` instead.
    pub table: Option<[f64; RADIAL_SHADING_NODES]>,
}

impl Shading {
    /// The radial field of the RIFP shading table words (`word` offsets from `0xffd02000`) on
    /// a `width` x `lines` sensor frame at `exposure`; `None` when the 13 words are zero.
    pub fn radial(
        width: usize,
        lines: usize,
        word: impl Fn(u64) -> u32,
        exposure: f64,
    ) -> Option<Self> {
        radial_shading_table(word).map(|table| Self {
            c: [0.0; 5],
            half: [width as f64 / 2.0, lines as f64 / 2.0],
            exposure,
            table: Some(table),
        })
    }
    /// A fitted quadratic field `c` on a `width` x `lines` sensor frame at `exposure`.
    pub fn quadratic(c: [f64; 5], width: usize, lines: usize, exposure: f64) -> Self {
        Self {
            c,
            half: [width as f64 / 2.0, lines as f64 / 2.0],
            exposure,
            table: None,
        }
    }
    /// The field alone at sample `x` of line `y` of the frame: the radial table interpolated
    /// linearly on `r^2` when `table` is set, otherwise the quadratic `exp` form (1.000 at
    /// its centre).
    pub fn at(&self, x: usize, y: usize) -> f64 {
        if let Some(table) = &self.table {
            let dx = x as f64 - self.half[0];
            let dy = y as f64 - self.half[1];
            let r2 =
                (dx * dx + dy * dy) / (self.half[0] * self.half[0] + self.half[1] * self.half[1]);
            let last = (RADIAL_SHADING_NODES - 1) as f64;
            let position = (r2 * last).clamp(0.0, last);
            let index = (position.floor() as usize).min(RADIAL_SHADING_NODES - 2);
            let f = position - index as f64;
            table[index] + f * (table[index + 1] - table[index])
        } else {
            let u = (x as f64 - self.half[0]) / self.half[0];
            let v = (y as f64 - self.half[1]) / self.half[1];
            let c = self.c;
            (c[0] * u + c[1] * v + c[2] * u * u + c[3] * v * v + c[4] * u * v).exp()
        }
    }
    /// The factor the stage applies to the unclamped 14-bit linear level of sample `x` of line
    /// `y`: the field times the exposure `E = 1 / exposure`.
    pub fn gain(&self, x: usize, y: usize) -> f64 {
        self.at(x, y) / self.exposure
    }
}

/// Base and byte span of the XP5 3D LUT register bank (`0xff960000..0xff96d000`).
pub const FILM_LUT_BASE: u64 = 0xff96_0000;
pub const FILM_LUT_SIZE: u64 = 0xd000;
const LUT_AXIS: usize = 17;
/// Bytes of the table window at `0xff960000`: 8 banks of 729 nodes, 8 bytes a node.
const LUT_TABLE_SIZE: usize = 8 * 729 * 8;
const LUT_TO_RGB: u64 = 0xcb00;
const LUT_TO_YCBCR: u64 = 0xcb18;
/// Bit 0 selects which of the two table buffers the stage reads.
const LUT_BUFFER_SELECT: u64 = 0xcb30;

/// Shared backing store for the `0xff960000..0xff96d000` 3D LUT register pages written by
/// `imgdc_register_table_write` (`01375710` on X-S20 3.30) and read during RIFP still develop.
///
/// For every job the firmware writes the two matrices, the whole table (`0xb640` bytes at
/// `0xff960000`) and last `0xff96cb30`, whose bit 0 it sets to the inverse of the value it reads
/// back (`0137581c`, `02ca2688`, `02e94ea8`), or keeps when the job asks to (context `+0x2d0`
/// == 1) `[S]`. That is a double buffer: a table goes into the buffer the stage is not reading,
/// and the write of `0xff96cb30` hands it over `[G]`. Bit 0 is not an on/off switch: read as
/// one, it dropped the table from every other still.
#[derive(Clone, Debug)]
pub struct FilmLutMemory(Arc<Mutex<FilmLutBuffers>>);

#[derive(Debug)]
struct FilmLutBuffers {
    /// Everything but the table window: matrices, buffer select and the rest of the pages.
    registers: Vec<u8>,
    tables: [Vec<u8>; 2],
}

impl FilmLutBuffers {
    fn selected(&self) -> usize {
        usize::from(self.registers[LUT_BUFFER_SELECT as usize] & 1)
    }
}

impl Default for FilmLutMemory {
    fn default() -> Self {
        Self::new()
    }
}

impl FilmLutMemory {
    pub fn new() -> Self {
        Self(Arc::new(Mutex::new(FilmLutBuffers {
            registers: vec![0u8; FILM_LUT_SIZE as usize],
            tables: [vec![0u8; LUT_TABLE_SIZE], vec![0u8; LUT_TABLE_SIZE]],
        })))
    }

    /// Record a write of `size` little-endian bytes at bus `address` inside `0xff960000..0xff96d000`.
    /// A write to the table window goes to the buffer the stage is not reading.
    pub fn write(&self, address: u64, size: u8, value: u64) {
        let Some(offset) = address.checked_sub(FILM_LUT_BASE) else {
            return;
        };
        let offset = offset as usize;
        let bytes = value.to_le_bytes();
        let n = usize::from(size).min(8);
        let mut buffers = self.0.lock().unwrap();
        if offset + n <= LUT_TABLE_SIZE {
            let idle = 1 - buffers.selected();
            buffers.tables[idle][offset..offset + n].copy_from_slice(&bytes[..n]);
        } else if offset + n <= buffers.registers.len() {
            buffers.registers[offset..offset + n].copy_from_slice(&bytes[..n]);
        }
    }

    /// Read a 32-bit little-endian word at `offset` from `0xff960000` as the stage sees it: a
    /// table word comes from the selected buffer.
    pub fn word(&self, offset: u64) -> u32 {
        let offset = offset as usize;
        let buffers = self.0.lock().unwrap();
        let source = if offset + 4 <= LUT_TABLE_SIZE {
            &buffers.tables[buffers.selected()]
        } else {
            &buffers.registers
        };
        if offset + 4 <= source.len() {
            u32::from_le_bytes(source[offset..offset + 4].try_into().unwrap())
        } else {
            0
        }
    }

    /// Replace a page slice from restored `BringupStub` entries (offsets relative to `page_base`).
    /// The stub keeps one word for each address, the last one written; the write of
    /// `0xff96cb30` that follows every table makes that table the selected one, so both buffers
    /// get it.
    pub fn load_page_words(
        &self,
        page_base: u64,
        page_size: u64,
        words: impl Iterator<Item = (u64, u64)>,
    ) {
        let Some(page_offset) = page_base.checked_sub(FILM_LUT_BASE) else {
            return;
        };
        let mut buffers = self.0.lock().unwrap();
        let start = page_offset as usize;
        let end = (start + page_size as usize).min(FILM_LUT_SIZE as usize);
        if start >= end {
            return;
        }
        buffers.registers[start..end].fill(0);
        for table in &mut buffers.tables {
            if start < LUT_TABLE_SIZE {
                table[start..end.min(LUT_TABLE_SIZE)].fill(0);
            }
        }
        for (off, val) in words {
            let at = start + off as usize;
            if at + 4 > end {
                continue;
            }
            let bytes = (val as u32).to_le_bytes();
            if at + 4 <= LUT_TABLE_SIZE {
                for table in &mut buffers.tables {
                    table[at..at + 4].copy_from_slice(&bytes);
                }
            } else {
                buffers.registers[at..at + 4].copy_from_slice(&bytes);
            }
        }
    }
}

/// A 17 x 17 x 17 3D lookup table of 12-bit RGB nodes unpacked from the 8-bank XP5 SRAM
/// (`0xff960000..0xff96b640`), with the Q10 matrices that convert YCbCr to RGB (`0xff96cb00`)
/// and back to YCbCr (`0xff96cb18`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilmLut {
    nodes: Vec<[u16; 3]>,
    to_rgb: [[i32; 3]; 3],
    to_ycbcr: [[i32; 3]; 3],
}

impl FilmLut {
    /// Decode from `word(offset)` where `offset` is from `0xff960000` and a table word comes
    /// from the selected buffer ([`FilmLutMemory::word`]). Returns `None` when a matrix is zero
    /// or all unpacked nodes are zero.
    pub fn from_words(word: impl Fn(u64) -> u32) -> Option<Self> {
        let to_rgb = matrix(&word, LUT_TO_RGB, false);
        let to_ycbcr = matrix(&word, LUT_TO_YCBCR, false);
        if to_rgb == [[0; 3]; 3] || to_ycbcr == [[0; 3]; 3] {
            return None;
        }
        let mut nodes = Vec::with_capacity(LUT_AXIS * LUT_AXIS * LUT_AXIS);
        for b in 0..LUT_AXIS {
            for g in 0..LUT_AXIS {
                for r in 0..LUT_AXIS {
                    let bank = ((b & 1) << 2) | ((g & 1) << 1) | (r & 1);
                    let index = (b >> 1) * 81 + (g >> 1) * 9 + (r >> 1);
                    let off = ((bank * 729 + index) * 8) as u64;
                    let w0 = word(off);
                    let w1 = word(off + 4);
                    nodes.push([
                        (w0 & 0xfff) as u16,
                        ((w0 >> 16) & 0xfff) as u16,
                        (w1 & 0xfff) as u16,
                    ]);
                }
            }
        }
        if nodes.iter().all(|n| *n == [0, 0, 0]) {
            return None;
        }
        Some(Self {
            nodes,
            to_rgb,
            to_ycbcr,
        })
    }

    /// Decode a 17 x 17 x 17 node table stored as the XP5 8-bank packed 12-bit node layout
    /// (`0xb640` bytes, the same layout [`FilmLut::from_words`] reads from `0xff960000`),
    /// with the two Q10 matrices given directly (the first-set `0xffd08004`/`0xffd0801c`
    /// fields). Returns `None` when either matrix is zero, the buffer is short, or all nodes
    /// are zero.
    pub fn from_table_bytes(
        bytes: &[u8],
        to_rgb: [[i32; 3]; 3],
        to_ycbcr: [[i32; 3]; 3],
    ) -> Option<Self> {
        if to_rgb == [[0; 3]; 3] || to_ycbcr == [[0; 3]; 3] || bytes.len() < 8 * 729 * 8 {
            return None;
        }
        let mut nodes = Vec::with_capacity(LUT_AXIS * LUT_AXIS * LUT_AXIS);
        for b in 0..LUT_AXIS {
            for g in 0..LUT_AXIS {
                for r in 0..LUT_AXIS {
                    let bank = ((b & 1) << 2) | ((g & 1) << 1) | (r & 1);
                    let index = (b >> 1) * 81 + (g >> 1) * 9 + (r >> 1);
                    let off = (bank * 729 + index) * 8;
                    let w0 = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
                    let w1 = u32::from_le_bytes(bytes[off + 4..off + 8].try_into().unwrap());
                    nodes.push([
                        (w0 & 0xfff) as u16,
                        ((w0 >> 16) & 0xfff) as u16,
                        (w1 & 0xfff) as u16,
                    ]);
                }
            }
        }
        if nodes.iter().all(|n| *n == [0, 0, 0]) {
            return None;
        }
        Some(Self {
            nodes,
            to_rgb,
            to_ycbcr,
        })
    }

    /// Transform `[Y, Cb, Cr]` (`Cb, Cr` centred at 0) through `to_rgb`, trilinear 17^3
    /// interpolation, and `to_ycbcr`.
    pub fn apply(&self, ycc: [f64; 3]) -> [f64; 3] {
        let q10 = |m: [i32; 3], v: [f64; 3]| {
            (f64::from(m[0]) * v[0] + f64::from(m[1]) * v[1] + f64::from(m[2]) * v[2]) / 1024.0
        };
        let rgb = self.to_rgb.map(|row| q10(row, ycc));
        let p = rgb.map(|v| v.clamp(0.0, 255.0) / 255.0 * (LUT_AXIS - 1) as f64);
        let i = p.map(|v| (v as usize).min(LUT_AXIS - 2));
        let f: [f64; 3] = std::array::from_fn(|c| p[c] - i[c] as f64);
        let mut sum = [0.0; 3];
        for corner in 0..8usize {
            let d = [corner & 1, corner >> 1 & 1, corner >> 2 & 1];
            let weight: f64 = (0..3)
                .map(|c| if d[c] == 1 { f[c] } else { 1.0 - f[c] })
                .product();
            let node = self.nodes
                [(i[0] + d[0]) + LUT_AXIS * (i[1] + d[1]) + LUT_AXIS * LUT_AXIS * (i[2] + d[2])];
            for c in 0..3 {
                sum[c] += weight * f64::from(node[c]);
            }
        }
        let rgb_out = sum.map(|v| v * 255.0 / 4095.0);
        self.to_ycbcr.map(|row| q10(row, rgb_out))
    }
}

/// Largest 14-bit level.
const FULL: i32 = 0x3fff;
/// Points of one tone curve.
pub const POINTS: usize = 31;

const GAINS: u64 = 0x4168;
const SWITCHES: u64 = 0x4200;
const MATRIX: u64 = 0x4204;
const STEPS: u64 = 0x421c;
const CURVES: [u64; 3] = [0x4224, 0x4264, 0x42a4];
const YC_SWITCHES: u64 = 0x5100;
const YCBCR: u64 = 0x5200;
const CHROMA: u64 = 0x5234;
const LUMA_BANDS: u64 = 0x5258;

/// XP5 40-u16 gain row (`0xffd06004..0xffd06054`), offsets from `0xffd02000`.
const GAIN_ROW_WEIGHTS: u64 = 0x4004;
const GAIN_ROW: u64 = 0x4008;
const GAIN_ROW_POINTS: usize = 40;
const GAIN_ROW_WIDTHS: [usize; 13] = [4, 4, 8, 16, 32, 64, 128, 256, 512, 512, 512, 1024, 1024];

/// XP5 processing group 13 wrapper (`0xffd0b500..0xffd0b5f4`), offsets from `0xffd02000`.
const GROUP13_ENABLE_A: u64 = 0x9500;
const GROUP13_TO_RGB: u64 = 0x9504;
const GROUP13_TO_YCBCR: u64 = 0x951c;
const GROUP13_STEPS_A: u64 = 0x9534;
const GROUP13_CURVE_A: u64 = 0x953c;
const GROUP13_MATRIX: u64 = 0x9588;
const GROUP13_STEPS_B: u64 = 0x95a0;
const GROUP13_CURVE_B: u64 = 0x95a8;
const GROUP13_ENABLE_B: u64 = 0x95f4;

/// XP5 9 x 9 luma low-pass (`0xffd07100` bit 8 enable, `0xffd07214..0xffd07232` kernel),
/// offsets from `0xffd02000`.
const LUMA_FILTER_ENABLE: u64 = 0x5100;
const LUMA_FILTER_KERNEL: u64 = 0x5214;
/// The rounding of the luma-filter law `(sum k * Y + LUMA_ROUND) >> 10` (the X70 law's 420;
/// with it the identity kernel `(0x3ff, 0, ..)` leaves every 8-bit luma unchanged).
const LUMA_ROUND: i64 = 420;
/// The octant offsets of the 15 luma-kernel taps, in register order (`i <= j`).
const LUMA_OCTANT: [(i32, i32); 15] = [
    (0, 0),
    (0, 1),
    (1, 1),
    (0, 2),
    (1, 2),
    (2, 2),
    (0, 3),
    (1, 3),
    (2, 3),
    (3, 3),
    (0, 4),
    (1, 4),
    (2, 4),
    (3, 4),
    (4, 4),
];

/// XP5 extra-colour bank 0 (`0xffd07100` bit 14 enable and mode bits 24-25, words
/// `0xffd07300..0xffd07334`), offsets from `0xffd02000`.
const EXTRA_COLOUR_HEADER: u64 = 0x5100;
/// Group-4 header bit 14: the extra-colour stage runs (`job[0x0f]`).
const EXTRA_COLOUR_ENABLE: u32 = 1 << 14;
/// Group-4 header bits 24-25: the extra-colour mode (0 for film-9 / film-12, 2 for film-11).
const EXTRA_COLOUR_MODE_SHIFT: u32 = 24;
/// The extra-colour bank 0 words (bank 1, the same 128-identity, sits at `+0x38`).
const EXTRA_COLOUR_BANK: u64 = 0x5300;
/// The 2 x 2 matrix of the inert words: the 128-identity (film-1/4 bank 0 and bank 1).
const EXTRA_COLOUR_IDENTITY: [i32; 4] = [128, 0, 0, 128];

/// X-T50 1.32 selective-colour block (`0xffd08100..0xffd081a4`), offsets from `0xffd02000`.
const SELECTIVE_ENABLE: u64 = 0x6100;
const SELECTIVE_MODE: u64 = 0x6104;
/// The mode word of the node law (the only decoded reading).
const SELECTIVE_NODE_LAW: u32 = 1;
/// Twelve signed 13-bit header values, the six `(a, b)` chroma planes, two a word.
const SELECTIVE_HEADER: u64 = 0x6108;
/// Six node rows' codes: three bytes a node (`codes[0]`, `codes[1]`, `codes[2]`; the fourth
/// byte is zero in every traced block).
const SELECTIVE_CODES: u64 = 0x6120;
/// Six node rows' four signed 11-bit `primary` fields, two a word (12 words).
const SELECTIVE_PRIMARY: u64 = 0x6138;
/// Six node rows' four 12-bit `secondary` fields, two a word (12 words).
const SELECTIVE_SECONDARY: u64 = 0x6168;
/// The six node boundaries (hue, 1/64 degree), two a word.
const SELECTIVE_BOUNDS: u64 = 0x6198;
/// The two tint halfwords (`512, 512` in the traced film-1/4 block): carried, not part of the
/// node law.
const SELECTIVE_TINT: u64 = 0x61a4;
/// One hue turn in the law's unit, 1/64 degree (`X70_CHROME_TURN`).
const SELECTIVE_TURN: u32 = 360 * 64;
/// `atan(i / 64)` in 1/64 degree, `i = 0..64` (law.py `ATAN`, `X70_CHROME_ATAN`).
const SELECTIVE_ATAN: [u32; 65] = [
    0, 57, 115, 172, 229, 286, 343, 399, 456, 512, 568, 624, 680, 735, 790, 844, 898, 952, 1005,
    1058, 1111, 1163, 1214, 1265, 1316, 1366, 1415, 1464, 1512, 1560, 1607, 1654, 1700, 1746, 1791,
    1835, 1879, 1922, 1965, 2007, 2048, 2089, 2130, 2169, 2209, 2247, 2285, 2323, 2360, 2396, 2432,
    2467, 2502, 2536, 2570, 2603, 2636, 2668, 2700, 2731, 2762, 2792, 2822, 2851, 2880,
];
/// The two X100VI 1.31 Weak row shapes: Color Chrome (ordinary profile `10` row 0) and FX Blue
/// (profile `01` row 1). Every decoded profile row is a scaled copy of one of them (law.py
/// `SHAPE_SOURCE` / `derive`, `X70_CHROME_SHAPES`): the X-T50 block carries the profile's rows
/// only, so the family and scale of each node come from this match.
const SELECTIVE_SHAPES: [SelectiveShape; 2] = [
    SelectiveShape {
        codes: [17, 160, 250],
        primary: [0, -229, 0, 0],
        secondary: [128, 143, 0, 0],
    },
    SelectiveShape {
        codes: [160, 224, 250],
        primary: [0, -512, 0, 0],
        secondary: [128, 448, 0, 0],
    },
];

/// XP5 first-set 3D table selector (`0xffd08000..0xffd0803c`), offsets from `0xffd02000`.
const FIRST_TABLE_ENABLE: u64 = 0x6000;
const FIRST_TABLE_TO_RGB: u64 = 0x6004;
const FIRST_TABLE_TO_YCBCR: u64 = 0x601c;
const FIRST_TABLE_PTR_LO: u64 = 0x6034;
const FIRST_TABLE_PTR_HI: u64 = 0x6038;
const FIRST_TABLE_SECOND_ENABLE: u64 = 0x603c;
const TABLE_DATA_SIZE: usize = 0xb640;
const TABLE_PTR_BASE: u64 = 0x1_f7f0_0000;
const TABLE_STRIDE: u64 = 0xb640;
const FIRMWARE_TABLE_BASE: u64 = 0x1d1_dd88;

/// One 40-u16 gain row: 13 cubic Bezier segments over a 12-bit weighted luma.
#[derive(Clone, Debug, PartialEq, Eq)]
struct GainRow {
    weights: [i32; 3],
    lut: Box<[u16; 4096]>,
}

fn bezier_row(points: &[u16; GAIN_ROW_POINTS]) -> Box<[u16; 4096]> {
    const T_BITS: i64 = 9;
    const S: i64 = 1 << T_BITS;
    let mut row = Box::new([0u16; 4096]);
    let mut start = 0usize;
    for (segment, width) in GAIN_ROW_WIDTHS.into_iter().enumerate() {
        let n = width as i64;
        for b in start..start + width {
            let t = ((b - start) as i64 * S) / n;
            let u = S - t;
            let p = |i: usize| i64::from(points[3 * segment + i]);
            let out = (u * u * u * p(0)
                + 3 * u * u * t * p(1)
                + 3 * u * t * t * p(2)
                + t * t * t * p(3)
                + ((S * S * S) >> 1))
                >> (3 * T_BITS);
            row[b] = out.clamp(0, i64::from(u16::MAX)) as u16;
        }
        start += width;
    }
    row
}

impl GainRow {
    /// Parse from `word` offsets (from `0xffd02000`); `None` when the 40 u16 are all 0 or
    /// all `0x0200` (the unity record).
    fn from_words(word: impl Fn(u64) -> u32) -> Option<Self> {
        let points: [u16; GAIN_ROW_POINTS] = std::array::from_fn(|i| {
            let i = i as u64;
            ((word(GAIN_ROW + i / 2 * 4) >> (i % 2 * 16)) & 0xffff) as u16
        });
        if points.iter().all(|p| *p == 0) || points.iter().all(|p| *p == 0x0200) {
            return None;
        }
        let weights = word(GAIN_ROW_WEIGHTS);
        Some(Self {
            weights: [
                (weights & 0xff) as i32,
                (weights >> 8 & 0xff) as i32,
                (weights >> 16 & 0xff) as i32,
            ],
            lut: bezier_row(&points),
        })
    }

    /// 12-bit weighted luma of 14-bit linear RGB (`6R + 14G + 12B`).
    fn luma(&self, rgb: [i32; 3]) -> usize {
        let weighted = (0..3)
            .map(|c| i64::from(rgb[c] >> 2) * i64::from(self.weights[c]))
            .sum::<i64>()
            >> 5;
        weighted.clamp(0, 4095) as usize
    }

    /// Apply the row to 14-bit linear RGB at 14-bit precision: `clamp((w * g + 256) >> 9, 0, FULL)`.
    fn apply(&self, rgb: [i32; 3]) -> [i32; 3] {
        let gain = i64::from(self.lut[self.luma(rgb)]);
        rgb.map(|w| ((i64::from(w) * gain + 256) >> 9).clamp(0, i64::from(FULL)) as i32)
    }
}

/// Decode the first-set 3D table selected by the `0xffd08000..0xffd0803c` words, reading
/// `0xb640` bytes from the pointer (then from the firmware stored table at
/// `0x1d1dd88 + type * 0xb640`) through `read`. `None` when disabled, pointer 0, or neither
/// copy decodes to a nonzero node table with nonzero matrices.
pub fn first_set_lut(
    word: impl Fn(u64) -> u32,
    mut read: impl FnMut(u64, usize) -> Option<Vec<u8>>,
) -> Option<FilmLut> {
    if word(FIRST_TABLE_ENABLE) & 1 == 0 {
        return None;
    }
    let _second_enable = word(FIRST_TABLE_SECOND_ENABLE) & 1;
    let ptr = u64::from(word(FIRST_TABLE_PTR_LO)) | (u64::from(word(FIRST_TABLE_PTR_HI) & 7) << 32);
    if ptr == 0 {
        return None;
    }
    let to_rgb = matrix(&word, FIRST_TABLE_TO_RGB, false);
    let to_ycbcr = matrix(&word, FIRST_TABLE_TO_YCBCR, false);
    if let Some(bytes) = read(ptr, TABLE_DATA_SIZE)
        && let Some(lut) = FilmLut::from_table_bytes(&bytes, to_rgb, to_ycbcr)
    {
        return Some(lut);
    }
    let offset = ptr.checked_sub(TABLE_PTR_BASE)?;
    let kind = offset / TABLE_STRIDE;
    if offset % TABLE_STRIDE != 0 || kind >= 4 {
        return None;
    }
    let bytes = read(FIRMWARE_TABLE_BASE + kind * TABLE_STRIDE, TABLE_DATA_SIZE)?;
    FilmLut::from_table_bytes(&bytes, to_rgb, to_ycbcr)
}

/// The luma-band stage: four luma bounds and five `(shift, gain)` chroma multipliers (Q8).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LumaBands {
    /// Upper edge of bands 0..3 (the last band has no bound); a luma equal to a bound is in
    /// the upper band.
    pub bounds: [i32; 4],
    /// Signed 11-bit shift per band.
    pub shift: [i32; 5],
    /// Unsigned 10-bit gain per band, unity 0x100.
    pub gain: [i32; 5],
}

impl LumaBands {
    /// The chroma multiplier (Q8) at luma `y`.
    pub fn at(&self, y: i32) -> i32 {
        let mut band = 0;
        while band < 4 && y >= self.bounds[band] {
            band += 1;
        }
        self.gain[band] + ((self.shift[band] * y) >> 8)
    }
}

/// How the group 13 law treats a packed 4:2:2 pixel pair (the pair shares one Cb/Cr).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairLaw {
    /// Each pixel enters the law with its own chroma (the full-resolution chroma the colour
    /// path produces); the packed pair keeps the average of the two outputs' chroma. The
    /// variant the decoded law was fitted with offline; on the emulator planes it is a hair
    /// behind [`PairLaw::SharedAverage`].
    Own,
    /// The pair's averaged chroma is the law's input for both pixels; the packed chroma is
    /// the average of the two outputs. **The default** ([`ColourPath::with_group13`]): the
    /// RIFP output is a packed 4:2:2 stream that carries one chroma a pair, and it measured
    /// best on the five camera planes.
    SharedAverage,
    /// The pair's averaged chroma is the law's input for both pixels; the packed chroma is
    /// the first pixel's output.
    SharedFirst,
}

/// XP5 processing group 13 (`0xffd0b500..0xffd0b5f4`): the YCbCr -> RGB -> curves -> RGB ->
/// YCbCr wrapper stage of the X-T50 1.32 film-1/4 develop pass (see the module notes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group13 {
    /// Enable A (`0xffd0b500` bit 0): the stage runs. Clear leaves the pixel unchanged.
    pub enable_a: bool,
    /// Enable B (`0xffd0b5f4` bit 0): curve B is applied after M3.
    pub enable_b: bool,
    /// M1, Q10 YCbCr -> RGB (full-range Y, centred chroma).
    pub to_rgb: [[i32; 3]; 3],
    /// M2, Q10 RGB -> YCbCr.
    pub to_ycbcr: [[i32; 3]; 3],
    /// M3, Q10 14-bit RGB matrix between the two curves.
    pub matrix: [[i32; 3]; 3],
    /// Curve A (14-bit in, 14-bit out); `None` is the identity (all points zero).
    curve_a: Option<Box<[u16]>>,
    /// Curve B; `None` when enable B is clear or all its points are zero (identity).
    curve_b: Option<Box<[u16]>>,
    /// 4:2:2 pair handling ([`PairLaw`]).
    pub pair: PairLaw,
}

impl Group13 {
    /// Read the 62 words of the group from `word` (offsets from `0xffd02000`). `None` when
    /// enable A is clear: the stage is inert.
    fn from_words(word: impl Fn(u64) -> u32, pair: PairLaw) -> Option<Self> {
        let enable_a = word(GROUP13_ENABLE_A) & 1 != 0;
        if !enable_a {
            return None;
        }
        let enable_b = word(GROUP13_ENABLE_B) & 1 != 0;
        let curve = |steps_at: u64, curve_at: u64| -> Option<Box<[u16]>> {
            let points: [u16; POINTS] = std::array::from_fn(|i| {
                let i = i as u64;
                ((word(curve_at + i / 2 * 4) >> (i % 2 * 16)) & 0x3fff) as u16
            });
            if points.iter().all(|point| *point == 0) {
                return None;
            }
            let steps: [u8; 10] = std::array::from_fn(|i| {
                (word(steps_at + i as u64 / 8 * 4) >> (i % 8 * 4) & 0xf) as u8
            });
            Some(expand_bezier(&points, &inputs(&steps)).into_boxed_slice())
        };
        Some(Self {
            enable_a,
            enable_b,
            to_rgb: matrix(&word, GROUP13_TO_RGB, false),
            to_ycbcr: matrix(&word, GROUP13_TO_YCBCR, false),
            matrix: matrix(&word, GROUP13_MATRIX, false),
            curve_a: curve(GROUP13_STEPS_A, GROUP13_CURVE_A),
            curve_b: if enable_b {
                curve(GROUP13_STEPS_B, GROUP13_CURVE_B)
            } else {
                None
            },
            pair,
        })
    }

    /// Whether the stage changes the pixel (enable A).
    pub fn enabled(&self) -> bool {
        self.enable_a
    }

    /// The wrapper law on one pixel's YCbCr (`Y 0..255`, `Cb`/`Cr` offset by 128, as
    /// [`ColourPath::ycbcr`] returns them): YCbCr -> RGB (M1) -> clamp -> `<< 6` -> curve A ->
    /// M3 -> curve B -> `(+32) >> 6` -> RGB -> YCbCr (M2).
    pub fn apply(&self, ycc: [i32; 3]) -> [i32; 3] {
        let q10 = |row: [i32; 3], v: [i32; 3]| {
            (row[0] * v[0] + row[1] * v[1] + row[2] * v[2] + 512) >> 10
        };
        let (y, cb, cr) = (ycc[0], ycc[1] - 128, ycc[2] - 128);
        let rgb: [i32; 3] = std::array::from_fn(|i| q10(self.to_rgb[i], [y, cb, cr]).clamp(0, 255));
        let mut x: [i32; 3] = rgb.map(|v| v << 6);
        if let Some(curve) = &self.curve_a {
            x = x.map(|v| i32::from(curve[v.clamp(0, FULL) as usize]));
        }
        x = std::array::from_fn(|i| q10(self.matrix[i], x).clamp(0, FULL));
        if let Some(curve) = &self.curve_b {
            x = x.map(|v| i32::from(curve[v.clamp(0, FULL) as usize]));
        }
        let rgb8: [i32; 3] = x.map(|v| ((v + 32) >> 6).clamp(0, 255));
        [
            q10(self.to_ycbcr[0], rgb8).clamp(0, 255),
            q10(self.to_ycbcr[1], rgb8).clamp(-128, 127) + 128,
            q10(self.to_ycbcr[2], rgb8).clamp(-128, 127) + 128,
        ]
    }
}

/// XP5 9 x 9 octant-symmetric luma low-pass (`0xffd07100` bit 8, kernel
/// `0xffd07214..0xffd07232`): the 15-tap Q10 kernel of the film-12 (ACROS) develop pass
/// (X100VI profile 5), applied to the developed 8-bit luma after the colour path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LumaFilter {
    /// The 15 signed 11-bit octant taps, for the offsets `(i, j)` with `i <= j` in the order
    /// `(0,0) (0,1) (1,1) (0,2) (1,2) (2,2) .. (4,4)`.
    pub taps: [i32; 15],
    /// The full 9 x 9 kernel built from `taps`: row `dy + 4`, column `dx + 4`.
    kernel: [i32; 81],
}

impl LumaFilter {
    /// Read the kernel from `word` (offsets from `0xffd02000`). `None` when the enable
    /// (`0xffd07100` bit 8) is clear or the kernel is all zero or the identity
    /// `(0x3ff, 0, ..)`: the stage is inert.
    fn from_words(word: impl Fn(u64) -> u32) -> Option<Self> {
        if word(LUMA_FILTER_ENABLE) & 1 << 8 == 0 {
            return None;
        }
        let taps: [i32; 15] = std::array::from_fn(|i| {
            let i = i as u64;
            let half = word(LUMA_FILTER_KERNEL + i / 2 * 4) >> (i % 2 * 16);
            (((half & 0x7ff) as i32) << 21) >> 21
        });
        let identity = taps[0] == 0x3ff && taps[1..].iter().all(|tap| *tap == 0);
        if identity || taps.iter().all(|tap| *tap == 0) {
            return None;
        }
        let mut kernel = [0i32; 81];
        for dy in -4i32..=4 {
            for dx in -4i32..=4 {
                let key = (dy.abs().min(dx.abs()), dy.abs().max(dx.abs()));
                let index = LUMA_OCTANT
                    .iter()
                    .position(|octant| *octant == key)
                    .expect("every 9 x 9 offset is in the octant");
                kernel[((dy + 4) * 9 + dx + 4) as usize] = taps[index];
            }
        }
        Some(Self { taps, kernel })
    }

    /// The sum of the 9 x 9 kernel (1024 for the ACROS profile 5).
    pub fn sum(&self) -> i32 {
        self.kernel.iter().sum()
    }

    /// The filtered 8-bit luma of pixel `(x, y)` of the 8-bit plane `plane` (`width` pixels by
    /// `height` lines, edges replicated): `(sum k * Y + 420) >> 10`.
    pub fn at(&self, plane: &[u8], width: usize, height: usize, x: usize, y: usize) -> u8 {
        let row = |dy: i64| (y as i64 + dy).clamp(0, height as i64 - 1) as usize * width;
        let mut acc = 0i64;
        for dy in 0..9i64 {
            let at = row(dy - 4);
            for dx in 0..9i64 {
                let k = self.kernel[(dy * 9 + dx) as usize];
                if k == 0 {
                    continue;
                }
                let sx = (x as i64 + dx - 4).clamp(0, width as i64 - 1) as usize;
                acc += i64::from(k) * i64::from(plane[at + sx]);
            }
        }
        ((acc + LUMA_ROUND) >> 10).clamp(0, 255) as u8
    }

    /// The filtered copy of the 8-bit luma plane `plane` (`width` x `height`, edges
    /// replicated).
    pub fn plane(&self, plane: &[u8], width: usize, height: usize) -> Vec<u8> {
        let mut out = vec![0u8; width * height];
        for y in 0..height {
            for x in 0..width {
                out[y * width + x] = self.at(plane, width, height, x, y);
            }
        }
        out
    }
}

/// XP5 extra-colour bank 0 (`0xffd07100` bit 14, `0xffd07300..0xffd07334`): the chroma-only
/// extra colour stage of the X-T50 1.32 film-9 (NOSTALGIC Neg), film-11 (ETERNA BLEACH BYPASS)
/// and film-12 (ACROS) develop passes, read as the measured X100VI bank-0 law (see the module
/// notes).
#[derive(Clone, Debug, PartialEq)]
pub struct ExtraColour {
    /// The group-4 header's mode field (`0xffd07100` bits 24-25): 0 for film-9 / film-12, 2 for
    /// film-11. Not part of the measured law; carried for the log line.
    pub mode: u32,
    /// The 2 x 2 signed 11-bit Q9 rotation matrix `[r0, r1, r2, r3]` acting on `(Cr, Cb)`:
    /// `u = (r0 * Cr + r1 * Cb) / 512`, `v = (r2 * Cr + r3 * Cb) / 512`.
    pub matrix: [i32; 4],
    /// Hue-window tangent widths `[high, low]` = `[v4, v5]` (10-bit unsigned: `v4` for `v < 0`,
    /// `v5` for `v >= 0`).
    pub window: [i32; 2],
    /// Amplitude `v6`, signed 9-bit: the chroma gain at unity bands is `1 + v6 / 256`
    /// (negative desaturates the hue window).
    pub amplitude: i32,
    /// Group A (output luma `Y`): three knot bytes, four slopes and four gains.
    pub knots_a: [i32; 3],
    /// Group A slopes (signed 12-bit).
    pub slope_a: [i32; 4],
    /// Group A gains (signed 12-bit, unity 0x100).
    pub gain_a: [i32; 4],
    /// Group B (rotated-plane tangent `t = width * |v| / u`): two knot bytes, three slopes
    /// and three gains.
    pub knots_b: [i32; 2],
    /// Group B slopes (signed 12-bit).
    pub slope_b: [i32; 3],
    /// Group B gains (signed 12-bit, unity 0x100).
    pub gain_b: [i32; 3],
    /// The hue axis in degrees `0..360`: `degrees(atan2(r0, -r2))` (diagnostic only).
    axis: f64,
}

impl ExtraColour {
    /// Read the group-4 header and bank 0 from `word` (offsets from `0xffd02000`). `None` when
    /// the enable (bit 14) is clear, the amplitude `v6` is zero or the matrix is the
    /// 128-identity (or all zero): the stage is inert.
    fn from_words(word: impl Fn(u64) -> u32) -> Option<Self> {
        let header = word(EXTRA_COLOUR_HEADER);
        if header & EXTRA_COLOUR_ENABLE == 0 {
            return None;
        }
        let bank = |offset: u64| word(EXTRA_COLOUR_BANK + offset);
        // Signed fields: 11 bits (matrix), 12 bits (slopes and gains), 9 bits (amplitude).
        let s11 = |field: u32| ((field & 0x7ff) as i32) << 21 >> 21;
        let s12 = |field: u32| ((field & 0xfff) as i32) << 20 >> 20;
        let s9 = |field: u32| ((field & 0x1ff) as i32) << 23 >> 23;
        let matrix = [
            s11(bank(0x00)),
            s11(bank(0x00) >> 16),
            s11(bank(0x04)),
            s11(bank(0x04) >> 16),
        ];
        let amplitude = s9(bank(0x0c));
        if amplitude == 0 || matrix == EXTRA_COLOUR_IDENTITY || matrix == [0; 4] {
            return None;
        }
        // Four fields over two words (`0x10`/`0x14`, `0x18`/`0x1c`), three over two words
        // (`0x24`/`0x28`, `0x2c`/`0x30`).
        let four = |at: u64| {
            let (lo, hi) = (bank(at), bank(at + 4));
            [s12(lo), s12(lo >> 16), s12(hi), s12(hi >> 16)]
        };
        let three = |at: u64| {
            let (lo, hi) = (bank(at), bank(at + 4));
            [s12(lo), s12(lo >> 16), s12(hi)]
        };
        let knots_a = bank(0x20);
        let knots_b = bank(0x34);
        Some(Self {
            mode: header >> EXTRA_COLOUR_MODE_SHIFT & 3,
            matrix,
            window: [
                (bank(0x08) >> 16 & 0x3ff) as i32,
                (bank(0x08) & 0x3ff) as i32,
            ],
            amplitude,
            knots_a: [
                (knots_a & 0xff) as i32,
                (knots_a >> 8 & 0xff) as i32,
                (knots_a >> 16 & 0xff) as i32,
            ],
            slope_a: four(0x10),
            gain_a: four(0x18),
            knots_b: [(knots_b & 0xff) as i32, (knots_b >> 16 & 0xff) as i32],
            slope_b: three(0x24),
            gain_b: three(0x2c),
            axis: extra_colour_axis(&matrix),
        })
    }

    /// One band of the law: `(gain_i + slope_i * key / 256) / 256` where the band `i` is the
    /// number of knots `<= key` (`numpy.searchsorted(..., side = "right")`), capped at the last
    /// band.
    fn band(knots: &[i32], slopes: &[i32], gains: &[i32], key: f64) -> f64 {
        let count = knots.iter().filter(|knot| f64::from(**knot) <= key).count();
        let band = count.min(gains.len() - 1);
        (f64::from(gains[band]) + f64::from(slopes[band]) * key / 256.0) / 256.0
    }

    /// The chroma gain of the law at output luma `y` and centred chroma `(cb, cr)` (matching
    /// `emulator-xpp`'s `HueWindow`): rotate `(Cr, Cb)` by the Q9 matrix into `(u, v)`, return
    /// unity when `u <= 0`, else `1 + v6 / 256 * A(y) * clamp(B(width * |v| / u), 0, 1)`.
    pub fn gain(&self, y: i32, cb: i32, cr: i32) -> f64 {
        let (cb, cr) = (f64::from(cb), f64::from(cr));
        let [r0, r1, r2, r3] = self.matrix;
        let u = (f64::from(r0) * cr + f64::from(r1) * cb) / 512.0;
        if u <= 0.0 {
            return 1.0;
        }
        let v = (f64::from(r2) * cr + f64::from(r3) * cb) / 512.0;
        // Word 2 holds low half (`window[1]`, v5) for v >= 0 and high half (`window[0]`, v4) for v < 0.
        let width = f64::from(self.window[usize::from(v >= 0.0)]);
        let t = width * v.abs() / u;
        let a = Self::band(&self.knots_a, &self.slope_a, &self.gain_a, f64::from(y));
        let b = Self::band(&self.knots_b, &self.slope_b, &self.gain_b, t).clamp(0.0, 1.0);
        1.0 + f64::from(self.amplitude) / 256.0 * a * b
    }

    /// The extra-colour law on one pixel's 8-bit YCbCr (`Y 0..255`, `Cb` / `Cr` offset by 128, as
    /// [`ColourPath::ycbcr`] returns them): the chroma is scaled by [`ExtraColour::gain`] about
    /// neutral with its direction kept, rounded half away from zero and clamped to -128..127;
    /// the luma is returned unchanged (the law has no luma term, `dY = 0`).
    pub fn apply(&self, ycc: [i32; 3]) -> [i32; 3] {
        let (y, cb, cr) = (ycc[0], ycc[1] - 128, ycc[2] - 128);
        let gain = self.gain(y, cb, cr);
        if gain == 1.0 {
            return ycc;
        }
        let scale = |c: i32| (f64::from(c) * gain).round().clamp(-128.0, 127.0) as i32 + 128;
        [y, scale(cb), scale(cr)]
    }
}

/// The hue axis of an extra-colour 2 x 2 matrix `[m00, m01, m10, m11]` in degrees `0..360`:
/// `degrees(atan2(m00, -m10))` (101.38 for the film-9 preset 502, -101, 101, 502).
fn extra_colour_axis(matrix: &[i32; 4]) -> f64 {
    f64::from(matrix[0])
        .atan2(-f64::from(matrix[2]))
        .to_degrees()
        .rem_euclid(360.0)
}

/// One row shape of the X100VI selective-colour law: three codes and four `(primary,
/// secondary)` segments. `gate(x) = clamp(secondary[i] + (primary[i] * x >> 8), 0, 255)` for
/// `i` the number of codes `<= x` (law.py `gate`, `struct x70_chrome_shape`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectiveShape {
    /// The three codes (`x` at which the segment number rises).
    pub codes: [i32; 3],
    /// The four segment slopes, Q8.
    pub primary: [i32; 4],
    /// The four segment offsets, Q8.
    pub secondary: [i32; 4],
}

/// X-T50 1.32 selective colour (`0xffd08100..0xffd081a4`): the Color Chrome weak + FX Blue
/// strong node law of the film-1/4 develop pass, the X100VI ordinary combined profile 12 (see
/// the module notes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectiveColour {
    /// `0xffd08100` bit 0: the stage runs.
    pub enable: bool,
    /// `0xffd08104`: 1 is the node law ([`SELECTIVE_NODE_LAW`]).
    pub mode: u32,
    /// The six `(Cb, Cr)` header-plane normals, luma codes per 1024: `(-b, -a)` of the header's
    /// six `(a, b)` pairs (law.py `node_planes`).
    pub planes: [[i32; 2]; 6],
    /// The six hue nodes, 1/64 degree, ascending.
    pub bounds: [u32; 6],
    /// The family of each node's row: 0 Color Chrome, 1 FX Blue.
    pub family: [usize; 6],
    /// The scale of each node's row, Q8 of the family's Weak shape.
    pub scale: [u32; 6],
    /// The six node rows as decoded (`codes[3]`, `primary[4]`, `secondary[4]`), in the sorted
    /// node order (each row with its own boundary).
    pub rows: [[i32; 11]; 6],
    /// The two tint halfwords (`0xffd081a4`): carried for the log, not part of the law.
    pub tint: [u32; 2],
    /// The row function of each family at `x = 0..255`.
    gate: Box<[[u8; 256]; 2]>,
    /// `1` where a family's row function is flat at 128 over at least half its input: the drop
    /// is then rounded to an even value (law.py `halved`, `color_chrome.c` `halves`).
    even: [u32; 2],
}

impl SelectiveColour {
    /// Read the 42 words of the block from `word` (offsets from `0xffd02000`). `None` when the
    /// enable (`0xffd08100` bit 0) is clear, the mode is not 1 (the node law), a node row is not
    /// a scaled copy of one of the two X100VI Weak shapes, or the block is not a valid node-law
    /// configuration (strictly ascending boundaries below a full turn, planes below 2048 in
    /// magnitude, scales at most 1024: `color_chrome.c` `valid`).
    fn from_words(word: impl Fn(u64) -> u32) -> Option<Self> {
        if word(SELECTIVE_ENABLE) & 1 == 0 {
            return None;
        }
        let mode = word(SELECTIVE_MODE);
        if mode != SELECTIVE_NODE_LAW {
            return None;
        }
        let header: [i32; 12] = std::array::from_fn(|i| {
            let i = i as u64;
            signed13(word(SELECTIVE_HEADER + i / 2 * 4) >> (i % 2 * 16))
        });
        let planes: [[i32; 2]; 6] = std::array::from_fn(|i| [-header[2 * i + 1], -header[2 * i]]);
        if planes
            .iter()
            .flatten()
            .any(|normal| *normal <= -2048 || *normal >= 2048)
        {
            return None;
        }
        let mut rows = [[0i32; 11]; 6];
        for (node, row) in rows.iter_mut().enumerate() {
            let codes = word(SELECTIVE_CODES + 4 * node as u64);
            row[..3].copy_from_slice(&[
                (codes & 0xff) as i32,
                (codes >> 8 & 0xff) as i32,
                (codes >> 16 & 0xff) as i32,
            ]);
            for field in 0..4 {
                let index = 4 * node + field;
                let at =
                    |base: u64| (word(base + (index as u64 / 2) * 4) >> (index % 2 * 16)) as i32;
                row[3 + field] = ((at(SELECTIVE_PRIMARY) & 0x7ff) << 21) >> 21;
                row[7 + field] = at(SELECTIVE_SECONDARY) & 0xfff;
            }
        }
        // The boundary words are in degrees (47, 83, 156, 194, 347, 286); the law's hue unit is
        // 1/64 degree (law.py `bounds`, `X70_CHROME_BOUNDS` = 3008, 5312, ..).
        let bounds: [u32; 6] = std::array::from_fn(|i| {
            let i = i as u64;
            ((word(SELECTIVE_BOUNDS + i / 2 * 4) >> (i % 2 * 16)) & 0xffff) * 64
        });
        // The traced film-1/4 block lists its boundaries 47, 83, 156, 194, 347, 286: the last
        // two words are swapped against the X100VI DAT's ascending 286, 347. The node law needs
        // ascending boundaries (color_chrome.c `valid`), so the six boundaries are sorted and
        // each node's row travels with its own boundary: for the traced profile 12 the two rows
        // involved (4 and 5) are the same Color Chrome row, so the layout is the X100VI decode's
        // ascending one (47, 83, 156, 194, 286, 347) with the same six rows.
        let mut nodes: Vec<(u32, [i32; 11])> = bounds.into_iter().zip(rows).collect();
        nodes.sort_by_key(|(bound, _)| *bound);
        let mut bounds = [0u32; 6];
        let mut rows = [[0i32; 11]; 6];
        let mut family = [0usize; 6];
        let mut scale = [0u32; 6];
        for (node, (bound, row)) in nodes.into_iter().enumerate() {
            if bound >= SELECTIVE_TURN || (node > 0 && bound <= bounds[node - 1]) {
                return None;
            }
            bounds[node] = bound;
            let (node_family, node_scale) = selective_family_scale(&row)?;
            if node_scale > 1024 {
                return None;
            }
            rows[node] = row;
            family[node] = node_family;
            scale[node] = node_scale;
        }
        let gate: [[u8; 256]; 2] = std::array::from_fn(|f| {
            let shape = &SELECTIVE_SHAPES[f];
            std::array::from_fn(|x| {
                let x = x as i32;
                let segment = shape.codes.iter().filter(|code| x >= **code).count();
                let value = shape.secondary[segment] + ((shape.primary[segment] * x) >> 8);
                value.clamp(0, 255) as u8
            })
        });
        let even = SELECTIVE_SHAPES.map(|shape| {
            u32::from(shape.primary[0] == 0 && shape.secondary[0] == 128 && shape.codes[0] >= 128)
        });
        Some(Self {
            enable: true,
            mode,
            planes,
            bounds,
            family,
            scale,
            rows,
            tint: [
                word(SELECTIVE_TINT) & 0xffff,
                word(SELECTIVE_TINT) >> 16 & 0xffff,
            ],
            gate: Box::new(gate),
            even,
        })
    }

    /// Whether the stage changes the pixel (enable and the node law).
    pub fn enabled(&self) -> bool {
        self.enable && self.mode == SELECTIVE_NODE_LAW
    }

    /// The library's map entry at chroma `(cb, cr)` (both `0..255`, offset by 128) — the 128 x
    /// 128 table of `x70_chrome_prepare`, evaluated at the 2 x 2 bin's centre in half units
    /// `u = 2 (Cb + 0.5 - 128)`: the share `A` the row function reads as `Y - A` and the two
    /// families' drops (`Dc`, `Db`). `None` when the pair drops nothing (the gray bin
    /// `(128, 128)` is 0, not its bin centre).
    fn entry(&self, cb: i32, cr: i32) -> Option<(u32, [u32; 2])> {
        let (u, v) = (2 * (cb & !1) + 1 - 256, 2 * (cr & !1) + 1 - 256);
        if u == 1 && v == 1 {
            return None;
        }
        let a = self
            .planes
            .iter()
            .map(|plane| i64::from(plane[0]) * i64::from(u) + i64::from(plane[1]) * i64::from(v))
            .max()
            .unwrap_or(0)
            .max(0);
        if a == 0 {
            return None;
        }
        // The hue angle runs from +Cr towards +Cb: `atan2(u, v)`, which is `node_hue(v, u)` in
        // `node_hue`'s argument order (law.py `hue(v2, u2)`, `color_chrome.c` `hue(v, u)`).
        let h = node_hue(i64::from(v), i64::from(u));
        let node = selective_node(&self.bounds, h);
        let next = (node + 1) % 6;
        let w = (selective_span(self.bounds[node], h) << 12)
            / selective_span(self.bounds[node], self.bounds[next]);
        let mut mixed = [0u64; 2];
        mixed[self.family[node]] += u64::from(self.scale[node]) * u64::from(4096 - w);
        mixed[self.family[next]] += u64::from(self.scale[next]) * u64::from(w);
        let drops = [0, 1].map(|f| selective_drop(a as u64 * mixed[f], 31, self.even[f]));
        if drops == [0, 0] {
            return None;
        }
        let share = ((a + 1024) >> 11).min(255) as u32;
        Some((share, drops))
    }

    /// The node law on one pixel's 8-bit YCbCr (`Y 0..255`, `Cb` / `Cr` offset by 128, as
    /// [`ColourPath::ycbcr`] returns them) with its own chroma; chroma is returned unchanged.
    pub fn apply(&self, ycc: [i32; 3]) -> [i32; 3] {
        let (y, cb, cr) = (ycc[0], ycc[1], ycc[2]);
        [self.pair(y, y, cb, cr).0, cb, cr]
    }

    /// The node law on one packed 4:2:2 pair: `y0`, `y1` the two pixels' luma, `cb` / `cr` the
    /// pair's shared chroma (`0..255`, offset by 128): `x = max(0, Y - A)`, the drop
    /// `(Dc * Gc(x) + Db * Gb(x) + 128) >> 8`, `Y' = max(0, Y - drop)`. Chroma is unchanged, so
    /// the pair keeps its shared Cb/Cr.
    pub fn pair(&self, y0: i32, y1: i32, cb: i32, cr: i32) -> (i32, i32) {
        if !self.enabled() {
            return (y0, y1);
        }
        let Some((share, d)) = self.entry(cb, cr) else {
            return (y0, y1);
        };
        let law = |y: i32| {
            let x = (y - share as i32).max(0) as usize;
            let drop =
                (d[0] * u32::from(self.gate[0][x]) + d[1] * u32::from(self.gate[1][x]) + 128) >> 8;
            (y - drop as i32).max(0)
        };
        (law(y0), law(y1))
    }
}

/// The (family, Q8 scale) of a decoded node row: the family whose Weak shape the row is a
/// scaled copy of, and the scale (law.py `derive`), or `None` when the row is neither shape
/// (or both). An all-zero row is Color Chrome at scale 0.
fn selective_family_scale(row: &[i32; 11]) -> Option<(usize, u32)> {
    if row[3..].iter().all(|value| *value == 0) {
        return Some((0, 0));
    }
    let mut found = None;
    for (family, shape) in SELECTIVE_SHAPES.iter().enumerate() {
        if row[..3] != shape.codes[..] || shape.secondary[0] == 0 {
            continue;
        }
        let scale = row[7] * 256 / shape.secondary[0];
        if scale * shape.secondary[0] != row[7] * 256 {
            continue;
        }
        let matches = shape
            .primary
            .iter()
            .chain(shape.secondary.iter())
            .zip(row[3..].iter())
            .all(|(weak, value)| selective_round(scale, *weak) == *value);
        if matches {
            if found.is_some() {
                return None;
            }
            found = Some((family, scale as u32));
        }
    }
    found
}

/// `round_away(scale / 256 * value)` in integers (law.py `_round_away`): ties away from zero.
fn selective_round(scale: i32, value: i32) -> i32 {
    let product = scale * value;
    if product >= 0 {
        (product + 128) / 256
    } else {
        -((-product + 128) / 256)
    }
}

/// The node law's hue: `atan2(v, u)` in 1/64 degree, `[0, SELECTIVE_TURN)`, where the first
/// argument `u` is the `Cr` offset and the second `v` the `Cb` offset — the angle from `+Cr`
/// towards `+Cb` (law.py `hue(v, u)`, `color_chrome.c` `hue(v, u)`). Octant reduction, then the
/// 65-entry table of `atan(i / 64)` with linear interpolation in Q12.
fn node_hue(u: i64, v: i64) -> u32 {
    let (ax, ay) = (u.abs(), v.abs());
    let (lo, hi) = (ax.min(ay), ax.max(ay));
    if hi == 0 {
        return 0;
    }
    let t = (lo << 12) / hi;
    let (index, fraction) = ((t >> 6) as usize, t & 63);
    let mut a = SELECTIVE_ATAN[index];
    if index < 64 {
        a += (((i64::from(SELECTIVE_ATAN[index + 1]) - i64::from(a)) * fraction) >> 6) as u32;
    }
    if ax < ay {
        a = 90 * 64 - a;
    }
    let a = match (u >= 0, v >= 0) {
        (true, true) => a,
        (true, false) => SELECTIVE_TURN - a,
        (false, true) => 180 * 64 - a,
        (false, false) => 180 * 64 + a,
    };
    if a >= SELECTIVE_TURN {
        a - SELECTIVE_TURN
    } else {
        a
    }
}

/// The hue span from `from` to `to`, modulo a turn.
fn selective_span(from: u32, to: u32) -> u32 {
    (to + SELECTIVE_TURN - from) % SELECTIVE_TURN
}

/// The node of hue `h`: the `s` with `h` in `[bounds[s], bounds[s + 1])` (cyclic).
fn selective_node(bounds: &[u32; 6], h: u32) -> usize {
    let mut found = 0;
    for s in 0..6 {
        if selective_span(bounds[s], h) < selective_span(bounds[s], bounds[(s + 1) % 6]) {
            found = s;
        }
    }
    found
}

/// `(product >> shift)` rounded, to an even value when `even`; saturating at 8 bits
/// (law.py `node_tables`, `color_chrome.c` `drop`).
fn selective_drop(product: u64, shift: u32, even: u32) -> u32 {
    let d = ((product + (1u64 << (shift + even - 1))) >> (shift + even)) << even;
    if d > 255 {
        255 >> even << even
    } else {
        d as u32
    }
}

/// Radius of the uniform same-colour window of the colour-ratio chroma refinement: the X70
/// law's 9 x 9 window (`demosaic_clean(radius=4)` in `emulator/film_demosaic.py`).
const CHROMA_RATIO_RADIUS: i64 = 4;

/// The colour-ratio chroma refinement of the X70-law demosaic on the bilinear channels: each
/// channel becomes `Y * Cbar[c] / Ybar` with `Cbar` the uniform same-colour window mean and
/// `Ybar = (Cbar[0] + 2 Cbar[1] + Cbar[2]) / 4`, so the pixel keeps the bilinear luma
/// `Y = (Rbar + 2 Gbar + Bbar) / 4` while its colour ratio is the smoothed one. Clamped below
/// at 0 only: the upper [`FULL`] clip is the caller's **post-gain** clip ([`develop_line`]),
/// since the shading field and the exposure scale this level before the gain row; a pre-gain
/// `FULL` clamp would cap the highlights below the top curve. A black window (`Ybar` 0) keeps
/// the bilinear channels.
fn chroma_ratio(bilinear: [f64; 3], window: [f64; 3]) -> [f64; 3] {
    let luma = |rgb: [f64; 3]| (rgb[0] + 2.0 * rgb[1] + rgb[2]) / 4.0;
    let (y, ybar) = (luma(bilinear), luma(window));
    if ybar <= 0.0 {
        return bilinear;
    }
    std::array::from_fn(|c| (y * window[c] / ybar).max(0.0))
}

/// The colour path words of one RIFP run (see the module notes).
#[derive(Clone, Debug, PartialEq)]
pub struct ColourPath {
    /// Colour gains (red, green, blue), unity 0x100.
    pub gains: [i32; 3],
    /// The colour matrix when its switch is set, unity 0x400.
    pub matrix: Option<[[i32; 3]; 3]>,
    /// The tone curves (red, green, blue) when their switch is set: the output of each 14-bit
    /// input level.
    curves: Option<Box<[Vec<u16>; 3]>>,
    /// The programmed curve points and steps, for the run's log line.
    points: Option<([[u16; POINTS]; 3], [u8; 10])>,
    /// The YCbCr matrix when it is programmed, unity 0x400.
    pub ycbcr: Option<[[i32; 3]; 3]>,
    /// The chroma matrix (rows Cb, Cr) when its switch is set, unity 0x400.
    pub chroma: Option<[[i32; 2]; 2]>,
    /// The luma-band chroma stage when the firmware programs one.
    pub luma_bands: Option<LumaBands>,
    /// Optional 17 x 17 x 17 film 3D LUT stage (`0xff960000..0xff96cb34`).
    pub lut: Option<Box<FilmLut>>,
    /// Opt-in XP5 processing group 13 wrapper (`0xffd0b500..0xffd0b5f4`); `None` when the
    /// stage was not requested or enable A is clear.
    pub group13: Option<Group13>,
    /// Opt-in XP5 40-u16 gain row (`0xffd06004..0xffd06054`).
    gain_row: Option<GainRow>,
    /// Opt-in radius-2 bilinear same-colour demosaic of the RAW samples (X-T50 card-RAW
    /// profile); `false` keeps the shared nearest-site law.
    pub bilinear: bool,
    /// Opt-in XP5 9 x 9 luma low-pass (`0xffd07100` bit 8); `None` when the stage was not
    /// requested, its enable is clear or the kernel is the identity. Applied by the caller to
    /// the developed luma plane ([`LumaFilter::plane`]).
    pub luma_filter: Option<LumaFilter>,
    /// Opt-in XP5 extra-colour bank 0 (`0xffd07100` bit 14, `0xffd07300..0xffd07334`); `None`
    /// when the stage was not requested or is inert ([`ExtraColour`]).
    pub extra_colour: Option<ExtraColour>,
    /// Opt-in X-T50 selective colour (`0xffd08100..0xffd081a4`); `None` when the stage was not
    /// requested or is inert ([`SelectiveColour`]).
    pub selective_colour: Option<SelectiveColour>,
    /// Opt-in colour-ratio chroma refinement of the bilinear channels ([`chroma_ratio`]); only
    /// meaningful with [`ColourPath::bilinear`].
    pub chroma_ratio: bool,
    /// Opt-in lens-shading (peripheral-illumination) field ([`Shading`]): the radial table the
    /// run programs, or a catalog calibration's quadratic field; `None` keeps the plain path.
    pub shading: Option<Shading>,
}

/// A 13-bit signed field.
fn signed13(field: u32) -> i32 {
    ((field & 0x1fff) as i32) << 19 >> 19
}

/// Nine 13-bit signed fields from `at`, two a word, read as three rows whose third field has
/// a word alone (`packed` false: the colour matrix) or as nine consecutive halves (`packed`
/// true: the YCbCr matrix).
fn matrix(word: &impl Fn(u64) -> u32, at: u64, packed: bool) -> [[i32; 3]; 3] {
    let half = |index: u64| signed13(word(at + index / 2 * 4) >> (index % 2 * 16));
    std::array::from_fn(|row| {
        std::array::from_fn(|column| {
            let (row, column) = (row as u64, column as u64);
            half(if packed {
                3 * row + column
            } else {
                4 * row + column
            })
        })
    })
}

/// The input level of each curve point: three segments a step field, each `1 << field` units
/// wide, the units scaled so that the last point is at the end of the 14-bit range (see the
/// module notes). Step fields of zero give evenly spaced points.
fn inputs(steps: &[u8; 10]) -> [i32; POINTS] {
    let mut units = [0i64; POINTS];
    for segment in 0..POINTS - 1 {
        units[segment + 1] = units[segment] + (1 << steps[segment / 3]);
    }
    let total = units[POINTS - 1];
    units.map(|unit| (unit * i64::from(FULL + 1) / total) as i32)
}

/// The output of every 14-bit input level of a curve of `points` at `inputs`, linear between
/// points.
fn expand(points: &[u16; POINTS], inputs: &[i32; POINTS]) -> Vec<u16> {
    let mut segment = 0;
    (0..=FULL)
        .map(|level| {
            while segment + 2 < POINTS && level >= inputs[segment + 1] {
                segment += 1;
            }
            let (x0, x1) = (inputs[segment], inputs[segment + 1]);
            let (y0, y1) = (i32::from(points[segment]), i32::from(points[segment + 1]));
            let y = y0 + (y1 - y0) * (level - x0).clamp(0, x1 - x0) / (x1 - x0).max(1);
            y.clamp(0, FULL) as u16
        })
        .collect()
}

/// The output of every 14-bit input level of a 31-point cubic Bezier curve: ten pieces,
/// each through `points[3 * piece .. 3 * piece + 4]` over the input knots
/// `inputs[3 * piece] .. inputs[3 * piece + 3]` (the X100VI color-space block 34 stored
/// curves 12/13, the same ten-piece three-control-point layout as the XP5 curve list). The
/// piece parameter is Q9 (`t = 512` at its end) and the Q14 output is rounded to nearest.
fn expand_bezier(points: &[u16; POINTS], inputs: &[i32; POINTS]) -> Vec<u16> {
    const T_BITS: i64 = 9;
    const S: i64 = 1 << T_BITS;
    let mut table = vec![0u16; 0x4000];
    for piece in 0..10 {
        let i = 3 * piece;
        let (x0, x1) = (inputs[i], inputs[i + 3]);
        let n = i64::from(x1 - x0).max(1);
        let p = |k: usize| i64::from(points[i + k]);
        let (p0, p1, p2, p3) = (p(0), p(1), p(2), p(3));
        let from = x0.max(0) as usize;
        let to = if piece == 9 {
            0x4000
        } else {
            x1.max(0) as usize
        };
        for (level, slot) in table.iter_mut().enumerate().take(to.min(0x4000)).skip(from) {
            let t = ((level as i64 - i64::from(x0)) * S / n).clamp(0, S);
            let u = S - t;
            let out = (u * u * u * p0
                + 3 * u * u * t * p1
                + 3 * u * t * t * p2
                + t * t * t * p3
                + (1 << 26))
                >> 27;
            *slot = out.clamp(0, i64::from(FULL)) as u16;
        }
    }
    table
}

impl ColourPath {
    /// The colour path of the RIFP words `word` gives (offsets from 0xffd02000).
    pub fn from_words(word: impl Fn(u64) -> u32) -> Self {
        let gains = [
            word(GAINS) & 0x3ff,
            word(GAINS) >> 16 & 0x3ff,
            word(GAINS + 4) & 0x3ff,
        ]
        .map(|gain| if gain == 0 { 0x100 } else { gain as i32 });
        let switches = word(SWITCHES);
        let steps: [u8; 10] =
            std::array::from_fn(|i| (word(STEPS + i as u64 / 8 * 4) >> (i % 8 * 4) & 0xf) as u8);
        let points: [[u16; POINTS]; 3] = std::array::from_fn(|curve| {
            std::array::from_fn(|point| {
                let point = point as u64;
                (word(CURVES[curve] + point / 2 * 4) >> (point % 2 * 16) & 0x3fff) as u16
            })
        });
        // A curve switch without points (all zero) would develop black: not a programmed curve.
        let curved = switches & 1 << 16 != 0 && points.iter().flatten().any(|point| *point != 0);
        let at = inputs(&steps);
        let ycbcr = matrix(&word, YCBCR, true);
        let colour = matrix(&word, MATRIX, false);
        let half = |at: u64, high: bool| signed13(word(at) >> if high { 16 } else { 0 });
        let chroma = [
            [half(CHROMA, false), half(CHROMA, true)],
            [half(CHROMA + 4, true), half(CHROMA + 4, false)],
        ];
        let packed = word(LUMA_BANDS);
        let bounds: [i32; 4] = std::array::from_fn(|i| (packed >> (8 * i) & 0xff) as i32);
        let shift: [i32; 5] = std::array::from_fn(|i| {
            (((word(LUMA_BANDS + 4 + 4 * i as u64) & 0x7ff) as i32) << 21) >> 21
        });
        let gain: [i32; 5] =
            std::array::from_fn(|i| (word(LUMA_BANDS + 4 + 4 * i as u64) >> 16 & 0x3ff) as i32);
        let bands = LumaBands {
            bounds,
            shift,
            gain,
        };
        let bands = (bounds != [0; 4]
            && (0..5).any(|i| bands.gain[i] != 0x100 || bands.shift[i] != 0))
        .then_some(bands);
        Self {
            gains,
            matrix: (switches & 1 << 8 != 0 && colour != [[0; 3]; 3]).then_some(colour),
            curves: curved.then(|| Box::new(points.each_ref().map(|curve| expand(curve, &at)))),
            points: curved.then_some((points, steps)),
            ycbcr: (ycbcr != [[0; 3]; 3]).then_some(ycbcr),
            // A zero matrix with the switch set is a programmed stage: the monochrome film
            // simulations.
            chroma: (word(YC_SWITCHES) & 1 << 4 != 0 && chroma != IDENTITY).then_some(chroma),
            luma_bands: bands,
            lut: None,
            group13: None,
            gain_row: None,
            bilinear: false,
            luma_filter: None,
            extra_colour: None,
            selective_colour: None,
            chroma_ratio: false,
            shading: None,
        }
    }
    /// Enable the XP5 processing group 13 wrapper from `word` offsets (from `0xffd02000`); a
    /// block whose enable A (`0xffd0b500` bit 0) is clear leaves the stage off.
    pub fn with_group13(mut self, word: impl Fn(u64) -> u32) -> Self {
        self.group13 = Group13::from_words(word, PairLaw::SharedAverage);
        self
    }
    /// Demosaic the RAW samples with the radius-2 bilinear same-colour average
    /// ([`xtrans::Raw::sites_bilinear`]) instead of the shared nearest-site law.
    pub fn with_bilinear(mut self) -> Self {
        self.bilinear = true;
        self
    }
    /// Refine the bilinear channels with the X70-law colour ratio ([`chroma_ratio`]): the
    /// pixel keeps its bilinear luma and takes the smoothed radius-4 colour ratio.
    pub fn with_chroma_ratio(mut self) -> Self {
        self.chroma_ratio = true;
        self
    }
    /// Apply the lens-shading field `shading` to the unclamped linear level of every RAW sample,
    /// with the exposure, before the clip ([`Shading`]): the run's develop must then use
    /// [`develop_422_line_unclipped`] with [`linear_levels_unclipped`] at exposure 1.0.
    pub fn with_shading(mut self, shading: Shading) -> Self {
        self.shading = Some(shading);
        self
    }
    /// Enable the XP5 9 x 9 luma low-pass from `word` offsets (from `0xffd02000`); a block
    /// whose enable (`0xffd07100` bit 8) is clear or whose kernel is the identity leaves the
    /// stage off.
    pub fn with_luma_filter(mut self, word: impl Fn(u64) -> u32) -> Self {
        self.luma_filter = LumaFilter::from_words(word);
        self
    }
    /// Enable the XP5 extra-colour bank 0 from `word` offsets (from `0xffd02000`); a header
    /// whose enable (`0xffd07100` bit 14) is clear, a zero amplitude (`0xffd0730c` low half) or
    /// the 128-identity matrix leaves the stage off.
    pub fn with_extra_colour(mut self, word: impl Fn(u64) -> u32) -> Self {
        self.extra_colour = ExtraColour::from_words(word);
        self
    }
    /// Enable the X-T50 selective-colour node law from `word` offsets (from `0xffd02000`); a
    /// block whose enable (`0xffd08100` bit 0) is clear, whose mode (`0xffd08104`) is not 1, or
    /// whose node rows are not scaled copies of the X100VI Weak shapes leaves the stage off.
    pub fn with_selective_colour(mut self, word: impl Fn(u64) -> u32) -> Self {
        self.selective_colour = SelectiveColour::from_words(word);
        self
    }
    /// Enable the XP5 40-u16 gain row from `word` offsets (from `0xffd02000`); an absent or
    /// unity (`0x0200`) row leaves the stage off.
    pub fn with_gain_row(mut self, word: impl Fn(u64) -> u32) -> Self {
        self.gain_row = GainRow::from_words(word);
        self
    }
    /// Attach a decoded film 3D LUT stage.
    pub fn with_lut(mut self, lut: Option<FilmLut>) -> Self {
        self.lut = lut.map(Box::new);
        self
    }
    /// No stage of the firmware changes the declared development: unity gains, no matrix, no
    /// curve, and a YCbCr matrix that is absent or BT.601 full range.
    pub fn is_declared(&self) -> bool {
        self.gains == [0x100; 3]
            && self.matrix.is_none()
            && self.curves.is_none()
            && self.ycbcr.is_none_or(|ycbcr| ycbcr == BT601)
            && self.chroma.is_none()
            && self.luma_bands.is_none()
            && self.lut.is_none()
            && self.gain_row.is_none()
            && self.group13.is_none()
            && !self.bilinear
            && self.luma_filter.is_none()
            && self.extra_colour.is_none()
            && self.selective_colour.is_none()
            && !self.chroma_ratio
            && self.shading.is_none()
    }
    /// Y, Cb and Cr (not clamped) of linear 14-bit red, green and blue (see the module notes).
    pub fn ycbcr(&self, linear: [u16; 3]) -> [i32; 3] {
        let mut rgb: [i32; 3] =
            std::array::from_fn(|c| ((i32::from(linear[c]) * self.gains[c]) >> 8).min(FULL));
        if let Some(gain_row) = &self.gain_row {
            rgb = gain_row.apply(rgb);
        }
        if let Some(matrix) = &self.matrix {
            rgb = matrix.map(|row| {
                ((row[0] * rgb[0] + row[1] * rgb[1] + row[2] * rgb[2] + 512) >> 10).clamp(0, FULL)
            });
        }
        let bytes: [i32; 3] = match &self.curves {
            Some(curves) => {
                std::array::from_fn(|c| i32::from((curves[c][rgb[c] as usize] + 32) >> 6).min(255))
            }
            None => rgb.map(|level| i32::from(srgb()[level as usize])),
        };
        let ycbcr = self.ycbcr.unwrap_or(BT601);
        let row =
            |row: [i32; 3]| (row[0] * bytes[0] + row[1] * bytes[1] + row[2] * bytes[2] + 512) >> 10;
        let (y, mut cb, mut cr) = (row(ycbcr[0]), row(ycbcr[1]), row(ycbcr[2]));
        if let Some(m) = &self.chroma {
            (cr, cb) = (
                (m[0][0] * cr + m[0][1] * cb + 512) >> 10,
                (m[1][0] * cr + m[1][1] * cb + 512) >> 10,
            );
        }
        if let Some(bands) = &self.luma_bands {
            let f = bands.at(y);
            cb = (cb * f + 128) >> 8;
            cr = (cr * f + 128) >> 8;
        }
        if let Some(lut) = &self.lut {
            let ycc = lut.apply([f64::from(y), f64::from(cb), f64::from(cr)]);
            return [
                ycc[0].round() as i32,
                (ycc[1] + 128.0).round() as i32,
                (ycc[2] + 128.0).round() as i32,
            ];
        }
        [y, cb + 128, cr + 128]
    }
    /// One line for the run's log: which stages are programmed.
    pub fn describe(&self) -> String {
        let mut parts = vec![format!("gains {:#x?}", self.gains)];
        if let Some(matrix) = &self.matrix {
            parts.push(format!("matrix {matrix:?}"));
        }
        if let Some((points, steps)) = &self.points {
            parts.push(format!(
                "tone curves (steps {steps:?}) red {:?} green {:?} blue {:?}",
                points[0], points[1], points[2]
            ));
        }
        if let Some(chroma) = &self.chroma {
            parts.push(format!("chroma matrix {chroma:?}"));
        }
        if let Some(bands) = &self.luma_bands {
            parts.push(format!("luma bands {bands:?}"));
        }
        if self.gain_row.is_some() {
            parts.push("gain row".into());
        }
        if self.lut.is_some() {
            parts.push("film 3D LUT".into());
        }
        if self.bilinear {
            parts.push("bilinear demosaic".into());
        }
        if self.chroma_ratio {
            parts.push("colour-ratio chroma (radius 4)".into());
        }
        if let Some(group) = &self.group13 {
            parts.push(format!(
                "group 13 wrapper (enable A {}, enable B {}, pair {:?})",
                group.enable_a, group.enable_b, group.pair
            ));
        }
        if let Some(filter) = &self.luma_filter {
            parts.push(format!("9x9 luma filter (kernel sum {})", filter.sum()));
        }
        if let Some(extra) = &self.extra_colour {
            parts.push(format!(
                "extra colour bank 0 (mode {}, axis {:.1} deg, widths {}/{}, amplitude {:+}/256, knots A {:?} B {:?}, shared pair chroma)",
                extra.mode,
                extra.axis,
                extra.window[0],
                extra.window[1],
                extra.amplitude,
                extra.knots_a,
                extra.knots_b,
            ));
        }
        if let Some(selective) = &self.selective_colour {
            parts.push(format!(
                "selective colour (mode {}, nodes {:?} deg, family {:?}, scale {:?}, tint {:?}, shared pair chroma)",
                selective.mode,
                selective.bounds.map(|bound| bound / 64),
                selective.family,
                selective.scale,
                selective.tint,
            ));
        }
        if let Some(shading) = &self.shading {
            let law = if shading.table.is_some() {
                ", 13-node radial table"
            } else {
                ", quadratic field"
            };
            parts.push(format!(
                "lens shading field (E {:.2}, centre {:.3}, corner {:.3}{law})",
                shading.exposure.recip(),
                shading.at(shading.half[0] as usize, shading.half[1] as usize),
                shading.at(0, 0),
            ));
        }
        match &self.ycbcr {
            Some(ycbcr) if *ycbcr != BT601 => parts.push(format!("YCbCr matrix {ycbcr:?}")),
            Some(_) => parts.push("YCbCr matrix BT.601 full range".into()),
            None => parts.push("no YCbCr matrix".into()),
        }
        parts.join(", ")
    }
}

/// The YCbCr matrix the stock firmware programs: BT.601 full range, unity 0x400.
pub const BT601: [[i32; 3]; 3] = [[306, 601, 117], [-173, -339, 512], [512, -429, -83]];
/// The chroma matrix of a stage that is off: unity 0x400.
const IDENTITY: [[i32; 2]; 2] = [[0x400, 0], [0, 0x400]];

/// The declared sRGB byte of each linear 14-bit level.
fn srgb() -> &'static [u8] {
    static LUT: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    LUT.get_or_init(|| {
        (0..=FULL)
            .map(|level| xtrans::srgb_byte(f64::from(level) / f64::from(FULL)))
            .collect()
    })
}

/// The linear 14-bit level of each sample of each colour under `response` (the inverted
/// sensor response: scene black 0, scene white [`FULL`], clamped).
pub fn linear_levels(response: &xtrans::Response) -> Box<[Vec<u16>; 3]> {
    Box::new(std::array::from_fn(|c| {
        (0..=u16::MAX)
            .map(|sample| {
                (response.linear(c, sample).clamp(0., 1.) * f64::from(FULL)).round() as u16
            })
            .collect()
    }))
}

/// The **unclamped** linear 14-bit level of each sample of each colour under `response`, in
/// f64: `response.linear(c, sample) * FULL` with no `clip(0, 1)` and no rounding (the green
/// samples reach 32766 at raw 16383). The lens-shading stage ([`Shading`]) applies its field
/// and the exposure to this level and clips afterwards:
/// `clip(round(lin_raw * shade(x, y) * E), 0, FULL)` ([`develop_422_line_unclipped`]). Use it
/// with a response at exposure 1.0 (the stage carries the exposure itself).
pub fn linear_levels_unclipped(response: &xtrans::Response) -> Box<[Vec<f64>; 3]> {
    Box::new(std::array::from_fn(|c| {
        (0..=u16::MAX)
            .map(|sample| response.linear(c, sample) * f64::from(FULL))
            .collect()
    }))
}

/// Unclamped 14-bit linear levels scaled directly by the tone page's absolute Q12 white-balance
/// gains ([`tone_wb_gains`], `[R, G, B]`): each sample `s` maps to
/// `((s.saturating_sub(BLACK)) * FULL / (WHITE - BLACK)) * (gain[c] / 4096.0)`, matching
/// `emulator-xpp`'s `with_absolute_white_balance`.
pub fn linear_levels_tone_wb(gains: [u16; 3]) -> Box<[Vec<f64>; 3]> {
    let span = f64::from(xtrans::WHITE - xtrans::BLACK);
    Box::new(std::array::from_fn(|c| {
        let factor = f64::from(FULL) / span * (f64::from(gains[c]) / 4096.0);
        (0..=u16::MAX)
            .map(|sample| f64::from(sample.saturating_sub(xtrans::BLACK)) * factor)
            .collect()
    }))
}

/// One packed 4:2:2 line (Y0 Y1 Cb Cr) of `width` pixels (rounded up to a pair; an odd last
/// pixel repeats) developed from line `y` of `raw` through `path`: pixel `x` takes the nearest
/// site of each colour of sample `column(x)`, linearised by `levels` ([`linear_levels`]); with
/// [`ColourPath::with_bilinear`] it takes instead the weighted average of the linearised
/// levels of the radius-2 bilinear stencil's same-colour sites (`Raw::sites_bilinear`).
pub fn develop_422_line(
    raw: &xtrans::Raw<'_>,
    path: &ColourPath,
    levels: &[Vec<u16>; 3],
    y: usize,
    width: usize,
    column: impl Fn(usize) -> usize,
) -> Vec<u8> {
    develop_line(raw, path, y, width, column, |c, sample| {
        f64::from(levels[c][usize::from(sample)])
    })
}

/// [`develop_422_line`] with the unclamped linear level table of [`linear_levels_unclipped`]
/// (a response at exposure 1.0) for a path with a lens-shading field
/// ([`ColourPath::with_shading`]): the 14-bit level of the pixel at sample `column(x)` of line
/// `y` is `clip(round(lin_raw * shade(column(x), y) * E), 0, FULL)` — the field and the
/// exposure are applied to the unclamped linear level of the sample and the clip comes after
/// both, so a corner sample above full clips at its shaded, exposed level (see the module
/// notes). With `path.shading` `None` (no exposure) this is `linear_levels_unclipped` at the
/// run's own exposure, rounded and clipped per pixel.
pub fn develop_422_line_unclipped(
    raw: &xtrans::Raw<'_>,
    path: &ColourPath,
    linear: &[Vec<f64>; 3],
    y: usize,
    width: usize,
    column: impl Fn(usize) -> usize,
) -> Vec<u8> {
    develop_line(raw, path, y, width, column, |c, sample| {
        linear[c][usize::from(sample)]
    })
}

/// The shared develop of [`develop_422_line`] and [`develop_422_line_unclipped`]:
/// `value(c, sample)` gives the 14-bit linear level of a RAW sample of the line, rounded and
/// clipped per pixel to `0..FULL` after the path's lens-shading gain ([`Shading::gain`]; 1
/// without the stage). The tables of [`linear_levels`] are already rounded and clipped, so the
/// plain path is unchanged bit for bit; [`linear_levels_unclipped`] is not, which is what the
/// shading stage needs (the clip after the field and the exposure).
fn develop_line(
    raw: &xtrans::Raw<'_>,
    path: &ColourPath,
    y: usize,
    width: usize,
    column: impl Fn(usize) -> usize,
    value: impl Fn(usize, u16) -> f64,
) -> Vec<u8> {
    let byte = |v: i32| v.clamp(0, 255) as u8;
    let pairs = width.div_ceil(2);
    let mut line = Vec::with_capacity(4 * pairs);
    let group13 = path.group13.as_ref().filter(|group| group.enabled());
    let extra_colour = path.extra_colour.as_ref();
    let selective = path.selective_colour.as_ref().filter(|law| law.enabled());
    for pair in 0..pairs {
        let [a, b] = [0, 1].map(|i| {
            let x = (2 * pair + i).min(width - 1);
            let sample = column(x);
            // The lens-shading field and the exposure of this pixel's own frame position
            // (`None` on every profile without the stage: the table already carries the
            // exposure and the clip).
            let gain = path
                .shading
                .as_ref()
                .map_or(1.0, |field| field.gain(sample, y));
            let finish = |rgb: [f64; 3]| -> [u16; 3] {
                rgb.map(|level| (level * gain).round().clamp(0., f64::from(FULL)) as u16)
            };
            if path.bilinear && path.chroma_ratio {
                let bilinear = raw.sites_bilinear(sample, y, &value);
                let window = raw.sites_window(sample, y, CHROMA_RATIO_RADIUS, &value);
                path.ycbcr(finish(chroma_ratio(bilinear, window)))
            } else if path.bilinear {
                path.ycbcr(finish(raw.sites_bilinear(sample, y, &value)))
            } else {
                let sites = raw.sites(sample, y);
                path.ycbcr(finish([0, 1, 2].map(|c| value(c, sites[c]))))
            }
        });
        // The 4:2:2 pack: the pair shares Cb/Cr. Without the group 13 wrapper or the extra
        // colour stage the packed chroma is the average of the two pixels' chroma; with them
        // the law runs on the pixels' YCbCr ([`PairLaw`]). The extra-colour law takes each
        // pixel's own luma with the pair's shared chroma and the packed chroma is the average
        // of the two outputs (the [`PairLaw::SharedAverage`] convention); the two stages are
        // enabled for disjoint films, so their order never arises.
        let shared = [(a[1] + b[1] + 1) >> 1, (a[2] + b[2] + 1) >> 1];
        // The selective-colour node law runs **before** the group 13 wrapper on the pair's
        // shared chroma: it was the closer order against the camera planes (film-1 2.83 and
        // film-4 2.62 mean absolute Y against 3.05 / 2.67 the other way round). The law changes
        // no chroma, so the pair's average is the same before and after it.
        let (a, b) = match selective {
            Some(law) => {
                let (y0, y1) = law.pair(a[0], b[0], shared[0], shared[1]);
                ([y0, a[1], a[2]], [y1, b[1], b[2]])
            }
            None => (a, b),
        };
        let (y0, y1, cb, cr) = match (group13, extra_colour) {
            (Some(group), _) => {
                let [a, b] = match group.pair {
                    PairLaw::Own => [group.apply(a), group.apply(b)],
                    PairLaw::SharedAverage | PairLaw::SharedFirst => [
                        group.apply([a[0], shared[0], shared[1]]),
                        group.apply([b[0], shared[0], shared[1]]),
                    ],
                };
                let chroma = match group.pair {
                    PairLaw::SharedFirst => (a[1], a[2]),
                    PairLaw::Own | PairLaw::SharedAverage => {
                        ((a[1] + b[1] + 1) >> 1, (a[2] + b[2] + 1) >> 1)
                    }
                };
                (a[0], b[0], chroma.0, chroma.1)
            }
            (None, Some(extra)) => {
                let [a, b] = [
                    extra.apply([a[0], shared[0], shared[1]]),
                    extra.apply([b[0], shared[0], shared[1]]),
                ];
                (a[0], b[0], (a[1] + b[1] + 1) >> 1, (a[2] + b[2] + 1) >> 1)
            }
            (None, None) => (a[0], b[0], shared[0], shared[1]),
        };
        line.extend_from_slice(&[byte(y0), byte(y1), byte(cb), byte(cr)]);
    }
    line
}

#[cfg(test)]
mod tests {
    /// The X-T50 1.32 catalog record's `picture_calibration` option, as test data: level gain
    /// 0.59 and the fitted quadratic shading field.
    const TEST_CALIBRATION: CardRawCalibration = CardRawCalibration {
        level_gain: 0.59,
        shading: Some([0.0021, -0.0002, 0.2760, 0.0205, -0.0086]),
    };

    use super::*;
    use std::collections::BTreeMap;

    /// The words of a run: the YCbCr matrix and unity gains the stock firmware programs.
    fn stock() -> BTreeMap<u64, u32> {
        BTreeMap::from([
            (0x4168, 0x0100_0100),
            (0x416c, 0x100),
            (0x5200, 0x0259_0132),
            (0x5204, 0x1f53_0075),
            (0x5208, 0x0200_1ead),
            (0x520c, 0x1e53_0200),
            (0x5210, 0x1fad),
        ])
    }
    fn path(words: &BTreeMap<u64, u32>) -> ColourPath {
        ColourPath::from_words(|offset| words.get(&offset).copied().unwrap_or(0))
    }
    /// Program one curve table: `points` two a word.
    fn curve(words: &mut BTreeMap<u64, u32>, at: u64, points: &[u16; POINTS]) {
        for (i, pair) in points.chunks(2).enumerate() {
            let high = pair.get(1).copied().unwrap_or(0);
            words.insert(
                at + 4 * i as u64,
                u32::from(pair[0]) | u32::from(high) << 16,
            );
        }
    }

    #[test]
    fn the_stock_words_without_switches_are_the_declared_law() {
        let stock = path(&stock());
        assert_eq!(stock.ycbcr, Some(BT601));
        assert!(stock.is_declared());
        assert!(path(&BTreeMap::new()).is_declared());
        // Declared: sRGB encoding, then BT.601 full range. Mid grey stays neutral.
        let [y, cb, cr] = stock.ycbcr([0x1000; 3]);
        assert_eq!(
            y,
            i32::from(xtrans::srgb_byte(f64::from(0x1000) / f64::from(FULL)))
        );
        assert_eq!((cb, cr), (128, 128));
        assert_eq!(stock.ycbcr([FULL as u16; 3]), [255, 128, 128]);
    }

    #[test]
    fn a_programmed_tone_curve_replaces_the_declared_encoding() {
        let mut words = stock();
        words.insert(0x4200, 1 << 16);
        // Evenly spaced points (no step fields): a straight line and a line at half height.
        let line: [u16; POINTS] = std::array::from_fn(|i| ((i * 0x3fff) / (POINTS - 1)) as u16);
        let half = line.map(|point| point / 2);
        for at in CURVES {
            curve(&mut words, at, &line);
        }
        let straight = path(&words);
        assert!(!straight.is_declared());
        // A straight curve: the byte is the level's top 8 bits (within the points' rounding).
        let [y, cb, cr] = straight.ycbcr([0x2000; 3]);
        assert!(
            (y - 0x80).abs() <= 1 && (cb, cr) == (128, 128),
            "{y} {cb} {cr}"
        );
        assert_eq!(straight.ycbcr([0x3fff; 3]), [255, 128, 128]);
        for at in CURVES {
            curve(&mut words, at, &half);
        }
        let dark = path(&words);
        let [y, cb, cr] = dark.ycbcr([0x2000; 3]);
        assert!(
            (y - 0x40).abs() <= 1 && (cb, cr) == (128, 128),
            "{y} {cb} {cr}"
        );
        // Different curves a colour: grey is no longer neutral.
        curve(&mut words, CURVES[0], &line);
        let [_, cb, cr] = path(&words).ycbcr([0x2000; 3]);
        assert!(
            cr > 128 && cb < 128,
            "red curve above the others: Cb {cb} Cr {cr}"
        );
        // The switch alone, without points, is not a programmed curve.
        let mut empty = stock();
        empty.insert(0x4200, 1 << 16);
        assert!(path(&empty).is_declared());
    }

    #[test]
    fn curve_points_follow_the_step_fields() {
        // No step fields: 30 equal segments.
        let even = inputs(&[0; 10]);
        assert_eq!((even[0], even[1], even[30]), (0, (FULL + 1) / 30, FULL + 1));
        // Three segments a field, each 2^field units; 1536 units span the input range.
        let steps = [3, 3, 4, 5, 6, 6, 6, 7, 6, 6];
        let at = inputs(&steps);
        assert_eq!(at[..7], [0, 85, 170, 256, 341, 426, 512]);
        assert_eq!(
            (at[12], at[13], at[24], at[30]),
            (2048, 2730, 12288, FULL + 1)
        );
        // A straight line through those points is the identity, whatever the steps.
        let ramp: [u16; POINTS] = std::array::from_fn(|i| (at[i].min(FULL)) as u16);
        let table = expand(&ramp, &at);
        assert_eq!(table.len(), 0x4000);
        assert!(
            table
                .iter()
                .enumerate()
                .all(|(level, out)| (i32::from(*out) - level as i32).abs() <= 1)
        );
        // The step fields come from 0xffd0621c (eight) and 0xffd06220 (two), four bits each.
        let mut words = stock();
        words.insert(0x4200, 1 << 16);
        words.insert(0x421c, 0x7666_5433);
        words.insert(0x4220, 0x66);
        curve(&mut words, CURVES[0], &ramp);
        curve(&mut words, CURVES[1], &ramp);
        curve(&mut words, CURVES[2], &ramp);
        let identity = path(&words);
        assert_eq!(identity.points.as_ref().unwrap().1, steps);
        let [y, cb, cr] = identity.ycbcr([2048; 3]);
        assert_eq!((y, cb, cr), (2048 >> 6, 128, 128));
    }

    #[test]
    fn the_chroma_matrix_scales_the_colour_differences() {
        let colour = [0x3000u16, 0x1000, 0x200];
        let plain = path(&stock()).ycbcr(colour);
        // Switch (0xffd07100 bit 4) and a matrix of twice unity on both rows.
        let mut words = stock();
        words.insert(0x5100, 1 << 4);
        words.insert(0x5234, 0x800);
        words.insert(0x5238, 0x800);
        let double = path(&words);
        assert_eq!(double.chroma, Some([[0x800, 0], [0, 0x800]]));
        assert!(!double.is_declared());
        let out = double.ycbcr(colour);
        assert_eq!(out[0], plain[0]);
        assert_eq!(
            (out[1] - 128, out[2] - 128),
            (2 * (plain[1] - 128), 2 * (plain[2] - 128))
        );
        // The cross terms: m01 (Cr' <- Cb) in bits 28..16 of the first word (0xffd07234),
        // m10 (Cb' <- Cr) in bits 28..16 of the second word (0xffd07238).
        // With m = [[0, 0x400], [-0x400, 0]] acting on (Cr, Cb): Cr' = Cb, Cb' = -Cr.
        words.insert(0x5234, 0x0400_0000);
        words.insert(0x5238, 0x1c00_0000);
        let crossed = path(&words);
        assert_eq!(crossed.chroma, Some([[0, 0x400], [-0x400, 0]]));
        let out = crossed.ycbcr(colour);
        assert_eq!(
            (out[1] - 128, out[2] - 128),
            (-(plain[2] - 128), plain[1] - 128)
        );
        // Asymmetric diagonal terms confirm row 0 scales Cr and row 1 scales Cb.
        words.insert(0x5234, 0x0600);
        words.insert(0x5238, 0x0200);
        let asym = path(&words);
        let out = asym.ycbcr(colour);
        assert_eq!(
            (out[1] - 128, out[2] - 128),
            (
                ((plain[1] - 128) * 0x200 + 512) >> 10,
                ((plain[2] - 128) * 0x600 + 512) >> 10,
            )
        );
        // A zero matrix with the switch set removes the colour (the monochrome films).
        words.insert(0x5234, 0);
        words.insert(0x5238, 0);
        let mono = path(&words);
        assert_eq!(mono.chroma, Some([[0; 2]; 2]));
        assert_eq!(mono.ycbcr(colour), [plain[0], 128, 128]);
        // Without the switch, or with the identity, the stage is off.
        words.remove(&0x5100);
        assert!(path(&words).chroma.is_none());
        let mut identity = stock();
        identity.insert(0x5100, 1 << 4);
        identity.insert(0x5234, 0x400);
        identity.insert(0x5238, 0x400);
        assert!(path(&identity).is_declared());
    }

    #[test]
    fn the_luma_bands_scale_chroma_by_the_output_luma() {
        // PROVIA's luma bands as the firmware programs them.
        let mut words = stock();
        words.insert(0x5258, 0xe6c0_8040);
        words.insert(0x525c, 0x00d0_0080);
        words.insert(0x5260, 0x00e0_0040);
        words.insert(0x5264, 0x0100_0000);
        words.insert(0x5268, 0x0130_07c0);
        words.insert(0x526c, 0x01dc_0700);
        let banded = path(&words);
        let bands = banded.luma_bands.clone().expect("luma bands programmed");
        assert_eq!(bands.bounds, [64, 128, 192, 230]);
        assert_eq!(bands.gain, [208, 224, 256, 304, 476]);
        assert_eq!(bands.shift, [128, 64, 0, -64, -256]);
        assert!(!banded.is_declared());
        // The multiplier at each band, and that a luma equal to a bound is in the upper band.
        assert_eq!((bands.at(32), bands.at(64), bands.at(96)), (224, 240, 248));
        assert_eq!(
            (bands.at(160), bands.at(220), bands.at(240)),
            (256, 249, 236)
        );
        // The stage scales the chroma differences of the plain path, luma unchanged.
        let colour = [0x3000u16, 0x1000, 0x200];
        let plain = path(&stock()).ycbcr(colour);
        let out = banded.ycbcr(colour);
        assert_eq!(out[0], plain[0]);
        let f = bands.at(plain[0]);
        for c in 1..=2 {
            let d = plain[c] - 128;
            assert_eq!(out[c] - 128, (d * f + 128) >> 8);
        }
        // No bounds or an identity record leaves the stage off.
        words.insert(0x5258, 0);
        assert!(path(&words).luma_bands.is_none());
        let mut identity = stock();
        identity.insert(0x5258, 0xe6c0_8040);
        for (i, word) in [
            0x0100_0000u32,
            0x0100_0000,
            0x0100_0000,
            0x0100_0000,
            0x0100_0000,
        ]
        .into_iter()
        .enumerate()
        {
            identity.insert(0x525c + 4 * i as u64, word);
        }
        assert!(path(&identity).is_declared());
    }

    #[test]
    fn gains_and_the_matrix_apply_before_the_curve() {
        let mut words = stock();
        // Red gain 2.0.
        words.insert(0x4168, 0x0100_0200);
        let gained = path(&words);
        assert!(!gained.is_declared());
        let [_, cb, cr] = gained.ycbcr([0x800; 3]);
        assert!(cr > 128 && cb < 128);
        // A matrix that swaps red and blue (unity 0x400), switch bit 8.
        let mut words = stock();
        words.insert(0x4200, 1 << 8);
        words.insert(0x4204, 0);
        words.insert(0x4208, 0x400);
        words.insert(0x420c, 0x0400_0000);
        words.insert(0x4210, 0);
        words.insert(0x4214, 0x400);
        words.insert(0x4218, 0);
        let swapped = path(&words);
        assert_eq!(
            swapped.matrix,
            Some([[0, 0, 0x400], [0, 0x400, 0], [0x400, 0, 0]])
        );
        let plain = path(&stock());
        assert_eq!(
            swapped.ycbcr([0x3000, 0x1000, 0x200]),
            plain.ycbcr([0x200, 0x1000, 0x3000])
        );
        // Negative coefficients are 13-bit signed.
        assert_eq!(signed13(0x1fad), -83);
    }

    #[test]
    fn a_flat_patch_develops_through_the_programmed_path() {
        let (width, lines, pitch) = (24, 12, 64);
        let rgb = [200u8, 100, 30].repeat(width);
        let mut bytes = vec![0u8; pitch * lines];
        for y in 0..lines {
            xtrans::mosaic_line(&rgb, y, &mut bytes[y * pitch..y * pitch + 2 * width]);
        }
        let raw =
            xtrans::Raw::new(&bytes, pitch, width, lines, (0, 0), xtrans::Cfa::XTrans).unwrap();
        let levels = linear_levels(&xtrans::Response::NEUTRAL);
        // The declared path through the model equals the declared development within the
        // rounding of the 14-bit intermediate.
        let declared = xtrans::develop_422_line(&raw, 5, 8, |x| x);
        let modelled = develop_422_line(&raw, &path(&stock()), &levels, 5, 8, |x| x);
        for (a, b) in declared.iter().zip(&modelled) {
            assert!(
                (i32::from(*a) - i32::from(*b)).abs() <= 1,
                "{declared:?} {modelled:?}"
            );
        }
        // A programmed curve changes the patch.
        let mut words = stock();
        words.insert(0x4200, 1 << 16);
        let line: [u16; POINTS] = std::array::from_fn(|i| ((i * 0x3fff) / (POINTS - 1)) as u16);
        for at in CURVES {
            curve(&mut words, at, &line);
        }
        let linear = develop_422_line(&raw, &path(&words), &levels, 5, 8, |x| x);
        assert_ne!(linear, modelled);
        assert!(
            linear[0] < modelled[0],
            "a straight curve is darker than the sRGB encoding"
        );
    }

    fn write_matrix_words(mem: &FilmLutMemory, base_offset: u64, m: [[i32; 3]; 3]) {
        for (row_idx, row) in m.iter().enumerate() {
            let off = base_offset + (row_idx as u64) * 8;
            let w0 = (row[0] as u32 & 0x1fff) | ((row[1] as u32 & 0x1fff) << 16);
            let w1 = row[2] as u32 & 0x1fff;
            mem.write(FILM_LUT_BASE + off, 4, u64::from(w0));
            mem.write(FILM_LUT_BASE + off + 4, 4, u64::from(w1));
        }
    }

    fn write_8bank_lut(mem: &FilmLutMemory, swap_rb: bool) {
        for b in 0..LUT_AXIS {
            for g in 0..LUT_AXIS {
                for r in 0..LUT_AXIS {
                    let bank = ((b & 1) << 2) | ((g & 1) << 1) | (r & 1);
                    let index = (b >> 1) * 81 + (g >> 1) * 9 + (r >> 1);
                    let off = ((bank * 729 + index) * 8) as u64;
                    let scale = |v: usize| ((v * 4095) / (LUT_AXIS - 1)) as u32;
                    let (nr, ng, nb) = if swap_rb {
                        (scale(b), scale(g), scale(r))
                    } else {
                        (scale(r), scale(g), scale(b))
                    };
                    let w0 = nr | (ng << 16);
                    let w1 = nb;
                    mem.write(FILM_LUT_BASE + off, 4, u64::from(w0));
                    mem.write(FILM_LUT_BASE + off + 4, 4, u64::from(w1));
                }
            }
        }
    }

    #[test]
    fn film_3d_lut_unpacks_eight_banks_and_transforms_colour() {
        // BT.601 YCbCr -> RGB (unity 0x400) and RGB -> YCbCr (BT601).
        let to_rgb = [[1024, 0, 1436], [1024, -352, -731], [1024, 1815, 0]];
        let mem = FilmLutMemory::new();
        write_matrix_words(&mem, LUT_TO_RGB, to_rgb);
        write_matrix_words(&mem, LUT_TO_YCBCR, BT601);
        write_8bank_lut(&mem, false);
        // The table went into the idle buffer; nothing is selected yet.
        assert!(FilmLut::from_words(|o| mem.word(o)).is_none());
        mem.write(FILM_LUT_BASE + LUT_BUFFER_SELECT, 4, 1);
        let identity_lut = FilmLut::from_words(|o| mem.word(o)).expect("selected identity LUT");
        let plain = path(&stock());
        let with_id = path(&stock()).with_lut(Some(identity_lut.clone()));
        assert!(!with_id.is_declared());
        let sample = [0x3000u16, 0x1000, 0x400];
        let a = plain.ycbcr(sample);
        let b = with_id.ycbcr(sample);
        for i in 0..3 {
            assert!(
                (a[i] - b[i]).abs() <= 2,
                "identity mismatch: {a:?} vs {b:?}"
            );
        }

        // R <-> B swapped 8-bank table: swaps Cb and Cr polarity of red vs blue. The next job
        // writes it to the idle buffer and flips bit 0 back to 0.
        write_8bank_lut(&mem, true);
        assert_eq!(
            FilmLut::from_words(|o| mem.word(o)),
            Some(identity_lut),
            "the stage keeps reading its buffer until the select is written"
        );
        mem.write(FILM_LUT_BASE + LUT_BUFFER_SELECT, 4, 0);
        let swapped_lut =
            FilmLut::from_words(|o| mem.word(o)).expect("swapped LUT selected with bit 0 clear");
        let with_swap = path(&stock()).with_lut(Some(swapped_lut));
        let swapped_out = with_swap.ycbcr([0x3000, 0x400, 0x400]);
        let blue_out = plain.ycbcr([0x400, 0x400, 0x3000]);
        for i in 0..3 {
            assert!(
                (swapped_out[i] - blue_out[i]).abs() <= 2,
                "R<->B swap mismatch: {swapped_out:?} vs {blue_out:?}"
            );
        }
    }

    #[test]
    fn film_3d_lut_restore_gives_both_buffers_the_last_table() {
        let mem = FilmLutMemory::new();
        let table_word = (0x123u64) | (0x456 << 16);
        let pages = [(0x0u64, table_word), (0x4, 0x789)];
        mem.load_page_words(FILM_LUT_BASE, 0x1000, pages.into_iter());
        assert_eq!(mem.word(0), table_word as u32);
        mem.write(FILM_LUT_BASE + LUT_BUFFER_SELECT, 4, 1);
        assert_eq!(mem.word(0), table_word as u32);
        assert_eq!(mem.word(4), 0x789);
    }

    /// Film-1 PROVIA's 40-u16 record (`s42-films-blocks.json` zones).
    const FILM1_ROW: [u16; 40] = [
        2190, 2185, 2179, 2174, 2169, 2164, 2159, 2148, 2138, 2129, 2109, 2091, 2073, 2038, 2006,
        1978, 1931, 1891, 1854, 1801, 1732, 1690, 1624, 1644, 1588, 1487, 1417, 1320, 1227, 1141,
        1066, 990, 925, 871, 766, 694, 640, 585, 548, 512,
    ];

    fn set_row(words: &mut BTreeMap<u64, u32>, points: &[u16; 40]) {
        for (i, pair) in points.chunks(2).enumerate() {
            let high = u32::from(pair.get(1).copied().unwrap_or(0));
            words.insert(GAIN_ROW + 4 * i as u64, u32::from(pair[0]) | high << 16);
        }
    }

    fn set_matrix(words: &mut BTreeMap<u64, u32>, at: u64, m: [[i32; 3]; 3]) {
        for (row, values) in m.iter().enumerate() {
            for (column, value) in values.iter().enumerate() {
                let index = 4 * row + column;
                let word = at + (index as u64 / 2) * 4;
                let shift = (index % 2) * 16;
                *words.entry(word).or_default() |= ((*value as u32) & 0x1fff) << shift;
            }
        }
    }

    fn table_bytes(swap_rb: bool) -> Vec<u8> {
        let mut bytes = vec![0u8; TABLE_DATA_SIZE];
        for b in 0..LUT_AXIS {
            for g in 0..LUT_AXIS {
                for r in 0..LUT_AXIS {
                    let bank = ((b & 1) << 2) | ((g & 1) << 1) | (r & 1);
                    let index = (b >> 1) * 81 + (g >> 1) * 9 + (r >> 1);
                    let off = (bank * 729 + index) * 8;
                    let scale = |v: usize| ((v * 4095) / (LUT_AXIS - 1)) as u32;
                    let (nr, ng, nb) = if swap_rb {
                        (scale(b), scale(g), scale(r))
                    } else {
                        (scale(r), scale(g), scale(b))
                    };
                    bytes[off..off + 4].copy_from_slice(&(nr | ng << 16).to_le_bytes());
                    bytes[off + 4..off + 8].copy_from_slice(&nb.to_le_bytes());
                }
            }
        }
        bytes
    }

    #[test]
    fn gain_row_bezier_matches_the_film_record() {
        let row = bezier_row(&FILM1_ROW);
        for (b, expected) in [
            (0usize, 2190u16),
            (1, 2186),
            (4, 2174),
            (8, 2159),
            (32, 2073),
            (187, 1775),
            (512, 1588),
            (1024, 1320),
            (2048, 871),
            (4095, 512),
        ] {
            assert_eq!(row[b], expected, "b={b}");
        }
    }

    #[test]
    fn gain_row_weights_row_presence_and_opt_in() {
        let mut words = stock();
        words.insert(GAIN_ROW_WEIGHTS, 0x000c_0e06);
        set_row(&mut words, &FILM1_ROW);
        let get = |o: u64| words.get(&o).copied().unwrap_or(0);
        let row = GainRow::from_words(get).expect("non-unity row");
        assert_eq!(row.weights, [6, 14, 12]);
        assert_eq!(row.luma([12000, 12000, 12000]), 3000);
        assert_eq!(
            row.luma([8192, 4096, 2048]),
            (2048 * 6 + 1024 * 14 + 512 * 12) >> 5
        );
        assert_eq!(row.luma([u16::MAX as i32; 3]), 4095);

        // All zero and all 0x0200 are absent.
        let mut zero = BTreeMap::new();
        set_row(&mut zero, &[0; 40]);
        assert!(GainRow::from_words(|o| zero.get(&o).copied().unwrap_or(0)).is_none());
        let mut unity = BTreeMap::new();
        set_row(&mut unity, &[0x0200; 40]);
        assert!(GainRow::from_words(|o| unity.get(&o).copied().unwrap_or(0)).is_none());

        // The default path ignores the row words; with_gain_row opts in.
        let linear = [0x1000u16, 0x1000, 0x1000];
        let plain = path(&stock());
        let ignored = path(&words);
        assert_eq!(ignored.ycbcr(linear), plain.ycbcr(linear));
        assert!(ignored.is_declared());
        let enabled = path(&words).with_gain_row(get);
        assert!(!enabled.is_declared());
        assert_ne!(enabled.ycbcr(linear), plain.ycbcr(linear));
        // Unity row keeps the default.
        let unity_path = path(&unity).with_gain_row(|o| unity.get(&o).copied().unwrap_or(0));
        assert_eq!(unity_path, path(&unity));
    }

    #[test]
    fn gain_row_scales_and_clamps_to_the_14_bit_range() {
        let mut words = stock();
        set_row(&mut words, &[0x0400; 40]);
        let get = |o: u64| words.get(&o).copied().unwrap_or(0);
        // g = 0x400 (x2): 0x1000 -> (0x1000 * 0x400 + 256) >> 9 = 0x2000.
        let doubled = path(&words).with_gain_row(get).ycbcr([0x1000; 3]);
        let byte = i32::from(xtrans::srgb_byte(f64::from(0x2000u16) / f64::from(0x3fff)));
        assert_eq!(doubled[0], byte);
        assert_eq!((doubled[1], doubled[2]), (128, 128));
        // A high row value clamps to FULL (0x3fff).
        let mut high = stock();
        set_row(&mut high, &[0x7fff; 40]);
        let get_high = |o: u64| high.get(&o).copied().unwrap_or(0);
        let clamped = path(&high).with_gain_row(get_high).ycbcr([0x3fff; 3]);
        assert_eq!(clamped, [255, 128, 128]);
    }

    #[test]
    fn card_raw_calibration_exposure_matches_the_linear_and_clips_after_e() {
        // The catalog calibration's level gain E is applied through an exposure of 1 / E:
        // the table clips after the gain (raw above ~14040 for green clips at E 0.59).
        let calibration = TEST_CALIBRATION;
        assert_eq!(calibration.level_gain, 0.59);
        let levels = linear_levels(&xtrans::Response::xt5(calibration.exposure()));
        assert_eq!(levels[1][12000], 13815);
        assert_eq!(levels[1][8192], 9022);
        assert_eq!(levels[1][14039], 16382);
        assert_eq!(levels[1][14040], 16383);
        assert_eq!(levels[1][16383], 16383);
        // A body without a calibration runs the neutral one: exposure 1.0 and no field, so the
        // level is the RAW's own linear level.
        let neutral = CardRawCalibration::default();
        assert_eq!(neutral.exposure(), 1.0);
        assert_eq!(neutral.shading, None);
        let raw = linear_levels(&xtrans::Response::xt5(neutral.exposure()));
        assert_ne!(raw[1][12000], levels[1][12000]);
        assert!(raw[1][12000] > levels[1][12000]);
        // The unclamped table of the shading stage (exposure 1.0): `lin_raw`, no clip and no
        // rounding: the green sample at 12000 is 10976 * 16383 / 7679.5 = 23415.56, above FULL,
        // and raw 16383 reaches 32766.
        let unclipped = linear_levels_unclipped(&xtrans::Response::xt5(1.0));
        assert!((unclipped[1][12000] - 23415.56).abs() < 0.01);
        assert!((unclipped[1][16383] - 32766.0).abs() < 0.01);
        assert!((unclipped[1][1024]).abs() < 1e-9);
        // Red and blue collect less light than green (gains 302/647, 302/460), so their
        // linear levels are larger: red > blue > green.
        assert!(unclipped[0][12000] > unclipped[2][12000]);
        assert!(unclipped[2][12000] > unclipped[1][12000]);
    }

    /// A fitted quadratic shading field (`CardRawCalibration::shading`):
    /// `exp(c1 u + c2 v + c3 u^2 + c4 v^2 + c5 uv)` on the sensor frame, 1.000 at the centre and
    /// ~1.33-1.36 at the corners (mean 1.108), monotone outwards, and the stage's gain is the
    /// field over the exposure (`E` at the centre).
    #[test]
    fn quadratic_shading_field_is_a_smooth_peripheral_illumination() {
        let c = TEST_CALIBRATION.shading.unwrap();
        let exposure = TEST_CALIBRATION.exposure();
        let field = Shading::quadratic(c, 7752, 5184, exposure);
        assert_eq!(field.c, [0.0021, -0.0002, 0.2760, 0.0205, -0.0086]);
        assert_eq!(field.c, c);
        assert_eq!(field.half, [3876.0, 2592.0]);
        assert_eq!(field.exposure, exposure);
        assert_eq!(field.table, None);
        assert_eq!(field.at(3876, 2592), 1.0, "the centre is unity");
        // The four corners of the 7752 x 5184 sensor frame.
        for (x, y, expected) in [
            (0usize, 0usize, 1.3311),
            (7751, 0, 1.3597),
            (0, 5183, 1.3536),
            (7751, 5183, 1.3360),
        ] {
            let shade = field.at(x, y);
            assert!((shade - expected).abs() < 5e-4, "({x}, {y}) {shade}");
            assert!((1.27..1.40).contains(&shade), "({x}, {y}) {shade}");
        }
        // Monotone outwards from the centre along the diagonal to the bottom-right corner.
        let mut last = 1.0;
        for step in 1..=16 {
            let shade = field.at(3876 + 3875 * step / 16, 2592 + 2591 * step / 16);
            assert!(shade > last, "step {step}: {shade} <= {last}");
            last = shade;
        }
        // The stage's gain carries the exposure: E at the centre, field * E at a corner.
        assert!((field.gain(3876, 2592) - TEST_CALIBRATION.level_gain).abs() < 1e-12);
        assert!((field.gain(0, 0) - 1.3311 * TEST_CALIBRATION.level_gain).abs() < 5e-4);
        // The field depends only on the normalised position: a smaller frame has the same
        // centre and corner values (u = v = -1 at pixel (0, 0)).
        let small = Shading::quadratic(c, 24, 12, exposure);
        assert_eq!(small.at(0, 0), field.at(0, 0));
        assert_eq!(small.at(12, 6), 1.0);
    }

    /// The radial shading table the firmware programs (`0xffd0509c..0xffd050d0`, 13 words of
    /// two interleaved Q11 curves at `r^2 = k / 12`, the 14th word repeating the corner node):
    /// the parse averages the low/high halves, uses the reference 27.4 mm table words, and a
    /// zero/absent table is `None` (the caller keeps the calibrated quadratic field).
    #[test]
    fn radial_shading_table_parses_the_rifp_words() {
        // The reference DSCF0801 (27.4 mm) words at 0xffd0509c..0xffd050d0.
        const TRACED: [u32; 14] = [
            0x0800_0816,
            0x082c_0842,
            0x0858_0873,
            0x0889_08a0,
            0x089e_08cb,
            0x08e1_0915,
            0x0950_097c,
            0x09b7_0a00,
            0x0a3a_0a70,
            0x0ad9_0b21,
            0x0b88_0c12,
            0x0c7a_0d26,
            0x0db0_0db0,
            0x0db0_0db0,
        ];
        let word = |o: u64| {
            if (RADIAL_SHADING_TABLE..RADIAL_SHADING_TABLE + 4 * 14).contains(&o)
                && o.is_multiple_of(4)
            {
                TRACED[((o - RADIAL_SHADING_TABLE) / 4) as usize]
            } else {
                0
            }
        };
        let exposure = TEST_CALIBRATION.exposure();
        let c = TEST_CALIBRATION.shading.unwrap();
        let table = radial_shading_table(word).expect("traced table");
        let expected = [
            4118.0, 4206.0, 4299.0, 4393.0, 4457.0, 4598.0, 4812.0, 5047.0, 5290.0, 5626.0, 6042.0,
            6560.0, 7008.0,
        ];
        for (k, value) in table.iter().enumerate() {
            assert!(
                (value - expected[k] / 4096.0).abs() < 1e-12,
                "node {k}: {value} != {}",
                expected[k] / 4096.0
            );
        }
        assert!((table[0] - 1.00537109375).abs() < 1e-12, "centre node");
        assert!((table[12] - 1.7109375).abs() < 1e-12, "corner node");
        // The 14th word (a duplicate corner node) does not change the parse.
        let mut other = TRACED;
        other[13] = 0x1000_1000;
        let word2 = |o: u64| {
            if (RADIAL_SHADING_TABLE..RADIAL_SHADING_TABLE + 4 * 14).contains(&o)
                && o.is_multiple_of(4)
            {
                other[((o - RADIAL_SHADING_TABLE) / 4) as usize]
            } else {
                0
            }
        };
        assert_eq!(radial_shading_table(word2), Some(table));
        // A synthetic table pins the low/high averaging: low 2048+100k, high 2048+50k.
        let synthetic = |o: u64| {
            let Some(offset) = o.checked_sub(RADIAL_SHADING_TABLE) else {
                return 0;
            };
            let k = (offset / 4) as usize;
            if k < RADIAL_SHADING_NODES && offset % 4 == 0 {
                ((2048 + 50 * k as u32) << 16) | (2048 + 100 * k as u32)
            } else {
                0
            }
        };
        let parsed = radial_shading_table(synthetic).expect("synthetic table");
        for (k, value) in parsed.iter().enumerate() {
            let expected = (2048.0 + 75.0 * k as f64) / 2048.0;
            assert!((value - expected).abs() < 1e-12, "synthetic node {k}");
        }
        // Absent table: all words zero -> None, and a quadratic field carries no table.
        let empty = |_: u64| 0u32;
        assert!(radial_shading_table(empty).is_none());
        assert!(Shading::radial(7752, 5184, empty, exposure).is_none());
        assert!(Shading::quadratic(c, 7752, 5184, exposure).table.is_none());
        // A programmed table fills the field nodes; the coefficients stay zero.
        let field = Shading::radial(7752, 5184, word, exposure).expect("radial field");
        assert_eq!(field.table, Some(table));
        assert_eq!(field.c, [0.0; 5]);
        assert_eq!(field.half, [3876.0, 2592.0]);
        assert_eq!(field.exposure, exposure);
        assert!((field.at(3876, 2592) - table[0]).abs() < 1e-12);
        assert!((field.at(0, 0) - table[12]).abs() < 1e-12);
        assert!(
            (field.gain(0, 0) - table[12] / exposure).abs() < 1e-12,
            "gain is the field over the exposure"
        );
        let described = path(&stock()).with_shading(field).describe();
        assert!(
            described.contains(
                "lens shading field (E 0.59, centre 1.005, corner 1.711, 13-node radial table)"
            ),
            "{described}"
        );
    }

    /// The radial table evaluates isotropically on the sensor frame: `r^2 = ((x - W/2)^2 +
    /// (y - H/2)^2) / ((W/2)^2 + (H/2)^2)` (1 at the corners), piecewise-linear over the 13
    /// nodes at `k / 12` and clamped at the ends; the quadratic fallback is unchanged.
    #[test]
    fn radial_shading_table_interpolates_on_isotropic_r_squared() {
        // A linear node ramp `table[k] = k` makes `at = 12 * r^2` exactly everywhere.
        let linear: [f64; RADIAL_SHADING_NODES] = std::array::from_fn(|k| k as f64);
        let field = Shading {
            c: TEST_CALIBRATION.shading.unwrap(),
            half: [12.0, 12.0],
            exposure: TEST_CALIBRATION.exposure(),
            table: Some(linear),
        };
        // 24 x 24 frame: u = (x - 12)/12, v = (y - 12)/12, r^2 = (u^2 + v^2)/2.
        assert_eq!(field.at(12, 12), 0.0);
        assert_eq!(field.at(18, 18), 3.0); // r^2 = 0.25 -> node 3
        assert_eq!(field.at(24, 12), 6.0); // r^2 = 0.5 -> node 6
        assert_eq!(field.at(0, 0), 12.0); // corner r^2 = 1 -> node 12
        assert_eq!(field.at(24, 24), 12.0); // clamped at the corner node
        assert!((field.gain(18, 18) - 3.0 * TEST_CALIBRATION.level_gain).abs() < 1e-12);
        // 3:2 frame (width 24, lines 8 -> half (12, 4), diagonal squared 160): the physical
        // radius, not the normalised (u^2 + v^2)/2: (20, 12) has dx = 8, dy = 8 -> r^2 = 128/160.
        let aniso = Shading {
            half: [12.0, 4.0],
            ..field
        };
        assert!(
            (aniso.at(20, 12) - 12.0 * 0.8).abs() < 1e-12,
            "{}",
            aniso.at(20, 12)
        );
        assert!((aniso.at(0, 0) - 12.0).abs() < 1e-12); // corner r^2 = (144 + 16)/160 = 1
        assert!((aniso.at(12, 0) - 12.0 * 16.0 / 160.0).abs() < 1e-12); // vertical edge
        // Piecewise-linear between nodes: half [12, 0] (1-D), table[0] = 1, table[1] = 4;
        // x = 10 -> dx = -2 -> r^2 = 4/144 = 1/36 -> position 1/3 between nodes 0 and 1.
        let mut kinked = [1.0; RADIAL_SHADING_NODES];
        kinked[1] = 4.0;
        let one_d = Shading {
            c: TEST_CALIBRATION.shading.unwrap(),
            half: [12.0, 0.0],
            exposure: TEST_CALIBRATION.exposure(),
            table: Some(kinked),
        };
        assert!((one_d.at(10, 0) - 2.0).abs() < 1e-12, "{}", one_d.at(10, 0));
        // The quadratic field still evaluates its own form (centre 1.000, corner 1.331).
        let fallback = Shading::quadratic(
            TEST_CALIBRATION.shading.unwrap(),
            7752,
            5184,
            TEST_CALIBRATION.exposure(),
        );
        assert_eq!(fallback.at(3876, 2592), 1.0);
        assert!((fallback.at(0, 0) - 1.3311).abs() < 5e-4);
    }

    /// The shading stage is opt-in: a path built from the words without `with_shading` keeps
    /// `shading: None`, and the described path names the field when it is on.
    #[test]
    fn shading_stage_is_opt_in_and_reported() {
        let plain = path(&stock());
        assert!(plain.shading.is_none());
        assert!(plain.is_declared());
        assert!(!plain.describe().contains("lens shading"));
        let bilinear = plain.clone().with_bilinear().with_chroma_ratio();
        assert!(bilinear.shading.is_none());
        assert!(!bilinear.describe().contains("lens shading"));
        let shaded = bilinear.clone().with_shading(Shading::quadratic(
            TEST_CALIBRATION.shading.unwrap(),
            7752,
            5184,
            TEST_CALIBRATION.exposure(),
        ));
        assert!(shaded.shading.is_some());
        assert_ne!(shaded, bilinear);
        assert!(!shaded.is_declared());
        let described = shaded.describe();
        assert!(
            described.contains("lens shading field (E 0.59, centre 1.000, corner 1.331"),
            "{described}"
        );
        // A path from the firmware words never has a shading field: the caller adds it.
        let words = group13_words();
        let get = |o: u64| words.get(&o).copied().unwrap_or(0);
        assert!(path(&words).with_gain_row(get).shading.is_none());
    }

    /// The field and the exposure scale the unclamped linear level and the clip comes after
    /// both: `level = clip(round(lin_raw * shade * E), 0, 16383)`. Measured on a flat 24 x 12
    /// RAW at 11000 (green `lin_raw` 21282.1): the centre pixel (12, 6) keeps its exposed level
    /// 12557 (a table clipped at exposure 1.0 could give at most 16383 * 0.59 = 9666) and the
    /// corner (0, 0) clips at 16383 (21282.1 * 1.3311 * 0.59 = 16714).
    #[test]
    fn lens_shading_scales_the_linear_level_before_the_clip() {
        let (width, lines, pitch) = (24usize, 12usize, 64usize);
        let mut bytes = vec![0u8; pitch * lines];
        for chunk in bytes
            .chunks_mut(pitch)
            .take(lines)
            .flat_map(|row| row[..2 * width].as_chunks_mut::<2>().0.iter_mut())
        {
            chunk.copy_from_slice(&11000u16.to_le_bytes());
        }
        let raw =
            xtrans::Raw::new(&bytes, pitch, width, lines, (0, 0), xtrans::Cfa::XTrans).unwrap();
        let linear = linear_levels_unclipped(&xtrans::Response::xt5(1.0));
        let field = Shading::quadratic(
            TEST_CALIBRATION.shading.unwrap(),
            width,
            lines,
            TEST_CALIBRATION.exposure(),
        );
        let shaded = path(&stock()).with_shading(field);
        // The 14-bit level of each channel of the pixel at sample x of line y (the frame is
        // flat, so every stencil site - and the whole-tile border fold - is sample 11000).
        let level = |x: usize, y: usize, c: usize| -> u16 {
            (linear[c][11000] * field.gain(x, y))
                .round()
                .clamp(0., f64::from(FULL)) as u16
        };
        let green = |x: usize, y: usize| level(x, y, 1);
        assert_eq!(green(12, 6), 12557, "the centre keeps the exposed level");
        assert_eq!(
            green(0, 0),
            16383,
            "the corner clips after field and exposure"
        );
        assert_ne!(green(0, 0), 12867, "not an exposure-1.0-clipped table");
        assert_ne!(green(12, 6), 9666, "no pre-clip of lin_raw");
        // One step of v off the centre: the field is 1.000603 there (c2 v + c4 v^2).
        assert_eq!(green(12, 5), 12564);

        // The developed line is the colour path of those levels (the plain nearest law, the
        // stock path).
        let byte = |v: i32| v.clamp(0, 255) as u8;
        for y in [0usize, 6] {
            let line = develop_422_line_unclipped(&raw, &shaded, &linear, y, width, |x| x);
            for pair in 0..width / 2 {
                let [x0, x1] = [2 * pair, 2 * pair + 1];
                let a = shaded.ycbcr(std::array::from_fn(|c| level(x0, y, c)));
                let b = shaded.ycbcr(std::array::from_fn(|c| level(x1, y, c)));
                assert_eq!(
                    line[4 * pair..4 * pair + 4],
                    [
                        byte(a[0]),
                        byte(b[0]),
                        byte((a[1] + b[1] + 1) >> 1),
                        byte((a[2] + b[2] + 1) >> 1)
                    ],
                    "line {y} pair {pair}"
                );
            }
        }
        // Without the stage the same unclipped table (at the profile's exposure in a round
        // table) is the plain path: the shading fields differ on the corner pixel.
        let plain = path(&stock());
        let unshaded = develop_422_line_unclipped(&raw, &plain, &linear, 0, width, |x| x);
        assert_ne!(
            unshaded,
            develop_422_line_unclipped(&raw, &shaded, &linear, 0, width, |x| x)
        );
    }

    /// The radial-table field applies the table over the exposure to the unclamped linear
    /// level and clips after the gain, exactly like the quadratic field.
    #[test]
    fn lens_shading_table_scales_the_linear_level_before_the_clip() {
        let (width, lines, pitch) = (24usize, 12usize, 64usize);
        let mut bytes = vec![0u8; pitch * lines];
        for chunk in bytes
            .chunks_mut(pitch)
            .take(lines)
            .flat_map(|row| row[..2 * width].as_chunks_mut::<2>().0.iter_mut())
        {
            chunk.copy_from_slice(&11000u16.to_le_bytes());
        }
        let raw =
            xtrans::Raw::new(&bytes, pitch, width, lines, (0, 0), xtrans::Cfa::XTrans).unwrap();
        let linear = linear_levels_unclipped(&xtrans::Response::xt5(1.0));
        // A flat table of 1.0: the field is 1.0 everywhere, the stage's gain is E = 0.59.
        let field = Shading {
            c: TEST_CALIBRATION.shading.unwrap(),
            half: [width as f64 / 2.0, lines as f64 / 2.0],
            exposure: TEST_CALIBRATION.exposure(),
            table: Some([1.0; RADIAL_SHADING_NODES]),
        };
        let shaded = path(&stock()).with_shading(field);
        assert_eq!(field.at(0, 0), 1.0);
        assert_eq!(field.at(12, 6), 1.0);
        // Green lin_raw 21282.1 * 1.0 * 0.59 = 12556.4 -> 12556 (no clip); a table that
        // clipped before the gain would cap at 16383.
        let level = |c: usize| -> u16 {
            (linear[c][11000] * field.gain(0, 0))
                .round()
                .clamp(0., f64::from(FULL)) as u16
        };
        assert_eq!(level(1), 12557);
        let byte = |v: i32| v.clamp(0, 255) as u8;
        for y in [0usize, 6] {
            let line = develop_422_line_unclipped(&raw, &shaded, &linear, y, width, |x| x);
            for pair in 0..width / 2 {
                let a = shaded.ycbcr(std::array::from_fn(&level));
                let b = shaded.ycbcr(std::array::from_fn(&level));
                assert_eq!(
                    line[4 * pair..4 * pair + 4],
                    [
                        byte(a[0]),
                        byte(b[0]),
                        byte((a[1] + b[1] + 1) >> 1),
                        byte((a[2] + b[2] + 1) >> 1)
                    ],
                    "line {y} pair {pair}"
                );
            }
        }
        // The same frame with a quadratic field differs at the corner (field 1.3311).
        let fallback = path(&stock()).with_shading(Shading::quadratic(
            TEST_CALIBRATION.shading.unwrap(),
            width,
            lines,
            TEST_CALIBRATION.exposure(),
        ));
        assert_ne!(
            develop_422_line_unclipped(&raw, &shaded, &linear, 0, width, |x| x),
            develop_422_line_unclipped(&raw, &fallback, &linear, 0, width, |x| x)
        );
    }

    #[test]
    fn first_set_table_selection_and_fallback() {
        let to_rgb = [[1024, 0, 1436], [1024, -352, -731], [1024, 1815, 0]];
        let to_ycbcr = BT601;
        let bytes = table_bytes(false);
        let decoded = FilmLut::from_table_bytes(&bytes, to_rgb, to_ycbcr).expect("table bytes");
        let mem = FilmLutMemory::new();
        write_matrix_words(&mem, LUT_TO_RGB, to_rgb);
        write_matrix_words(&mem, LUT_TO_YCBCR, to_ycbcr);
        write_8bank_lut(&mem, false);
        mem.write(FILM_LUT_BASE + LUT_BUFFER_SELECT, 4, 1);
        let from_words = FilmLut::from_words(|o| mem.word(o)).expect("words table");
        assert_eq!(decoded, from_words);
        let mut words = BTreeMap::new();
        set_matrix(&mut words, FIRST_TABLE_TO_RGB, to_rgb);
        set_matrix(&mut words, FIRST_TABLE_TO_YCBCR, to_ycbcr);

        // Disabled and pointer 0 select no table even when bytes are available.
        let mut disabled = words.clone();
        disabled.insert(FIRST_TABLE_PTR_LO, 0x1234);
        disabled.insert(FIRST_TABLE_ENABLE, 0);
        let disabled_get = |o: u64| disabled.get(&o).copied().unwrap_or(0);
        assert!(first_set_lut(disabled_get, |_, _| Some(bytes.clone())).is_none());
        let mut no_ptr = words.clone();
        no_ptr.insert(FIRST_TABLE_ENABLE, 1);
        no_ptr.insert(FIRST_TABLE_SECOND_ENABLE, 1);
        let no_ptr_get = |o: u64| no_ptr.get(&o).copied().unwrap_or(0);
        assert!(first_set_lut(no_ptr_get, |_, _| Some(bytes.clone())).is_none());

        // Enabled pointer (type 2) reads the table and uses the 0x6004/0x601c matrices.
        let ptr = TABLE_PTR_BASE + 2 * TABLE_STRIDE;
        words.insert(FIRST_TABLE_ENABLE, 1);
        words.insert(FIRST_TABLE_SECOND_ENABLE, 1);
        words.insert(FIRST_TABLE_PTR_LO, ptr as u32);
        words.insert(FIRST_TABLE_PTR_HI, (ptr >> 32) as u32);
        let get = |o: u64| words.get(&o).copied().unwrap_or(0);
        let selected = first_set_lut(get, |address, size| {
            assert_eq!((address, size), (ptr, TABLE_DATA_SIZE));
            Some(bytes.clone())
        })
        .expect("enabled table");
        assert_eq!(selected, decoded);

        // A failed pointer read falls back to the firmware table 0x1d1dd88 + type*0xb640.
        let firmware = FIRMWARE_TABLE_BASE + 2 * TABLE_STRIDE;
        let fallback = first_set_lut(get, |address, size| {
            (address == firmware && size == TABLE_DATA_SIZE).then(|| bytes.clone())
        })
        .expect("firmware fallback");
        assert_eq!(fallback, decoded);
        // All-zero bytes at the pointer also fall back.
        let fallback = first_set_lut(get, |address, size| {
            if address == ptr && size == TABLE_DATA_SIZE {
                Some(vec![0u8; TABLE_DATA_SIZE])
            } else {
                (address == firmware).then(|| bytes.clone())
            }
        })
        .expect("zero pointer table fallback");
        assert_eq!(fallback, decoded);
        assert!(first_set_lut(get, |_, _| None).is_none());
    }

    #[test]
    fn bilinear_develop_is_opt_in_and_matches_the_nearest_law_on_a_flat_patch() {
        let (width, lines, pitch) = (24, 12, 64);
        let flat = [200u8, 100, 30].repeat(width);
        let mut bytes = vec![0u8; pitch * lines];
        for y in 0..lines {
            xtrans::mosaic_line(&flat, y, &mut bytes[y * pitch..y * pitch + 2 * width]);
        }
        let raw =
            xtrans::Raw::new(&bytes, pitch, width, lines, (0, 0), xtrans::Cfa::XTrans).unwrap();
        let levels = linear_levels(&xtrans::Response::NEUTRAL);
        let plain = path(&stock());
        let bilinear = plain.clone().with_bilinear();
        assert!(!plain.bilinear);
        assert!(bilinear.bilinear);
        assert!(plain.is_declared());
        assert!(!bilinear.is_declared());
        assert!(bilinear.describe().contains("bilinear demosaic"));
        assert!(!plain.describe().contains("bilinear"));
        // A flat colour interpolates to itself exactly: both samplers agree.
        assert_eq!(
            develop_422_line(&raw, &plain, &levels, 5, 8, |x| x),
            develop_422_line(&raw, &bilinear, &levels, 5, 8, |x| x)
        );
    }

    #[test]
    fn bilinear_develop_mixes_the_same_colour_sites_across_a_vertical_edge() {
        let (width, lines, pitch) = (24, 12, 64);
        let (left, right) = ([200u8, 100, 30], [20u8, 240, 110]);
        let mut picture = vec![0u8; 3 * width];
        for x in 0..width {
            let colour = if x < 12 { left } else { right };
            picture[3 * x..3 * x + 3].copy_from_slice(&colour);
        }
        let mut bytes = vec![0u8; pitch * lines];
        for y in 0..lines {
            xtrans::mosaic_line(&picture, y, &mut bytes[y * pitch..y * pitch + 2 * width]);
        }
        let raw =
            xtrans::Raw::new(&bytes, pitch, width, lines, (0, 0), xtrans::Cfa::XTrans).unwrap();
        let levels = linear_levels(&xtrans::Response::NEUTRAL);
        let plain = path(&stock());
        let bilinear = plain.clone().with_bilinear();
        let nearest = develop_422_line(&raw, &plain, &levels, 5, 16, |x| x);
        let sampled = develop_422_line(&raw, &bilinear, &levels, 5, 16, |x| x);

        // Pixels 10..13 straddle the edge at 12; the frames away from it (pixels 0..9 and
        // 14..15) develop to their own colour through both samplers.
        assert_eq!(nearest[0..4], sampled[0..4], "left frame");
        assert_eq!(nearest[28..32], sampled[28..32], "right frame");
        assert_ne!(nearest[20..28], sampled[20..28], "the edge pairs mix");

        // The bilinear line is exactly the colour path of the weighted linear levels of the
        // stencil's same-colour sites.
        let byte = |v: i32| v.clamp(0, 255) as u8;
        let linear = |x: usize, c: usize| -> u16 {
            let sum: f64 = xtrans::bilinear_stencil((0, 0), x, 5, c)
                .iter()
                .map(|&(dy, dx, w)| {
                    let sample = raw.sample_at((x as i64 + dx) as usize, (5i64 + dy) as usize);
                    w * f64::from(levels[c][usize::from(sample)])
                })
                .sum();
            sum.round().clamp(0., f64::from(FULL)) as u16
        };
        let expected: Vec<u8> = (0..8)
            .flat_map(|pair| {
                let [a, b] =
                    [0, 1].map(|i| plain.ycbcr(std::array::from_fn(|c| linear(2 * pair + i, c))));
                [
                    byte(a[0]),
                    byte(b[0]),
                    byte((a[1] + b[1] + 1) >> 1),
                    byte((a[2] + b[2] + 1) >> 1),
                ]
            })
            .collect();
        assert_eq!(sampled, expected);
        assert!(sampled.iter().any(|v| *v != 0));
    }

    /// The 62 words of the film-1/4 develop pass (`0xffd0b500..0xffd0b5f4`, offsets from
    /// `0xffd02000`), as the develop run reads them: enable A 1, enable B 1, M1/M2 BT.601, M3,
    /// curve A (list id 12) and curve B (id 13).
    const GROUP13_FILM1: [u32; 62] = [
        0x00000001, 0x00000400, 0x0000059c, 0x1ea00400, 0x00001d25, 0x07170400, 0x00000000,
        0x02590132, 0x00000075, 0x1ead1f53, 0x00000200, 0x1e530200, 0x00001fad, 0x45577665,
        0x00000033, 0x000e0000, 0x0025000f, 0x00d3005a, 0x0275019c, 0x04f4036b, 0x0c2b07dc,
        0x17f6120d, 0x28891f5c, 0x2d372ad2, 0x32362fb6, 0x378834d2, 0x3a4638e4, 0x3c643bb0,
        0x3dd33d1c, 0x3f483e8a, 0x00003fff, 0x00000000, 0x00000000, 0x00003fff, 0x1e680598,
        0x00000000, 0x04000000, 0x00000000, 0x1fd40000, 0x0000042c, 0x76665433, 0x00000066,
        0x04e00000, 0x086a06c4, 0x0b4c0a10, 0x0ea10c6a, 0x11bf103f, 0x16e214ae, 0x1cc918de,
        0x22601fb9, 0x274524ff, 0x2b6d2959, 0x2f102d4d, 0x3591329c, 0x39c2385f, 0x3c583b13,
        0x3ed43d9c, 0x00003fff, 0x00000000, 0x00000000, 0x00003fff, 0x00000001,
    ];

    /// A word map holding the film-1 group 13 words at `0xffd02000` offsets `0x9500..0x95f4`.
    fn group13_words() -> BTreeMap<u64, u32> {
        GROUP13_FILM1
            .iter()
            .enumerate()
            .map(|(i, value)| (GROUP13_ENABLE_A + 4 * i as u64, *value))
            .collect()
    }

    #[test]
    fn chroma_ratio_refines_a_colour_ratio_against_the_bilinear_luma() {
        // The law itself: the luma is kept, the colour ratio is the window's.
        let bilinear = [300.0, 200.0, 100.0];
        let window = [320.0, 210.0, 120.0];
        let luma = |rgb: [f64; 3]| (rgb[0] + 2.0 * rgb[1] + rgb[2]) / 4.0;
        let out = chroma_ratio(bilinear, window);
        assert!((luma(out) - luma(bilinear)).abs() < 1e-9, "luma kept");
        for c in 0..3 {
            assert!(
                (out[c] - luma(bilinear) * window[c] / luma(window)).abs() < 1e-9,
                "channel {c}"
            );
        }
        assert!(out[0] > out[2], "the window's warm ratio is kept");
        // A neutral window is neutral at the bilinear luma.
        let neutral = chroma_ratio([300.0, 200.0, 100.0], [150.0, 150.0, 150.0]);
        assert_eq!(neutral, [200.0, 200.0, 200.0]);
        // A black window keeps the bilinear channels (no division by zero).
        assert_eq!(chroma_ratio(bilinear, [0.0; 3]), bilinear);
        // Only the lower clamp is the law's: a red window at the bilinear luma of 16383 is
        // 16383 * 16383 / 12287.25 = 21844 in both red and green, 0 in blue; the upper FULL
        // clip happens after the shading/exposure gain (a pre-gain clamp capped the curve top).
        let bright = chroma_ratio([16383.0, 16383.0, 16383.0], [16383.0, 16383.0, 0.0]);
        assert_eq!(bright, [21844.0, 21844.0, 0.0]);

        // Opt-in: the plain and the bilinear path are untouched.
        let plain = path(&stock());
        assert!(!plain.chroma_ratio);
        assert!(plain.is_declared());
        let bilinear = plain.clone().with_bilinear();
        let refined = bilinear.clone().with_chroma_ratio();
        assert!(refined.chroma_ratio && refined.bilinear);
        assert!(!bilinear.describe().contains("colour-ratio"));
        assert!(
            refined
                .describe()
                .contains("colour-ratio chroma (radius 4)")
        );
        assert!(!refined.is_declared());
    }

    #[test]
    fn chroma_ratio_develop_smooths_the_colour_of_a_red_boarder_and_keeps_its_luma() {
        // A 24 x 12 RAW: green everywhere except a red block in the middle of the frame.
        let (width, lines, pitch) = (24usize, 12usize, 64usize);
        let picture: Vec<u8> = (0..width)
            .flat_map(|x| {
                if (8..16).contains(&x) {
                    [220u8, 40, 30]
                } else {
                    [90u8, 120, 60]
                }
            })
            .collect();
        let mut bytes = vec![0u8; pitch * lines];
        for y in 0..lines {
            xtrans::mosaic_line(&picture, y, &mut bytes[y * pitch..y * pitch + 2 * width]);
        }
        let raw =
            xtrans::Raw::new(&bytes, pitch, width, lines, (0, 0), xtrans::Cfa::XTrans).unwrap();
        let levels = linear_levels(&xtrans::Response::NEUTRAL);
        let plain = path(&stock());
        let bilinear = plain.clone().with_bilinear();
        let refined = bilinear.clone().with_chroma_ratio();
        let base = develop_422_line(&raw, &bilinear, &levels, 5, 16, |x| x);
        let ratio = develop_422_line(&raw, &refined, &levels, 5, 16, |x| x);
        // The step's chroma is smoothed: the pairs inside the block and just outside it move.
        assert_ne!(
            base, ratio,
            "the colour ratio is smoothed across the block edge"
        );

        // The expected line: the colour path of the ratio-refined linear channels.
        let byte = |v: i32| v.clamp(0, 255) as u8;
        let value = |c: usize, sample: u16| f64::from(levels[c][usize::from(sample)]);
        let expected: Vec<u8> = (0..8)
            .flat_map(|pair| {
                let [a, b] = [0, 1].map(|i| {
                    let x = 2 * pair + i;
                    let bilinear = raw.sites_bilinear(x, 5, value);
                    let window = raw.sites_window(x, 5, CHROMA_RATIO_RADIUS, value);
                    let rgb: [u16; 3] = chroma_ratio(bilinear, window).map(|v| v.round() as u16);
                    plain.ycbcr(rgb)
                });
                [
                    byte(a[0]),
                    byte(b[0]),
                    byte((a[1] + b[1] + 1) >> 1),
                    byte((a[2] + b[2] + 1) >> 1),
                ]
            })
            .collect();
        assert_eq!(ratio, expected);
        // The default path (nearest) ignores the option.
        let nearest = develop_422_line(
            &raw,
            &plain.clone().with_chroma_ratio(),
            &levels,
            5,
            16,
            |x| x,
        );
        assert_eq!(
            nearest,
            develop_422_line(&raw, &plain, &levels, 5, 16, |x| x)
        );
    }

    /// The group-4 luma-filter words of the film-12 (ACROS) develop pass: the header
    /// `0xffd07100` (bit 8 set) and the 8 kernel words `0xffd07214..0xffd07230`, offsets from
    /// `0xffd02000`.
    const ACROS_LUMA_KERNEL: [u32; 8] = [
        0x0094_0298,
        0x0799_0021,
        0x0010_07e9,
        0x000c_0037,
        0x0005_07f7,
        0x07fc_07ed,
        0x07fe_0003,
        0x0000_0001,
    ];

    fn acros_luma_words() -> BTreeMap<u64, u32> {
        let mut words = BTreeMap::from([(LUMA_FILTER_ENABLE, 0x3011_5115)]);
        for (i, value) in ACROS_LUMA_KERNEL.iter().enumerate() {
            words.insert(LUMA_FILTER_KERNEL + 4 * i as u64, *value);
        }
        words
    }

    #[test]
    fn luma_filter_decodes_the_acros_kernel() {
        let words = acros_luma_words();
        let get = |o: u64| words.get(&o).copied().unwrap_or(0);
        let filter = LumaFilter::from_words(get).expect("enable bit 8 is set");
        assert_eq!(
            filter.taps,
            [
                664, 148, 33, -103, -23, 16, 55, 12, -9, 5, -19, -4, 3, -2, 1
            ]
        );
        assert_eq!(filter.sum(), 1024);
        // The 9 x 9 kernel is the octant symmetry of the 15 taps.
        for dy in -4..=4i32 {
            for dx in -4..=4i32 {
                let key = (dy.abs().min(dx.abs()), dy.abs().max(dx.abs()));
                let index = LUMA_OCTANT.iter().position(|o| *o == key).unwrap();
                assert_eq!(
                    filter.kernel[((dy + 4) * 9 + dx + 4) as usize],
                    filter.taps[index],
                    "offset ({dy}, {dx})"
                );
            }
        }
        // Opt-in: an unrequested path and the declared law are untouched.
        let plain = path(&stock());
        assert!(plain.luma_filter.is_none());
        assert!(plain.is_declared());
        assert!(!plain.describe().contains("luma filter"));
        let wired = path(&stock()).with_luma_filter(get);
        assert!(wired.luma_filter.is_some());
        assert!(!wired.is_declared());
        assert!(
            wired
                .describe()
                .contains("9x9 luma filter (kernel sum 1024)")
        );
    }

    #[test]
    fn luma_filter_is_off_when_the_enable_is_clear_or_the_kernel_is_the_identity() {
        // The colour films' group-4 header (0x30111415 film-1/4, 0x30115415 film-9/11) has
        // bit 8 clear: no stage, even though the kernel word holds the identity 0x3ff.
        for header in [0x3011_1415u32, 0x3011_5415] {
            let mut words = acros_luma_words();
            words.insert(LUMA_FILTER_ENABLE, header);
            let get = |o: u64| words.get(&o).copied().unwrap_or(0);
            assert!(LumaFilter::from_words(get).is_none(), "{header:#x}");
        }
        // The identity kernel (0x3ff, 0, ..) with the enable set is inert too.
        let mut words = acros_luma_words();
        for i in 0..8u64 {
            words.insert(LUMA_FILTER_KERNEL + 4 * i, 0);
        }
        words.insert(LUMA_FILTER_KERNEL, 0x3ff);
        let get = |o: u64| words.get(&o).copied().unwrap_or(0);
        assert!(LumaFilter::from_words(get).is_none());
        // An all-zero block (no run programs it) and a zero kernel are inert.
        assert!(LumaFilter::from_words(|_| 0).is_none());
        let mut zero = BTreeMap::new();
        zero.insert(LUMA_FILTER_ENABLE, 0x3011_5115);
        let get = |o: u64| zero.get(&o).copied().unwrap_or(0);
        assert!(LumaFilter::from_words(get).is_none());
        let off = path(&stock()).with_luma_filter(|_| 0);
        assert!(off.luma_filter.is_none());
        assert!(off.is_declared());
    }

    #[test]
    fn luma_filter_matches_the_worked_convolution() {
        let words = acros_luma_words();
        let get = |o: u64| words.get(&o).copied().unwrap_or(0);
        let filter = LumaFilter::from_words(get).unwrap();
        // A 9 x 9 plane at 100 with the centre pixel at 200: every pixel is
        // (100 * 1024 + 100 * tap + 420) >> 10 for the tap of its offset from the centre.
        let (width, height) = (9usize, 9usize);
        let mut plane = vec![100u8; width * height];
        plane[4 * width + 4] = 200;
        let expect = |tap: i32| ((100 * 1024 + 100 * tap + 420) >> 10) as u8;
        for (x, y, tap) in [
            (4usize, 4usize, 664i32),
            (5, 4, 148),
            (4, 5, 148),
            (6, 6, 16),
            (7, 4, 55),
            (0, 4, -19),
            (0, 0, 1),
        ] {
            assert_eq!(
                filter.at(&plane, width, height, x, y),
                expect(tap),
                "({x}, {y})"
            );
        }
        assert_eq!(filter.at(&plane, width, height, 4, 4), 165);
        assert_eq!(filter.at(&plane, width, height, 0, 4), 98);
        // plane() applies the same law at every pixel.
        let filtered = filter.plane(&plane, width, height);
        for y in 0..height {
            for x in 0..width {
                assert_eq!(
                    filtered[y * width + x],
                    filter.at(&plane, width, height, x, y)
                );
            }
        }
        // Edges replicate: a flat plane is unchanged at the border as in the interior (the
        // kernel sums to 1024), and black and white stay in range.
        let flat = vec![100u8; 25];
        assert!(filter.plane(&flat, 5, 5).iter().all(|v| *v == 100));
        assert_eq!(filter.at(&[0u8; 25], 5, 5, 0, 0), 0);
        assert_eq!(filter.at(&[255u8; 25], 5, 5, 4, 4), 255);
    }

    #[test]
    fn group13_decodes_the_film1_develop_vector() {
        let words = group13_words();
        let get = |o: u64| words.get(&o).copied().unwrap_or(0);
        let group = Group13::from_words(get, PairLaw::Own).expect("enable A is set");
        assert!(group.enable_a && group.enable_b);
        assert!(group.enabled());
        assert_eq!(
            group.to_rgb,
            [[1024, 0, 1436], [1024, -352, -731], [1024, 1815, 0]]
        );
        assert_eq!(group.to_ycbcr, BT601);
        assert_eq!(
            group.matrix,
            [[1432, -408, 0], [0, 1024, 0], [0, -44, 1068]]
        );
        assert_eq!(group.curve_a.as_deref().map(|c| c.len()), Some(0x4000));
        assert_eq!(group.curve_b.as_deref().map(|c| c.len()), Some(0x4000));
        // Curve A (id 12, ~gamma 2.2) and curve B (id 13, the PROVIA widths).
        let (a, b) = (
            group.curve_a.as_ref().unwrap(),
            group.curve_b.as_ref().unwrap(),
        );
        assert_eq!(
            [0usize, 64, 1024, 4096, 8192, 12288, 16320].map(|i| i32::from(a[i])),
            [0, 2, 37, 774, 3566, 8699, 16245]
        );
        assert_eq!(
            [0usize, 64, 1024, 4096, 8192, 12288, 16320].map(|i| i32::from(b[i])),
            [0, 804, 4543, 8800, 12048, 14431, 16355]
        );
        // Opt-in: an unrequested path and the declared law are untouched.
        let plain = path(&stock());
        assert!(plain.group13.is_none());
        assert!(!plain.describe().contains("group 13"));
        let wired = path(&stock()).with_group13(get);
        let group = wired.group13.as_ref().expect("decoded stage");
        assert_eq!(group.pair, PairLaw::SharedAverage);
        assert!(wired.describe().contains("group 13 wrapper (enable A true"));
    }

    #[test]
    fn group13_is_off_when_enable_a_is_clear_or_the_words_are_zero() {
        // All-zero words (the film-9/11/12 develop passes): no stage, declared law kept.
        let empty = path(&BTreeMap::new()).with_group13(|_| 0);
        assert!(empty.group13.is_none());
        assert!(empty.is_declared());
        // The film-1 vector with enable A cleared is the same inert state.
        let mut words = group13_words();
        words.insert(GROUP13_ENABLE_A, 0);
        let get = |o: u64| words.get(&o).copied().unwrap_or(0);
        let off = path(&stock()).with_group13(get);
        assert!(off.group13.is_none());
        assert!(off.is_declared());
        // Enable A set: the stage is live and the path is no longer the declared law.
        let on = path(&stock()).with_group13(|o| group13_words().get(&o).copied().unwrap_or(0));
        assert!(on.group13.is_some());
        assert!(!on.is_declared());
    }

    #[test]
    fn group13_law_matches_the_decoded_samples() {
        let words = group13_words();
        let get = |o: u64| words.get(&o).copied().unwrap_or(0);
        let group = Group13::from_words(get, PairLaw::Own).unwrap();
        // Reference values from an offline replica of the decoded law;
        // neutral grey stays neutral, the toe darkens.
        let samples: [([i32; 3], [i32; 3], [i32; 3]); 7] = [
            ([128, 128, 128], [129, 128, 128], [56, 128, 128]),
            ([40, 128, 128], [35, 128, 128], [4, 128, 128]),
            ([200, 128, 128], [201, 128, 128], [149, 128, 128]),
            ([100, 160, 90], [87, 169, 66], [37, 158, 102]),
            ([180, 80, 200], [172, 83, 187], [122, 74, 223]),
            ([16, 128, 128], [8, 128, 128], [1, 128, 128]),
            ([240, 140, 120], [238, 138, 118], [219, 149, 108]),
        ];
        for (input, both, _no_b) in samples {
            assert_eq!(group.apply(input), both, "A->M3->B at {input:?}");
        }
        // Enable B clear (the film-12 PostYC vector): curve B is skipped.
        let mut words = group13_words();
        words.insert(GROUP13_ENABLE_B, 0);
        let get = |o: u64| words.get(&o).copied().unwrap_or(0);
        let group = Group13::from_words(get, PairLaw::Own).unwrap();
        assert!(!group.enable_b && group.curve_b.is_none());
        for (input, _, no_b) in samples {
            assert_eq!(group.apply(input), no_b, "A->M3 at {input:?}");
        }
    }

    #[test]
    fn group13_identity_curves_and_matrices_leave_the_pixel_unchanged() {
        // Enable A with the identity M3 and both point lists zero: the curves fall back to
        // the identity, and M1/M2 are the BT.601 pair, so the law is a round trip.
        let mut words = BTreeMap::new();
        words.insert(GROUP13_ENABLE_A, 1);
        words.insert(GROUP13_ENABLE_B, 1);
        set_matrix(
            &mut words,
            GROUP13_TO_RGB,
            [[1024, 0, 1436], [1024, -352, -731], [1024, 1815, 0]],
        );
        set_matrix(&mut words, GROUP13_TO_YCBCR, BT601);
        set_matrix(
            &mut words,
            GROUP13_MATRIX,
            [[0x400, 0, 0], [0, 0x400, 0], [0, 0, 0x400]],
        );
        let get = |o: u64| words.get(&o).copied().unwrap_or(0);
        let group = Group13::from_words(get, PairLaw::Own).unwrap();
        assert!(group.curve_a.is_none() && group.curve_b.is_none());
        for input in [
            [128, 128, 128],
            [40, 128, 128],
            [200, 128, 128],
            [100, 160, 90],
        ] {
            let out = group.apply(input);
            for c in 0..3 {
                assert!(
                    (out[c] - input[c]).abs() <= 2,
                    "identity fallback at {input:?}: {out:?}"
                );
            }
        }
    }

    #[test]
    fn group13_pair_law_packs_the_two_pixels_as_documented() {
        // A vertical edge in the middle of a pixel pair: the pair's two pixels carry
        // different chroma through the colour path.
        let (width, lines, pitch) = (24, 12, 64);
        let mut picture = vec![0u8; 3 * width];
        for x in 0..width {
            let colour = if x % 2 == 0 {
                [220u8, 90, 40]
            } else {
                [40u8, 80, 220]
            };
            picture[3 * x..3 * x + 3].copy_from_slice(&colour);
        }
        let mut bytes = vec![0u8; pitch * lines];
        for y in 0..lines {
            xtrans::mosaic_line(&picture, y, &mut bytes[y * pitch..y * pitch + 2 * width]);
        }
        let raw =
            xtrans::Raw::new(&bytes, pitch, width, lines, (0, 0), xtrans::Cfa::XTrans).unwrap();
        let levels = linear_levels(&xtrans::Response::NEUTRAL);
        let words = group13_words();
        let get = |o: u64| words.get(&o).copied().unwrap_or(0);
        let base = path(&stock()).with_group13(get);
        assert!(base.group13.is_some());
        let with = |pair: PairLaw| {
            let mut p = base.clone();
            p.group13.as_mut().unwrap().pair = pair;
            p
        };
        let own = develop_422_line(&raw, &with(PairLaw::Own), &levels, 5, 8, |x| x);
        let shared_avg =
            develop_422_line(&raw, &with(PairLaw::SharedAverage), &levels, 5, 8, |x| x);
        let shared_first =
            develop_422_line(&raw, &with(PairLaw::SharedFirst), &levels, 5, 8, |x| x);
        // The three variants differ on a pair whose pixels have different chroma.
        assert_ne!(own, shared_avg);
        assert_ne!(own, shared_first);

        // Recompute the pairs by hand from the colour path of each pixel.
        let group = base.group13.as_ref().unwrap();
        let byte = |v: i32| v.clamp(0, 255) as u8;
        let pixel = |x: usize| {
            let sites = raw.sites(x, 5);
            base.ycbcr(std::array::from_fn(|c| levels[c][usize::from(sites[c])]))
        };
        let (a, b) = (pixel(0), pixel(1));
        let shared = [(a[1] + b[1] + 1) >> 1, (a[2] + b[2] + 1) >> 1];
        // Own: both pixels enter the law with their own chroma, packed chroma averaged.
        let (ga, gb) = (group.apply(a), group.apply(b));
        assert_eq!(
            own[..4],
            [
                byte(ga[0]),
                byte(gb[0]),
                byte((ga[1] + gb[1] + 1) >> 1),
                byte((ga[2] + gb[2] + 1) >> 1)
            ]
        );
        // Shared: the pair's averaged chroma feeds both pixels; the first variant keeps the
        // average chroma, the second the first pixel's.
        let (sa, sb) = (
            group.apply([a[0], shared[0], shared[1]]),
            group.apply([b[0], shared[0], shared[1]]),
        );
        assert_eq!(
            shared_avg[..4],
            [
                byte(sa[0]),
                byte(sb[0]),
                byte((sa[1] + sb[1] + 1) >> 1),
                byte((sa[2] + sb[2] + 1) >> 1)
            ]
        );
        assert_eq!(
            shared_first[..4],
            [byte(sa[0]), byte(sb[0]), byte(sa[1]), byte(sa[2])]
        );
    }

    /// The traced extra-colour bank-0 words of one develop pass (`s44a-04-states.json`, runs 4 /
    /// 8 / 12): the group-4 header and the bank 0 slots, offsets from 0xffd02000.
    fn extra_colour_words(header: u32, bank: [u32; 14]) -> std::collections::BTreeMap<u64, u32> {
        let mut words = std::collections::BTreeMap::new();
        words.insert(0x5100u64, header);
        for (i, value) in bank.into_iter().enumerate() {
            words.insert(0x5300 + 4 * i as u64, value);
        }
        words
    }

    /// Film-9 NOSTALGIC Neg (run 4/6, header 0x30115415 = mode 0, bit 14 set).
    fn extra_colour_film9() -> std::collections::BTreeMap<u64, u32> {
        extra_colour_words(
            0x3011_5415,
            [
                0x079b_01f6,
                0x01f6_0065,
                0x00b5_0112,
                0x0000_01a0,
                0x0e25_0000,
                0x0000_0ef5,
                0x0100_0100,
                0x000e_00df,
                0x00c8_2800,
                0,
                0,
                0x0100_0100,
                0x0000_0100,
                0x0064_001e,
            ],
        )
    }

    /// Film-11 ETERNA BLEACH BYPASS (run 8/10, header 0x32115415 = mode 2, bit 14 set).
    fn extra_colour_film11() -> std::collections::BTreeMap<u64, u32> {
        extra_colour_words(
            0x3211_5415,
            [
                0x06b0_0183,
                0x0183_0150,
                0x006c_006c,
                0x0000_0020,
                0,
                0,
                0x0100_0100,
                0x0100_0100,
                0x00c8_9664,
                0x0c04_0000,
                0,
                0x013f_0100,
                0,
                0x0050_0010,
            ],
        )
    }

    /// Film-12 ACROS (run 12, header 0x30115115 = mode 0, bit 14 set).
    fn extra_colour_film12() -> std::collections::BTreeMap<u64, u32> {
        extra_colour_words(
            0x3011_5115,
            [
                0x0000_0080,
                0x0080_0000,
                0x03ff_01ff,
                0x0000_0100,
                0x0000_0b83,
                0x0572_0000,
                0x0000_0100,
                0x0b93_0000,
                0x00d0_9639,
                0,
                0,
                0x0100_0100,
                0x0000_0100,
                0x00b9_0040,
            ],
        )
    }

    fn extra_colour_of(words: &std::collections::BTreeMap<u64, u32>) -> Option<ExtraColour> {
        let word = |offset: u64| words.get(&offset).copied().unwrap_or(0);
        path(words).with_extra_colour(word).extra_colour
    }

    /// The traced bank-0 words decode to the X100VI factory presets, and a header with bit 14
    /// clear (film-1/4, `0x30111415`), a zero amplitude or the 128-identity leaves the stage
    /// off.
    #[test]
    fn the_extra_colour_words_decode_to_the_traced_presets() {
        // The run's log line names the stage and its decoded shape.
        let film9_words = extra_colour_film9();
        let film9_word = |offset: u64| film9_words.get(&offset).copied().unwrap_or(0);
        let line = path(&film9_words).with_extra_colour(film9_word).describe();
        assert!(
            line.contains(
                "extra colour bank 0 (mode 0, axis 101.4 deg, widths 181/274, amplitude -96/256"
            ),
            "{line}"
        );
        let film9 = extra_colour_of(&extra_colour_film9()).expect("film-9 enables the stage");
        assert_eq!(film9.mode, 0);
        assert_eq!(film9.matrix, [502, -101, 101, 502]);
        assert_eq!(film9.window, [181, 274]);
        assert_eq!(film9.amplitude, -96);
        assert_eq!(film9.knots_a, [0, 40, 200]);
        assert_eq!(film9.slope_a, [0, -475, -267, 0]);
        assert_eq!(film9.gain_a, [256, 256, 223, 14]);
        assert_eq!(film9.knots_b, [30, 100]);
        assert_eq!(film9.slope_b, [0, 0, 0]);
        assert_eq!(film9.gain_b, [256, 256, 256]);
        assert!((film9.axis - 101.38).abs() < 0.01, "axis {}", film9.axis);

        let film11 = extra_colour_of(&extra_colour_film11()).expect("film-11 enables the stage");
        assert_eq!(film11.mode, 2);
        assert_eq!(film11.matrix, [387, -336, 336, 387]);
        assert_eq!(film11.window, [108, 108]);
        assert_eq!(film11.amplitude, 32);
        assert_eq!(film11.knots_a, [100, 150, 200]);
        assert_eq!(film11.slope_a, [0, 0, 0, 0]);
        assert_eq!(film11.gain_a, [256, 256, 256, 256]);
        assert_eq!(film11.knots_b, [16, 80]);
        assert_eq!(film11.slope_b, [0, -1020, 0]);
        assert_eq!(film11.gain_b, [256, 319, 0]);
        assert!((film11.axis - 130.97).abs() < 0.02, "axis {}", film11.axis);

        // Film-12 ACROS carries the 128-identity matrix with bit 14 set: inert (its chroma is
        // zero everywhere too, so the law could not move it). Perturbing one matrix field shows
        // the rest of its bank-0 decode.
        let mut film12_words = extra_colour_film12();
        assert!(
            extra_colour_of(&film12_words).is_none(),
            "128-identity is inert"
        );
        film12_words.insert(0x5300u64, 0x01f6_0080);
        let film12 = extra_colour_of(&film12_words).expect("perturbed matrix decodes");
        assert_eq!(film12.mode, 0);
        assert_eq!(film12.matrix, [128, 502, 0, 128]);
        assert_eq!(film12.window, [1023, 511]);
        assert_eq!(film12.amplitude, -256);
        assert_eq!(film12.knots_a, [57, 150, 208]);
        assert_eq!(film12.slope_a, [-1149, 0, 0, 1394]);
        assert_eq!(film12.gain_a, [256, 0, 0, -1133]);
        assert_eq!(film12.knots_b, [64, 185]);
        assert_eq!(film12.slope_b, [0, 0, 0]);
        assert_eq!(film12.gain_b, [256, 256, 256]);

        // Bit 14 clear: the film-1/4 header with the 128-identity bank.
        let mut film1 = extra_colour_film1_words();
        assert!(extra_colour_of(&film1).is_none(), "bit 14 clear is inert");
        let film1_word = |offset: u64| film1.get(&offset).copied().unwrap_or(0);
        assert!(path(&film1).with_extra_colour(film1_word).is_declared());
        // The same bank with the bit set is the 128-identity: still inert.
        film1.insert(0x5100u64, 0x3011_5415);
        assert!(extra_colour_of(&film1).is_none(), "128-identity is inert");
        // Amplitude v6 == 0 (0x530c low half zero): inert.
        let mut zero = extra_colour_film9();
        zero.insert(0x530cu64, 0);
        assert!(extra_colour_of(&zero).is_none(), "zero amplitude is inert");
        // An all-zero word set with bit 14 set: the zero matrix is inert too.
        let mut zero = extra_colour_film9();
        zero.insert(0x5300u64, 0);
        zero.insert(0x5304u64, 0);
        assert!(extra_colour_of(&zero).is_none(), "zero matrix is inert");
    }

    /// Film-1/4: header 0x30111415 (bit 14 clear), only the 128-identity in bank 0 and bank 1.
    fn extra_colour_film1_words() -> std::collections::BTreeMap<u64, u32> {
        let mut words = std::collections::BTreeMap::new();
        words.insert(0x5100u64, 0x3011_1415);
        words.insert(0x5300u64, 0x0000_0200);
        words.insert(0x5304u64, 0x0200_0000);
        words.insert(0x5338u64, 0x0000_0200);
        words.insert(0x533cu64, 0x0200_0000);
        // The identity chroma 2 x 2 the header bit 4 selects (so the path stays declared).
        words.insert(0x5234u64, 0x0000_0400);
        words.insert(0x5238u64, 0x0000_0400);
        words
    }

    /// The law on the traced film-9 preset: the window darkens the hue around 101.4 degrees,
    /// keeps the chroma direction and never touches the luma (dY = 0).
    #[test]
    fn the_extra_colour_law_is_chroma_only_and_windowed() {
        let film9 = extra_colour_of(&extra_colour_film9()).expect("stage on");
        // Exactly on the axis (101.38 degrees, chroma (cb, cr) = (-1, 6) is 99.5 degrees) the
        // window is open and the gain is below 1 (amplitude -96).
        let on = film9.apply([40, 128 - 1, 128 + 6]);
        assert_eq!(on[0], 40, "the luma is untouched");
        // (cb, cr) = (-1, 6): direction kept, magnitude shrinks (A(40) 0.708, B 1, w ~ 1).
        let (cb0, cr0) = (-1.0f64, 6.0f64);
        let gain = film9.gain(40, -1, 6);
        assert!(gain < 1.0 && gain > 0.5, "gain {gain}");
        assert_eq!(on[1], (cb0 * gain).round() as i32 + 128);
        assert_eq!(on[2], (cr0 * gain).round() as i32 + 128);

        // In the rotated (u, v) half-plane (`u = (502 * cr - 101 * cb) / 512 > 0`),
        // `(cb, cr) = (-10, 0)` has `u = +1010 / 512 > 0` and `(9, 4)` has `u = +1099 / 512 > 0`,
        // while `(10, 0)` has `u = -1010 / 512 <= 0` and stays at unity.
        assert!(film9.gain(0, -10, 0) < 1.0);
        assert_eq!(film9.gain(0, 10, 0), 1.0);
        assert_eq!(film9.apply([0, 128 + 10, 128]), [0, 138, 128]);
        let below = film9.gain(0, 9, 4);
        assert!(below < 1.0 && below > 0.5, "inside half-plane gain {below}");

        // Opposite the axis (279 degrees: (cb, cr) = (1, -6)) the window is closed: gain 1.
        let off = film9.apply([40, 128 + 1, 128 - 6]);
        assert_eq!(
            off,
            [40, 129, 122],
            "outside the window the pixel is unchanged"
        );
        assert_eq!(film9.gain(40, 1, -6), 1.0);

        // Neutral chroma never moves.
        assert_eq!(film9.apply([40, 128, 128]), [40, 128, 128]);

        // Band A is keyed on the output luma: at y = 0 the first knot 0 is already passed
        // (searchsorted right), so the band is 1: (256 - 475 * 0 / 256) / 256 = 1; at y = 39
        // it has fallen to (256 - 475 * 39 / 256) / 256, at y = 41 it is band 2.
        let a0 = ExtraColour::band(&film9.knots_a, &film9.slope_a, &film9.gain_a, 0.0);
        let a39 = ExtraColour::band(&film9.knots_a, &film9.slope_a, &film9.gain_a, 39.0);
        let a41 = ExtraColour::band(&film9.knots_a, &film9.slope_a, &film9.gain_a, 41.0);
        assert!((a0 - 1.0).abs() < 1e-12, "A(0) {a0}");
        assert!(
            (a39 - (256.0 - 475.0 * 39.0 / 256.0) / 256.0).abs() < 1e-12,
            "A(39) {a39}"
        );
        // band 2 (knots 0 and 40 passed): (223 - 267 * 41 / 256) / 256
        assert!(
            (a41 - (223.0 - 267.0 * 41.0 / 256.0) / 256.0).abs() < 1e-12,
            "A(41) {a41}"
        );

        // Band B is keyed on the chroma magnitude: |C| 6 is below the first knot 30 (gain 256,
        // slope 0 -> 1); the film-9 bands are unity everywhere.
        let b6 = ExtraColour::band(&film9.knots_b, &film9.slope_b, &film9.gain_b, 6.0);
        assert!((b6 - 1.0).abs() < 1e-12);

        // dY == 0 over a sweep of luma and chroma.
        for y in (0..=255).step_by(5) {
            for cb in (-40..=40).step_by(4) {
                for cr in (-40..=40).step_by(4) {
                    assert_eq!(film9.apply([y, 128 + cb, 128 + cr])[0], y);
                }
            }
        }
    }

    /// The colour path with the extra-colour stage changes the pixel's chroma only: the traced
    /// film-9 words on a stock path give the same luma and a smaller chroma near the axis, and
    /// the film-11 preset's group-B bands (gain 319 / slope -1020 above |C| 16) push a
    /// moderately saturated chroma up at a low luma.
    #[test]
    fn the_colour_path_applies_the_extra_colour_stage() {
        let film11 = extra_colour_of(&extra_colour_film11()).expect("stage on");
        // Film-11 (ETERNA BLEACH BYPASS): group-A is unity everywhere; group-B keys on
        // `t = width * |v| / u` (108 * |v| / u), unity for t <= 16, falling to 0 at t = 80.
        // At `(cb, cr) = (-13, 15)`, `u = (387*15 - 336*(-13))/512 = 19.87`, `v = 0.018`,
        // so `t ~ 0.1 < 16` -> B = 1.0 -> gain = 1 + 32 / 256 = 1.125.
        let gain = film11.gain(120, -13, 15);
        assert!((gain - 1.125).abs() < 1e-12, "on-axis gain {gain}");
        let out = film11.apply([120, 128 - 13, 128 + 15]);
        assert_eq!(out[0], 120);
        assert_eq!(out[1], -((13.0f64 * gain).round() as i32) + 128);
        assert_eq!(out[2], (15.0f64 * gain).round() as i32 + 128);
        // Farther off the axis (`u > 0`, `t >= 80`): B = 0 -> unity gain.
        assert_eq!(film11.gain(120, 10, 10), 1.0);
    }

    #[test]
    fn tone_wb_gains_parses_the_rifp_words() {
        let get =
            |words: &BTreeMap<u64, u32>| tone_wb_gains(|o| words.get(&o).copied().unwrap_or(0));
        // Absent, partial, or neutral 0x3fff fill returns None.
        assert_eq!(get(&BTreeMap::new()), None);
        assert_eq!(get(&BTreeMap::from([(0x4088, 0x11b2_2816)])), None);
        assert_eq!(
            get(&BTreeMap::from([(0x4088, 0x11b2_0000), (0x408c, 0x2068)])),
            None
        );
        assert_eq!(
            get(&BTreeMap::from([(0x4088, 0x3fff_3fff), (0x408c, 0x3fff)])),
            None
        );
        // Traced X-T50 1.32 DSCF0801.RAF words: R=10262 (0x2816), G=4530 (0x11b2), B=8296 (0x2068).
        let traced = BTreeMap::from([(0x4088, 0x11b2_2816), (0x408c, 0x0000_2068)]);
        assert_eq!(get(&traced), Some([10262, 4530, 8296]));
        // Upper 2 bits of each 16-bit half are masked out (14-bit fields).
        let masked = BTreeMap::from([(0x4088, 0xd1b2_e816), (0x408c, 0xffff_e068)]);
        assert_eq!(get(&masked), Some([10262, 4530, 8296]));
        // linear_levels_tone_wb clamps below BLACK to 0 and scales linearly by Q12 gain.
        let levels = linear_levels_tone_wb([10262, 4530, 8296]);
        assert_eq!(levels[0][0], 0.0);
        assert_eq!(levels[1][usize::from(xtrans::BLACK)], 0.0);
        let expected_g = f64::from(FULL) * (4530.0 / 4096.0);
        assert!((levels[1][usize::from(xtrans::WHITE)] - expected_g).abs() < 1e-9);
    }

    /// The film-1/4 selective-colour block (`0xffd08100..0xffd081a4`, 42 words, offsets from
    /// `0xffd02000`) the develop run programs (the film-9/11/12 develop blocks are zero).
    const SELECTIVE_FILM1: [u32; 42] = [
        0x0000_0001,
        0x0000_0001,
        0x1f50_1e91,
        0x1f17_0000,
        0x1da8_0258,
        0x0000_0000,
        0x02d0_0000,
        0x0000_1df0,
        0x00fa_a011,
        0x00fa_e0a0,
        0x00fa_e0a0,
        0x00fa_a011,
        0x00fa_a011,
        0x00fa_a011,
        0x071b_0000,
        0x0000_0000,
        0x0400_0000,
        0x0000_0000,
        0x0400_0000,
        0x0000_0000,
        0x071b_0000,
        0x0000_0000,
        0x071b_0000,
        0x0000_0000,
        0x071b_0000,
        0x0000_0000,
        0x008f_0080,
        0x0000_0000,
        0x0380_0100,
        0x0000_0000,
        0x0380_0100,
        0x0000_0000,
        0x008f_0080,
        0x0000_0000,
        0x008f_0080,
        0x0000_0000,
        0x008f_0080,
        0x0000_0000,
        0x0053_002f,
        0x00c2_009c,
        0x011e_015b,
        0x0200_0200,
    ];

    fn selective_words() -> BTreeMap<u64, u32> {
        SELECTIVE_FILM1
            .iter()
            .enumerate()
            .map(|(i, value)| (SELECTIVE_ENABLE + 4 * i as u64, *value))
            .collect()
    }

    fn selective_of(words: &BTreeMap<u64, u32>) -> Option<SelectiveColour> {
        let word = |offset: u64| words.get(&offset).copied().unwrap_or(0);
        path(words).with_selective_colour(word).selective_colour
    }

    /// The traced film-1/4 block decodes to the X100VI ordinary combined profile 12 (Color
    /// Chrome weak + FX Blue strong, working codes) under the node law.
    #[test]
    fn selective_colour_decodes_the_film1_block_to_the_x100vi_profile_12() {
        let words = selective_words();
        let selective = selective_of(&words).expect("the traced film-1 block enables the stage");
        assert_eq!(selective.mode, 1);
        // The header's six (a, b) pairs as (Cb, Cr) normals, (-b, -a) (law.py node_planes).
        assert_eq!(
            selective.planes,
            [
                [176, 367],
                [233, 0],
                [600, -600],
                [0, 0],
                [-720, 0],
                [0, 528]
            ]
        );
        // The traced boundary words are 47, 83, 156, 194, 347, 286: sorted to the X100VI DAT's
        // ascending 286, 347, each node's row travelling with its own boundary.
        assert_eq!(
            selective.bounds,
            [47 * 64, 83 * 64, 156 * 64, 194 * 64, 286 * 64, 347 * 64]
        );
        // X100VI ordinary profile 12: Color Chrome weak (scale 256) on nodes 0, 3, 4, 5 and FX
        // Blue strong (scale 512) on nodes 1, 2 (law.py derive).
        assert_eq!(selective.family, [0, 1, 1, 0, 0, 0]);
        assert_eq!(selective.scale, [256, 512, 512, 256, 256, 256]);
        assert_eq!(selective.tint, [512, 512]);
        // The rows are the X100VI ordinary 12 rows; nodes 4 and 5 are both the Color Chrome row,
        // so the boundary-order swap moves nothing.
        let chrome = [17, 160, 250, 0, -229, 0, 0, 128, 143, 0, 0];
        let blue = [160, 224, 250, 0, -1024, 0, 0, 256, 896, 0, 0];
        assert_eq!(selective.rows, [chrome, blue, blue, chrome, chrome, chrome]);
        assert!(selective.enabled());
        // The law's round-away-from-zero scaling of a Weak shape.
        assert_eq!(selective_round(512, -229), -458);
        assert_eq!(selective_round(512, 448), 896);
        assert_eq!(selective_round(256, 143), 143);
        // The row functions: Color Chrome weak halves the luma (128), FX Blue weak peaks at 128
        // too; the strong profile's FX Blue row is the doubled scale, not a doubled gate.
        assert_eq!(selective.even, [0, 1]);
        assert_eq!(selective.gate[0][0], 128);
        assert_eq!(selective.gate[0][160], 0);
        assert_eq!(selective.gate[1][0], 128);
        assert_eq!(selective.gate[1][160], 128);
        assert_eq!(selective.gate[1][223], 2);

        // The run's log line names the stage.
        let word = |o: u64| words.get(&o).copied().unwrap_or(0);
        let line = path(&words).with_selective_colour(word).describe();
        assert!(
            line.contains(
                "selective colour (mode 1, nodes [47, 83, 156, 194, 286, 347] deg, \
                 family [0, 1, 1, 0, 0, 0], scale [256, 512, 512, 256, 256, 256], \
                 tint [512, 512]"
            ),
            "{line}"
        );
    }

    /// The stage is inert without its enable, outside the node law, or when a node row is not a
    /// scaled copy of the two X100VI Weak shapes; the opt-in builder leaves the declared law
    /// alone.
    #[test]
    fn selective_colour_is_inert_when_off_or_not_the_node_law() {
        assert!(selective_of(&BTreeMap::new()).is_none());
        assert!(selective_of(&selective_words()).is_some());
        // Enable clear: the film-9/11/12 develop state (all zero) and the same block with bit 0
        // cleared.
        let mut words = selective_words();
        words.insert(SELECTIVE_ENABLE, 0);
        assert!(selective_of(&words).is_none());
        // Mode 0 / 2 is not the node law.
        for mode in [0u32, 2] {
            let mut words = selective_words();
            words.insert(SELECTIVE_MODE, mode);
            assert!(selective_of(&words).is_none(), "mode {mode}");
        }
        // A row that is not a scaled copy of either Weak shape is not a node-law profile.
        let mut words = selective_words();
        words.insert(SELECTIVE_PRIMARY, 0x071b_0005);
        assert!(selective_of(&words).is_none());
        // Duplicate boundaries are not a valid node law (color_chrome.c valid).
        let mut words = selective_words();
        words.insert(SELECTIVE_BOUNDS + 4, 0x00c2_002f);
        assert!(selective_of(&words).is_none());
        // A header plane at 2048 is refused (the planes are signed 13-bit, |n| < 2048).
        let mut words = selective_words();
        words.insert(SELECTIVE_HEADER, 0x1f50_0800);
        assert!(selective_of(&words).is_none());
        // Opt-in: the default path and a zero block keep the declared law.
        let plain = path(&stock());
        assert!(plain.selective_colour.is_none());
        assert!(plain.is_declared());
        assert!(!plain.describe().contains("selective colour"));
        let off = path(&stock()).with_selective_colour(|_| 0);
        assert!(off.selective_colour.is_none());
        assert!(off.is_declared());
        let on = path(&stock())
            .with_selective_colour(|o| selective_words().get(&o).copied().unwrap_or(0));
        assert!(on.selective_colour.is_some());
        assert!(!on.is_declared());
    }

    /// The node law's reference vectors: the X100VI ordinary profile 12 through lib/color-chrome
    /// law.py's integer model (the model `color_chrome.c` matches bit for bit, tests/qualify.py).
    #[test]
    fn selective_colour_matches_the_node_law_vectors() {
        let selective = selective_of(&selective_words()).expect("the stage is on");
        const VECTORS: [(i32, i32, i32, i32, i32, i32); 20] = [
            (60, 70, 128, 128, 60, 70),
            (60, 70, 129, 129, 60, 70),
            (60, 70, 140, 128, 53, 63),
            (60, 70, 128, 140, 58, 68),
            (60, 70, 116, 140, 57, 67),
            (60, 70, 140, 116, 46, 56),
            (60, 70, 116, 116, 57, 67),
            (20, 24, 150, 132, 10, 14),
            (120, 130, 150, 132, 111, 121),
            (200, 210, 150, 132, 195, 206),
            (250, 255, 150, 132, 250, 255),
            (30, 40, 132, 150, 24, 35),
            (30, 40, 160, 140, 21, 31),
            (30, 40, 200, 150, 5, 15),
            (90, 100, 100, 160, 84, 95),
            (90, 100, 160, 100, 55, 65),
            (90, 100, 130, 155, 86, 96),
            (5, 8, 150, 132, 0, 0),
            (140, 150, 129, 130, 140, 150),
            (140, 150, 130, 131, 140, 150),
        ];
        for (y0, y1, cb, cr, e0, e1) in VECTORS {
            assert_eq!(
                selective.pair(y0, y1, cb, cr),
                (e0, e1),
                "({y0}, {y1}, {cb}, {cr})"
            );
            // The single-pixel form takes the pixel's own chroma and leaves it unchanged.
            assert_eq!(selective.apply([y0, cb, cr]), [e0, cb, cr]);
        }
        // The library's 128 x 128 map entries at a few chroma (law.py `tables`): the share A
        // and the two families' drops; the gray bin and its neighbour (1, 1) drop nothing.
        assert_eq!(selective.entry(128, 128), None);
        assert_eq!(selective.entry(129, 129), None);
        assert_eq!(selective.entry(150, 132), Some((11, [1, 18])));
        assert_eq!(selective.entry(132, 150), Some((12, [12, 0])));
        assert_eq!(selective.entry(200, 150), Some((29, [8, 42])));
    }

    /// The node law moves the luma only, never the chroma; it only ever lowers the luma; the
    /// neutral chroma and the gray bin stay; a cleared enable leaves every pixel.
    #[test]
    fn selective_colour_moves_the_luma_only() {
        let selective = selective_of(&selective_words()).expect("the stage is on");
        let mut moved = 0;
        for y in (0..=255).step_by(7) {
            for cb in (0..=255).step_by(11) {
                for cr in (0..=255).step_by(13) {
                    let out = selective.apply([y, cb, cr]);
                    assert_eq!((out[1], out[2]), (cb, cr), "chroma at ({y}, {cb}, {cr})");
                    assert!(out[0] <= y, "luma rises at ({y}, {cb}, {cr}): {}", out[0]);
                    if out[0] != y {
                        moved += 1;
                    }
                }
            }
        }
        assert!(moved > 0, "the law moved nothing");
        // A neutral pair and the gray bin (128, 129) x (128, 129) are untouched; a bright pixel
        // whose row functions are zero too.
        for (y, cb, cr) in [
            (40, 128, 128),
            (40, 129, 129),
            (255, 128, 128),
            (255, 150, 132),
            (0, 150, 132),
        ] {
            assert_eq!(selective.apply([y, cb, cr])[0], y, "({y}, {cb}, {cr})");
        }
        // Enable clear (through the struct itself): identity on the same sweep.
        let mut disabled = selective.clone();
        disabled.enable = false;
        assert!(!disabled.enabled());
        assert_eq!(disabled.apply([40, 200, 150]), [40, 200, 150]);
        assert_eq!(disabled.pair(40, 90, 200, 150), (40, 90));
    }
}
