//! sRGB PNG previews of linear camera RGB.

use crate::color::CameraColor;
use crate::merge::StripSink;
use std::fs::File;
use std::io::{self, BufWriter};
use std::path::Path;

fn srgb(v: f32) -> u8 {
    let v = v.clamp(0.0, 1.0);
    let e = if v <= 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    (e * 255.0 + 0.5) as u8
}

/// Conversion of linear camera RGB to linear sRGB.
pub struct PreviewColor {
    /// White-balance multipliers `[R, G, B]`.
    pub wb: [f32; 3],
    /// White-balanced camera RGB to linear sRGB, or `None` to use the
    /// white-balanced samples as sRGB (no calibration, or not camera RGB).
    camera_to_srgb: Option<[f32; 9]>,
}

impl PreviewColor {
    pub fn new(wb: [f32; 3], camera: &CameraColor) -> Self {
        Self {
            wb,
            camera_to_srgb: camera
                .calibrated
                .then(|| camera.camera_to_srgb().map(|v| v as f32)),
        }
    }

    /// For data that is already sRGB-like, such as a camera JPEG's luma.
    pub fn identity() -> Self {
        Self {
            wb: [1.0; 3],
            camera_to_srgb: None,
        }
    }

    fn linear_srgb(&self, p: [f32; 3]) -> [f32; 3] {
        let b: [f32; 3] = std::array::from_fn(|c| p[c] * self.wb[c]);
        let Some(m) = &self.camera_to_srgb else {
            return b;
        };
        // Clip every channel where the first one clips (samples clip at 1),
        // as dcraw does. Otherwise a blown highlight, neutral on the sensor,
        // is no longer neutral after white balance and the matrix turns it
        // magenta.
        let clip = self.wb.iter().copied().fold(f32::INFINITY, f32::min);
        let b = b.map(|v| v.min(clip));
        std::array::from_fn(|r| (0..3).map(|c| m[r * 3 + c] * b[c]).sum())
    }
}

/// Gain that maps the 99.5th percentile of white-balanced green to 0.9.
pub fn auto_gain(rgb: &[f32], wb: [f32; 3]) -> f32 {
    let mut g: Vec<f32> = rgb
        .as_chunks::<3>()
        .0
        .iter()
        .step_by(7)
        .map(|p| p[1] * wb[1])
        .collect();
    if g.is_empty() {
        return 1.0;
    }
    let k = (g.len() as f32 * 0.995) as usize;
    let k = k.min(g.len() - 1);
    g.select_nth_unstable_by(k, f32::total_cmp);
    0.9 / g[k].max(1e-6)
}

/// Writes an 8-bit sRGB PNG: white balance, camera matrix, gain, sRGB curve.
pub fn write_png(
    path: impl AsRef<Path>,
    rgb: &[f32],
    width: usize,
    height: usize,
    color: &PreviewColor,
    gain: f32,
) -> io::Result<()> {
    let mut bytes = Vec::with_capacity(width * height * 3);
    for p in rgb.as_chunks::<3>().0.iter() {
        bytes.extend(color.linear_srgb(*p).map(|v| srgb(v * gain)));
    }
    let file = BufWriter::new(File::create(path)?);
    let mut enc = png::Encoder::new(file, width as u32, height as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    let mut w = enc.write_header().map_err(io::Error::other)?;
    w.write_image_data(&bytes).map_err(io::Error::other)?;
    Ok(())
}

/// Box-downscales the merged image by an integer factor as strips arrive.
pub struct PreviewSink {
    pub factor: usize,
    pub src_width: usize,
    pub width: usize,
    pub height: usize,
    pub rgb: Vec<f32>,
    counts: Vec<u32>,
}

impl PreviewSink {
    pub fn new(src_width: usize, src_height: usize, factor: usize) -> Self {
        let factor = factor.max(1);
        let (width, height) = (src_width.div_ceil(factor), src_height.div_ceil(factor));
        Self {
            factor,
            src_width,
            width,
            height,
            rgb: vec![0.0; width * height * 3],
            counts: vec![0; width * height],
        }
    }

    pub fn finish(mut self, path: impl AsRef<Path>, color: &PreviewColor) -> io::Result<()> {
        for (k, &n) in self.counts.iter().enumerate() {
            if n > 0 {
                for c in 0..3 {
                    self.rgb[k * 3 + c] /= n as f32;
                }
            }
        }
        let gain = auto_gain(&self.rgb, color.wb);
        write_png(path, &self.rgb, self.width, self.height, color, gain)
    }
}

impl StripSink for PreviewSink {
    fn write_strip(&mut self, y0: usize, rows: usize, rgb: &[f32]) -> io::Result<()> {
        for r in 0..rows {
            let py = (y0 + r) / self.factor;
            for x in 0..self.src_width {
                let k = py * self.width + x / self.factor;
                let s = (r * self.src_width + x) * 3;
                for c in 0..3 {
                    self.rgb[k * 3 + c] += rgb[s + c];
                }
                self.counts[k] += 1;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WB: [f32; 3] = [588.0 / 302.0, 1.0, 506.0 / 302.0];

    #[test]
    fn as_shot_neutral_is_gray() {
        let color = PreviewColor::new(WB, &CameraColor::for_model("X-H2S"));
        for level in [0.01, 0.18, 0.9] {
            let p = color.linear_srgb(WB.map(|g| level / g));
            for v in p {
                assert!((v - level).abs() < 1e-5, "{level}: {p:?}");
            }
            assert!(p.map(srgb).windows(2).all(|w| w[0] == w[1]));
        }
        // All sites clipped: white, not magenta.
        for v in color.linear_srgb([1.0; 3]) {
            assert!((v - 1.0).abs() < 1e-5);
        }
    }

    #[test]
    fn calibration_changes_colors_and_unknown_models_do_not() {
        let p = [0.3, 0.2, 0.1];
        let plain: [f32; 3] = std::array::from_fn(|c| p[c] * WB[c]);
        let unknown = PreviewColor::new(WB, &CameraColor::for_model("synthetic"));
        assert_eq!(unknown.linear_srgb(p), plain);
        // The camera's channels overlap, so the matrix raises saturation.
        let known = PreviewColor::new(WB, &CameraColor::for_model("X-H2S")).linear_srgb(p);
        assert!(known[0] > plain[0] && known[2] < plain[2], "{known:?}");
    }
}
