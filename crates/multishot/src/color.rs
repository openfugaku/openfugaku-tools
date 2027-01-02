//! Camera color calibration by RAF model name.
//!
//! The table holds XYZ (D65) to camera RGB matrices, row-major, in the form
//! the DNG `ColorMatrix` tags use. The numbers are LibRaw's, times 10000.

use crate::dng::XYZ_TO_SRGB;

/// `(model as the RAF header spells it, XYZ to camera RGB x 10000)`.
///
/// X-H2S: read on 2026-12-27 from LibRaw 0.22.1 through rawpy 0.27.1
/// (`rgb_xyz_matrix`, LibRaw's `cam_xyz`) on a RAF of that body. It is a
/// generic calibration of the model, not of one individual camera.
const XYZ_TO_CAMERA_E4: &[(&str, [i32; 9])] = &[(
    "X-H2S",
    [12836, -5909, -1032, -3087, 11132, 2236, -35, 872, 5330],
)];

/// Color calibration used for one camera model.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraColor {
    /// XYZ (D65) to camera RGB, before white balance, row-major.
    pub xyz_to_camera: [f64; 9],
    /// False when the model is not in the table and camera RGB is treated as
    /// having sRGB primaries.
    pub calibrated: bool,
}

impl CameraColor {
    pub fn for_model(model: &str) -> Self {
        match XYZ_TO_CAMERA_E4.iter().find(|(m, _)| *m == model) {
            Some((_, m)) => Self {
                xyz_to_camera: m.map(|v| v as f64 / 10000.0),
                calibrated: true,
            },
            None => Self {
                xyz_to_camera: XYZ_TO_SRGB,
                calibrated: false,
            },
        }
    }

    /// White-balanced camera RGB to linear sRGB, computed as dcraw does:
    /// linear sRGB to camera RGB through XYZ, each row scaled to sum to 1 so
    /// that sRGB white is white-balanced camera `(1, 1, 1)`, then inverted.
    /// Every row of the result therefore sums to 1 and grays stay gray.
    pub fn camera_to_srgb(&self) -> [f64; 9] {
        let mut srgb_to_camera = mul(&self.xyz_to_camera, &invert(&XYZ_TO_SRGB));
        for row in srgb_to_camera.as_chunks_mut::<3>().0 {
            let sum: f64 = row.iter().sum();
            row.iter_mut().for_each(|v| *v /= sum);
        }
        invert(&srgb_to_camera)
    }
}

fn mul(a: &[f64; 9], b: &[f64; 9]) -> [f64; 9] {
    std::array::from_fn(|i| (0..3).map(|k| a[i / 3 * 3 + k] * b[k * 3 + i % 3]).sum())
}

/// Inverse by cofactors; the matrices here are far from singular.
fn invert(m: &[f64; 9]) -> [f64; 9] {
    let cofactor = |r: usize, c: usize| {
        let (r1, r2, c1, c2) = ((r + 1) % 3, (r + 2) % 3, (c + 1) % 3, (c + 2) % 3);
        m[r1 * 3 + c1] * m[r2 * 3 + c2] - m[r1 * 3 + c2] * m[r2 * 3 + c1]
    };
    let det: f64 = (0..3).map(|c| m[c] * cofactor(0, c)).sum();
    std::array::from_fn(|i| cofactor(i % 3, i / 3) / det)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x_h2s_is_in_the_table() {
        let c = CameraColor::for_model("X-H2S");
        assert!(c.calibrated);
        assert_eq!(
            c.xyz_to_camera,
            [
                1.2836, -0.5909, -0.1032, -0.3087, 1.1132, 0.2236, -0.0035, 0.0872, 0.5330
            ]
        );
    }

    #[test]
    fn unknown_model_falls_back_to_srgb_primaries() {
        // A near miss must not pick up another body's matrix.
        for model in ["synthetic", "X-H2", ""] {
            let c = CameraColor::for_model(model);
            assert!(!c.calibrated);
            assert_eq!(c.xyz_to_camera, XYZ_TO_SRGB);
        }
    }

    #[test]
    fn camera_to_srgb_inverts_the_calibration() {
        let c = CameraColor::for_model("X-H2S");
        let m = c.camera_to_srgb();
        for row in m.as_chunks::<3>().0 {
            assert!((row.iter().sum::<f64>() - 1.0).abs() < 1e-12);
        }
        // A color sent forward (sRGB to XYZ to camera, balanced on white)
        // comes back.
        let to_camera = mul(&c.xyz_to_camera, &invert(&XYZ_TO_SRGB));
        let apply = |m: &[f64; 9], v: [f64; 3]| -> [f64; 3] {
            std::array::from_fn(|r| (0..3).map(|k| m[r * 3 + k] * v[k]).sum())
        };
        let white = apply(&to_camera, [1.0; 3]);
        let color = [0.7, 0.2, 0.05];
        let cam = apply(&to_camera, color);
        let back = apply(&m, std::array::from_fn(|k| cam[k] / white[k]));
        for k in 0..3 {
            assert!((back[k] - color[k]).abs() < 1e-12, "{back:?}");
        }
    }
}
