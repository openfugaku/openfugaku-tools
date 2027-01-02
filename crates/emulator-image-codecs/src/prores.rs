//! A deterministic Apple ProRes 422 encoder for emulated camera movie
//! recording (SMPTE RDD 36). No guest memory, clocks or device effects.
//!
//! Every frame is one progressive 10-bit 4:2:2 picture without alpha, in
//! slices of eight macroblocks (fewer at the right edge). Both weighting
//! matrices are flat and travel in the frame header. Each slice takes the
//! finest quantizer that fits its share of the profile's data rate.
use std::sync::LazyLock;

/// The four 4:2:2 profiles, in the order of their data rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    Proxy,
    Lt,
    Standard,
    Hq,
}

impl Profile {
    /// Slice budget in bits per macroblock: Apple's target rates for
    /// 1920x1080 at 29.97p (45, 102, 147 and 220 Mbit/s) over 8160 macroblocks.
    fn macroblock_bits(self) -> usize {
        match self {
            Self::Proxy => 184,
            Self::Lt => 417,
            Self::Standard => 601,
            Self::Hq => 900,
        }
    }
}

/// What the frame header states besides the profile, which only the container names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub width: usize,
    pub height: usize,
    pub profile: Profile,
    /// Encoder identifier, first character first.
    pub creator: [u8; 4],
    /// `aspect_ratio_information`.
    pub aspect_ratio: u8,
    /// `frame_rate_code`.
    pub frame_rate: u8,
    pub color_primaries: u8,
    pub transfer: u8,
    pub matrix: u8,
}

/// A 10-bit 4:2:2 picture: `y` is width x height, `cb` and `cr` half as wide.
pub struct Picture<'a> {
    pub y: &'a [u16],
    pub cb: &'a [u16],
    pub cr: &'a [u16],
}

const FRAME_HEADER: usize = 148;
const PICTURE_HEADER: usize = 8;
const SLICE_HEADER: usize = 6;
/// Macroblocks per slice, as a power of two.
const SLICE_SHIFT: usize = 3;
/// Every weight of both matrices.
const WEIGHT: u8 = 4;
/// `quantization_index` values tried, finest first. The last always fits the
/// 16-bit slice sizes.
const QUANTIZERS: [u8; 32] = [
    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 14, 16, 18, 20, 24, 28, 32, 36, 40, 48, 56, 64, 72, 80, 96,
    112, 128, 144, 160, 192, 224,
];

/// Progressive scan: raster position of each coefficient.
const SCAN: [u8; 64] = [
    0, 1, 8, 9, 2, 3, 10, 11, 16, 17, 24, 25, 18, 19, 26, 27, 4, 5, 12, 20, 13, 6, 7, 14, 21, 28,
    29, 22, 15, 23, 30, 31, 32, 33, 40, 48, 41, 34, 35, 42, 49, 56, 57, 50, 43, 36, 37, 44, 51, 58,
    59, 52, 45, 38, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// Codebooks: bits 7..5 Rice order, 4..2 exp-Golomb order, 1..0 the last Rice prefix.
const FIRST_DC: u8 = 0xb8;
const DC: [u8; 7] = [0x04, 0x28, 0x28, 0x4d, 0x4d, 0x70, 0x70];
const RUN: [u8; 16] = [
    0x06, 0x06, 0x05, 0x05, 0x04, 0x29, 0x29, 0x29, 0x29, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x4c,
];
const LEVEL: [u8; 10] = [0x04, 0x0a, 0x05, 0x06, 0x04, 0x28, 0x28, 0x28, 0x28, 0x4c];

/// Orthonormal 8-point DCT-II basis by frequency, then sample.
static BASIS: LazyLock<[[f32; 8]; 8]> = LazyLock::new(|| {
    std::array::from_fn(|u| {
        let scale = if u == 0 { 0.125f64.sqrt() } else { 0.5 };
        std::array::from_fn(|x| {
            let angle = (2 * x + 1) as f64 * u as f64 * std::f64::consts::PI / 16.0;
            (scale * angle.cos()) as f32
        })
    })
});

type Block = [f32; 64];

#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    pending: u64,
    count: u32,
}

impl Bits {
    /// Append the low `count` (at most 32) bits of `value`.
    fn put(&mut self, count: u32, value: u32) {
        self.pending = self.pending << count | u64::from(value);
        self.count += count;
        while self.count >= 8 {
            self.count -= 8;
            self.bytes.push((self.pending >> self.count) as u8);
        }
    }
    fn zeros(&mut self, mut count: u32) {
        while count > 32 {
            self.put(32, 0);
            count -= 32;
        }
        self.put(count, 0);
    }
    fn code(&mut self, codebook: u8, value: u32) {
        let rice = u32::from(codebook >> 5);
        let exp = u32::from(codebook >> 2 & 7);
        let prefixes = u32::from(codebook & 3) + 1;
        if value < prefixes << rice {
            self.zeros(value >> rice);
            self.put(1, 1);
            self.put(rice, value & ((1 << rice) - 1));
        } else {
            let value = value - (prefixes << rice) + (1 << exp);
            let exponent = value.ilog2();
            self.zeros(exponent - exp + prefixes);
            self.put(exponent + 1, value);
        }
    }
    fn finish(mut self) -> Vec<u8> {
        if self.count > 0 {
            self.put(8 - self.count, 0);
        }
        self.bytes
    }
}

/// Zero and positive values map to even codes, negative ones to odd codes.
fn signed(value: i32) -> u32 {
    ((value << 1) ^ (value >> 31)) as u32
}

/// The coefficients of the 8x8 block at (`x`, `y`) of a plane, edges repeated.
fn transform(plane: &[u16], width: usize, height: usize, x: usize, y: usize) -> Block {
    let basis = &*BASIS;
    let mut rows = [0f32; 64];
    for row in 0..8 {
        let line = &plane[(y + row).min(height - 1) * width..][..width];
        let samples: [f32; 8] =
            std::array::from_fn(|i| f32::from(line[(x + i).min(width - 1)]) / 2.0 - 256.0);
        for (u, wave) in basis.iter().enumerate() {
            rows[row * 8 + u] = wave.iter().zip(&samples).map(|(w, s)| w * s).sum();
        }
    }
    let mut out = [0f32; 64];
    for (v, wave) in basis.iter().enumerate() {
        for u in 0..8 {
            out[v * 8 + u] = (0..8).map(|row| wave[row] * rows[row * 8 + u]).sum();
        }
    }
    out
}

/// One component of a slice, entropy coded with `quantization_index` `index`.
fn component(blocks: &[Block], index: u8) -> Vec<u8> {
    let scale = if index > 128 {
        (u32::from(index) - 96) * 4
    } else {
        u32::from(index)
    };
    let factor = 8.0 / (scale * u32::from(WEIGHT)) as f32;
    let quantized: Vec<[i32; 64]> = blocks
        .iter()
        .map(|b| std::array::from_fn(|i| (b[usize::from(SCAN[i])] * factor).round() as i32))
        .collect();
    let mut bits = Bits::default();
    let mut previous = quantized[0][0];
    bits.code(FIRST_DC, signed(previous));
    // The codebook follows the previous code, the sign the previous difference.
    let (mut code, mut negative) = (5u32, false);
    for block in &quantized[1..] {
        let difference = block[0] - previous;
        let codebook = DC[(code as usize).min(DC.len() - 1)];
        code = signed(if negative { -difference } else { difference });
        bits.code(codebook, code);
        negative = difference < 0;
        previous = block[0];
    }
    let (mut run, mut last_run, mut last_level) = (0u32, 4usize, 2usize);
    for position in 1..64 {
        for block in &quantized {
            let value = block[position];
            if value == 0 {
                run += 1;
                continue;
            }
            let level = value.unsigned_abs();
            bits.code(RUN[last_run.min(RUN.len() - 1)], run);
            bits.code(LEVEL[last_level.min(LEVEL.len() - 1)], level - 1);
            bits.put(1, u32::from(value < 0));
            (last_run, last_level, run) = (run as usize, level as usize, 0);
        }
    }
    bits.finish()
}

/// One slice of `count` macroblocks at macroblock (`column`, `row`).
fn slice(
    config: &Config,
    picture: &Picture<'_>,
    column: usize,
    row: usize,
    count: usize,
) -> Vec<u8> {
    let (width, height) = (config.width, config.height);
    let mut luma = Vec::with_capacity(count * 4);
    let mut chroma = [Vec::new(), Vec::new()];
    for mb in column..column + count {
        for (x, y) in [(0, 0), (8, 0), (0, 8), (8, 8)] {
            luma.push(transform(
                picture.y,
                width,
                height,
                mb * 16 + x,
                row * 16 + y,
            ));
        }
        for (blocks, plane) in chroma.iter_mut().zip([picture.cb, picture.cr]) {
            for y in [0, 8] {
                blocks.push(transform(plane, width / 2, height, mb * 8, row * 16 + y));
            }
        }
    }
    let code = |index| {
        [
            component(&luma, index),
            component(&chroma[0], index),
            component(&chroma[1], index),
        ]
    };
    let budget = count * config.profile.macroblock_bits() / 8;
    let fits =
        |parts: &[Vec<u8>; 3]| SLICE_HEADER + parts.iter().map(Vec::len).sum::<usize>() <= budget;
    // The size falls as the quantizer grows: find the first one that fits.
    let (mut low, mut high) = (0, QUANTIZERS.len() - 1);
    let mut best = None;
    while low < high {
        let middle = (low + high) / 2;
        let parts = code(QUANTIZERS[middle]);
        if fits(&parts) {
            high = middle;
            best = Some(parts);
        } else {
            low = middle + 1;
        }
    }
    let index = QUANTIZERS[low];
    let parts = best.unwrap_or_else(|| code(index));
    let mut out = Vec::with_capacity(budget);
    out.extend([(SLICE_HEADER as u8) << 3, index]);
    for part in &parts[..2] {
        out.extend((part.len() as u16).to_be_bytes());
    }
    for part in &parts {
        out.extend(part);
    }
    out
}

/// Refuses a picture size that [`encode`] does not code, so that a caller can
/// ask before it prepares the planes.
pub fn check_dimensions(width: usize, height: usize) -> Result<(), String> {
    if !(16..=8192).contains(&width) || !(16..=8192).contains(&height) || !width.is_multiple_of(2) {
        return Err(format!("ProRes 4:2:2 picture of {width}x{height}"));
    }
    Ok(())
}

/// The coded frame, from its size word on, as a QuickTime sample holds it.
pub fn encode(config: &Config, picture: &Picture<'_>) -> Result<Vec<u8>, String> {
    let (width, height) = (config.width, config.height);
    check_dimensions(width, height)?;
    if picture.y.len() != width * height
        || picture.cb.len() != width * height / 2
        || picture.cr.len() != width * height / 2
    {
        return Err("ProRes picture planes do not match the frame size".into());
    }
    let (columns, rows) = (width.div_ceil(16), height.div_ceil(16));
    let mut slices = Vec::new();
    for row in 0..rows {
        let mut column = 0;
        while column < columns {
            let count = (1 << SLICE_SHIFT).min(1 << (columns - column).ilog2());
            slices.push(slice(config, picture, column, row, count));
            column += count;
        }
    }
    let count = u16::try_from(slices.len()).map_err(|_| "too many ProRes slices")?;
    let picture_size = PICTURE_HEADER + slices.iter().map(|s| s.len() + 2).sum::<usize>();
    let size = 8 + FRAME_HEADER + picture_size;
    let mut out = Vec::with_capacity(size);
    out.extend((size as u32).to_be_bytes());
    out.extend(b"icpf");
    out.extend((FRAME_HEADER as u16).to_be_bytes());
    out.extend([0, 0]); // bitstream version
    out.extend(config.creator);
    out.extend((width as u16).to_be_bytes());
    out.extend((height as u16).to_be_bytes());
    out.push(2 << 6); // 4:2:2, progressive
    out.push(config.aspect_ratio << 4 | config.frame_rate);
    out.extend([config.color_primaries, config.transfer, config.matrix]);
    out.extend([0, 0, 3]); // no alpha, reserved, both matrices follow
    out.extend([WEIGHT; 128]);
    out.push((PICTURE_HEADER as u8) << 3);
    out.extend((picture_size as u32).to_be_bytes());
    out.extend(count.to_be_bytes());
    out.push((SLICE_SHIFT as u8) << 4);
    for slice in &slices {
        let size = u16::try_from(slice.len()).map_err(|_| "a ProRes slice exceeds 64 KiB")?;
        out.extend(size.to_be_bytes());
    }
    for slice in &slices {
        out.extend(slice);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 200;
    const H: usize = 56;

    fn config(profile: Profile) -> Config {
        Config {
            width: W,
            height: H,
            profile,
            creator: *b"TEST",
            aspect_ratio: 3,
            frame_rate: 4,
            color_primaries: 1,
            transfer: 1,
            matrix: 1,
        }
    }
    fn word(bytes: &[u8], at: usize) -> usize {
        usize::from(u16::from_be_bytes([bytes[at], bytes[at + 1]]))
    }

    /// The reader's side of [`Bits`]; bits past the end read as zero.
    struct Reader<'a>(&'a [u8], usize);
    impl Reader<'_> {
        fn bit(&mut self) -> u32 {
            let bit = self
                .0
                .get(self.1 / 8)
                .map_or(0, |b| b >> (7 - self.1 % 8) & 1);
            self.1 += 1;
            bit.into()
        }
        fn take(&mut self, count: u32) -> u32 {
            (0..count).fold(0, |v, _| v << 1 | self.bit())
        }
        fn more(&self) -> bool {
            (self.1..self.0.len() * 8).any(|i| self.0[i / 8] >> (7 - i % 8) & 1 != 0)
        }
        fn code(&mut self, codebook: u8) -> u32 {
            let (rice, exp) = (u32::from(codebook >> 5), u32::from(codebook >> 2 & 7));
            let switch = u32::from(codebook & 3);
            let mut zeros = 0;
            while self.bit() == 0 {
                zeros += 1;
            }
            if zeros <= switch {
                return zeros << rice | self.take(rice);
            }
            let bits = exp + zeros - switch - 1;
            (1 << bits | self.take(bits)) - (1 << exp) + ((switch + 1) << rice)
        }
    }
    fn unsigned(code: u32) -> i32 {
        (code >> 1) as i32 ^ -((code & 1) as i32)
    }
    /// Decodes one component of a slice into raster coefficient blocks.
    fn decode(bytes: &[u8], count: usize, scale: i32) -> Vec<[f32; 64]> {
        let mut r = Reader(bytes, 0);
        let mut out = vec![[0f32; 64]; count];
        let mut put = |i: usize, value: i32| {
            out[i % count][usize::from(SCAN[i / count])] =
                (value * i32::from(WEIGHT) * scale) as f32 / 8.0;
        };
        let mut dc = unsigned(r.code(FIRST_DC));
        put(0, dc);
        let (mut code, mut sign) = (5u32, 1);
        for i in 1..count {
            code = r.code(DC[code.min(6) as usize]);
            let step = unsigned(code) * sign;
            if step != 0 {
                sign = step.signum();
            } else {
                sign = 1;
            }
            dc += step;
            put(i, dc);
        }
        let (mut at, mut run, mut level) = (count - 1, 4, 2);
        while r.more() {
            run = r.code(RUN[run.min(15) as usize]);
            level = r.code(LEVEL[level.min(9) as usize]) + 1;
            at += run as usize + 1;
            let negative = r.bit() == 1;
            put(
                at,
                if negative {
                    -(level as i32)
                } else {
                    level as i32
                },
            );
        }
        out
    }
    fn samples(block: &[f32; 64]) -> [f32; 64] {
        std::array::from_fn(|i| {
            let sum: f32 = (0..64)
                .map(|c| block[c] * BASIS[c / 8][i / 8] * BASIS[c % 8][i % 8])
                .sum();
            (sum + 256.0) * 2.0
        })
    }

    #[test]
    fn a_frame_decodes_to_its_picture() {
        let y: Vec<u16> = (0..W * H)
            .map(|i| (100 + (i % W) * 3 + (i / W) * 2) as u16)
            .collect();
        let cb: Vec<u16> = (0..W * H / 2).map(|i| (300 + i % (W / 2)) as u16).collect();
        let cr: Vec<u16> = (0..W * H / 2).map(|i| (700 - i / (W / 2)) as u16).collect();
        let picture = Picture {
            y: &y,
            cb: &cb,
            cr: &cr,
        };
        let frame = encode(&config(Profile::Hq), &picture).unwrap();
        assert_eq!(frame[..4], (frame.len() as u32).to_be_bytes());
        assert_eq!(
            (word(&frame, 8), word(&frame, 16), word(&frame, 18)),
            (148, W, H)
        );
        let head = 8 + FRAME_HEADER;
        // 13 macroblocks in slices of 8, 4 and 1, on 4 rows.
        assert_eq!(word(&frame, head + 5), 12);
        let mut at = head + PICTURE_HEADER + 12 * 2;
        for index in 0..12 {
            let size = word(&frame, head + PICTURE_HEADER + index * 2);
            let slice = &frame[at..at + size];
            at += size;
            let (row, (column, count)) = (index / 3, [(0, 8), (8, 4), (12, 1)][index % 3]);
            let scale = i32::from(slice[1]);
            let (luma, blue) = (word(slice, 2), word(slice, 4));
            let data = &slice[SLICE_HEADER..];
            let parts = [
                (&data[..luma], &y, W, 4),
                (&data[luma..luma + blue], &cb, W / 2, 2),
                (&data[luma + blue..], &cr, W / 2, 2),
            ];
            for (bytes, plane, width, blocks) in parts {
                for (n, block) in decode(bytes, count * blocks, scale).iter().enumerate() {
                    let mb = column + n / blocks;
                    let (x, line) = if blocks == 4 {
                        (mb * 16 + n % 2 * 8, row * 16 + n / 2 % 2 * 8)
                    } else {
                        (mb * 8, row * 16 + n % 2 * 8)
                    };
                    for (i, got) in samples(block).into_iter().enumerate() {
                        let (px, py) = (x + i % 8, line + i / 8);
                        if px < width && py < H {
                            let want = f32::from(plane[py * width + px]);
                            assert!((got - want).abs() < 3.0, "{px},{py}: {got} for {want}");
                        }
                    }
                }
            }
        }
        assert_eq!(at, frame.len());
    }

    #[test]
    fn noise_keeps_to_the_rate_of_its_profile() {
        let mut seed = 1u32;
        let mut noise = |n: usize| -> Vec<u16> {
            (0..n)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    400 + (seed >> 24) as u16
                })
                .collect()
        };
        let (y, cb, cr) = (noise(W * H), noise(W * H / 2), noise(W * H / 2));
        let picture = Picture {
            y: &y,
            cb: &cb,
            cr: &cr,
        };
        let mut last = 0;
        for profile in [Profile::Proxy, Profile::Lt, Profile::Standard, Profile::Hq] {
            let size = encode(&config(profile), &picture).unwrap().len();
            assert!(size > last && size < 400 + 52 * profile.macroblock_bits() / 8);
            last = size;
        }
    }

    #[test]
    fn a_bad_picture_is_refused() {
        let empty = Picture {
            y: &[],
            cb: &[],
            cr: &[],
        };
        assert!(encode(&config(Profile::Lt), &empty).is_err());
    }

    #[test]
    fn the_size_check_holds_the_limits_of_the_encoder() {
        for (width, height) in [(16, 16), (8192, 8192), (3840, 2160), (18, 17)] {
            assert_eq!(check_dimensions(width, height), Ok(()), "{width}x{height}");
        }
        for (width, height) in [(14, 16), (16, 15), (17, 16), (8194, 16), (16, 8193), (0, 0)] {
            let refusal = check_dimensions(width, height).unwrap_err();
            let empty = Picture {
                y: &[],
                cb: &[],
                cr: &[],
            };
            let config = Config {
                width,
                height,
                ..config(Profile::Lt)
            };
            assert_eq!(encode(&config, &empty), Err(refusal));
        }
    }
}
