//! The merged picture as a JPEG for a quick look: the camera's white balance
//! and plain colors. The lens corrections, which the DNG only describes, are
//! left out here.

use crate::solve::job::XYZ_TO_XT4;
use crate::solve::recompress::SOFTWARE;
use crate::stack::Picture as _;
use crate::stack::dng::Dng;
use fujimod_multishot::exif::{self, Value};
use fujimod_multishot::raf::Raf;
use fujimod_multishot::source::FrameSource;
use fujimod_multishot::tiff::{Tiff, find};
use jpeg_encoder::{Encoder, ImageBuffer, JpegColorType, SamplingFactor, rgb_to_ycbcr};
use rayon::prelude::*;
use std::fs::File;
use std::io::{self, BufWriter, Read, Write};
use std::path::Path;

/// Linear sRGB to XYZ.
const SRGB: [[f64; 3]; 3] = [
    [0.4124564, 0.3575761, 0.1804375],
    [0.2126729, 0.7151522, 0.0721750],
    [0.0193339, 0.1191920, 0.9503041],
];

/// Rows read at once: more would only be kept twice.
const ROWS: usize = 64;

/// Three samples per pixel.
pub struct Picture {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u16>,
}

/// Time of the shot and serial number of the camera in a DNG of ours.
pub fn taken(dng: &Path) -> Option<(String, String)> {
    let mut head = vec![];
    File::open(dng)
        .ok()?
        .take(4 << 20)
        .read_to_end(&mut head)
        .ok()?;
    let t = Tiff::new(&head).ok()?;
    let first = t.ifd(t.first_ifd().ok()?).ok()?;
    let exif = t.ifd(t.uint(find(&first, 0x8769)?).ok()? as usize).ok()?;
    let text = |tag| find(&exif, tag).and_then(|e| t.ascii(e).ok());
    Some((text(0x9003)?, text(0xa431).unwrap_or_default()))
}

/// Reads a DNG of this program (compressed).
pub fn read_dng(path: &Path) -> io::Result<Picture> {
    let mut f = Dng::open(path).map_err(|e| io::Error::other(e.to_string()))?;
    let [w, h] = f.size();
    let mut px = vec![0u16; w * h * 3];
    for rows in px.chunks_mut(ROWS * w * 3) {
        f.read(rows.len() / (w * 3), rows)?;
    }
    Ok(Picture { w, h, px })
}

/// Camera RGB (white balanced) to linear sRGB, white staying white.
fn colors() -> [[f32; 3]; 3] {
    let m: [[f64; 3]; 3] = std::array::from_fn(|r| {
        let row: [f64; 3] =
            std::array::from_fn(|c| (0..3).map(|k| XYZ_TO_XT4[3 * r + k] * SRGB[k][c]).sum());
        row.map(|v| v / row.iter().sum::<f64>())
    });
    let minor = |r: usize, c: usize| {
        let (a, b, d, e) = ((r + 1) % 3, (r + 2) % 3, (c + 1) % 3, (c + 2) % 3);
        m[a][d] * m[b][e] - m[a][e] * m[b][d]
    };
    let det: f64 = (0..3).map(|c| m[0][c] * minor(0, c)).sum();
    std::array::from_fn(|r| std::array::from_fn(|c| (minor(c, r) / det) as f32))
}

/// The value below which `part` of them lie; between two values in proportion.
fn percentile(mut v: Vec<f32>, part: f64) -> f32 {
    v.sort_unstable_by(f32::total_cmp);
    let at = part * (v.len() - 1) as f64;
    let i = at as usize;
    let (a, b) = (v[i] as f64, v[(i + 1).min(v.len() - 1)] as f64);
    (a + (b - a) * (at - i as f64)) as f32
}

/// 8 bit sRGB.
pub fn develop(p: &Picture, wb: [f32; 3]) -> Vec<u8> {
    let (w, h, m) = (p.w, p.h, colors());
    let linear = |v: [f32; 3]| -> [f32; 3] {
        // cut off after the white balance: blown-out parts are white, not pink
        let v = [0, 1, 2].map(|k| (v[k] * wb[k]).min(65535.));
        [0, 1, 2].map(|r| m[r][0] * v[0] + m[r][1] * v[1] + m[r][2] * v[2])
    };
    const N: usize = 32;
    let n = N.min(w).min(h);
    let green: Vec<f32> = (0..(w / n) * (h / n))
        .into_par_iter()
        .map(|b| {
            let (x0, y0) = (b % (w / n) * n, b / (w / n) * n);
            let mut s = [0f64; 3];
            for y in y0..y0 + n {
                p.px[(y * w + x0) * 3..][..n * 3]
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .for_each(|q| (0..3).for_each(|k| s[k] += q[k] as f64));
            }
            linear(s.map(|v| (v / (n * n) as f64) as f32))[1]
        })
        .collect();
    let white = percentile(green, 0.997).max(1.);
    const STEPS: usize = 1 << 14;
    let curve: Vec<u8> = (0..STEPS)
        .map(|i| i as f64 / (STEPS - 1) as f64)
        .map(|x| {
            ((if x <= 0.0031308 {
                12.92 * x
            } else {
                1.055 * x.powf(1. / 2.4) - 0.055
            }) * 255.
                + 0.5) as u8
        })
        .collect();
    let mut out = vec![0u8; w * h * 3];
    out.par_chunks_mut(w * 3)
        .zip(p.px.par_chunks(w * 3))
        .for_each(|(row, px)| {
            let (row, px) = (row.as_chunks_mut::<3>().0, px.as_chunks::<3>().0);
            for (o, q) in row.iter_mut().zip(px) {
                let v = linear([0, 1, 2].map(|k| q[k] as f32));
                (0..3).for_each(|k| {
                    o[k] = curve[((v[k] / white).clamp(0., 1.) * (STEPS - 1) as f32 + 0.5) as usize]
                });
            }
        });
    out
}

/// Turned as the EXIF orientation says.
struct Turned<'a> {
    px: &'a [u8],
    w: usize,
    h: usize,
    turned: u16,
}

impl ImageBuffer for Turned<'_> {
    fn get_jpeg_color_type(&self) -> JpegColorType {
        JpegColorType::Ycbcr
    }
    fn width(&self) -> u16 {
        (if [6, 8].contains(&self.turned) {
            self.h
        } else {
            self.w
        }) as u16
    }
    fn height(&self) -> u16 {
        (if [6, 8].contains(&self.turned) {
            self.w
        } else {
            self.h
        }) as u16
    }
    fn fill_buffers(&self, y: u16, buffers: &mut [Vec<u8>; 4]) {
        for x in 0..self.width() as usize {
            let y = y as usize;
            let (sx, sy) = match self.turned {
                3 => (self.w - 1 - x, self.h - 1 - y),
                6 => (y, self.h - 1 - x),
                8 => (self.w - 1 - y, x),
                _ => (x, y),
            };
            let q = &self.px[(sy * self.w + sx) * 3..][..3];
            let (a, b, c) = rgb_to_ycbcr(q[0], q[1], q[2]);
            buffers
                .iter_mut()
                .zip([a, b, c])
                .for_each(|(o, v)| o.push(v));
        }
    }
}

/// Writes `to`, which must not exist. raf: the first photo of the set.
pub fn jpeg(dng: &Path, raf: &Path, to: &Path) -> io::Result<()> {
    let (p, raf) = (read_dng(dng)?, Raf::open(raf)?);
    let px = develop(&p, raf.calibration().wb);
    let size = (p.w, p.h);
    drop(p);
    let text = |t: &str| Value::Ascii(t.into());
    let mut first = vec![
        (0x10f, text("FUJIFILM")),
        (0x110, text(&raf.model)),
        (0x112, Value::Short(vec![1])),
        (0x131, text(SOFTWARE)),
    ];
    first.extend(raf.exposure.datetime.iter().map(|d| (0x132, text(d))));
    first.extend(raf.exif.names.iter().cloned());
    let exif: Vec<_> = raf
        .exif
        .shot
        .iter()
        .chain(&raf.exif.serials)
        .cloned()
        .collect();
    let mut out = BufWriter::new(File::create_new(to)?);
    let mut e = Encoder::new(&mut out, 92);
    e.set_sampling_factor(SamplingFactor::F_1_1);
    let failed = |e: jpeg_encoder::EncodingError| match e {
        jpeg_encoder::EncodingError::IoError(e) => e,
        e => io::Error::other(e.to_string()),
    };
    e.add_app_segment(
        1,
        &[
            b"Exif\0\0".to_vec(),
            exif::block(&first, &exif, &raf.exif.gps),
        ]
        .concat(),
    )
    .map_err(failed)?;
    e.encode_image(Turned {
        px: &px,
        w: size.0,
        h: size.1,
        turned: raf.exif.orientation.unwrap_or(1),
    })
    .map_err(failed)?;
    out.flush()?;
    out.get_ref().sync_all()
}
