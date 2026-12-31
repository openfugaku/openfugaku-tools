//! The camera's own corrections for the lens's distortion and vignetting, from
//! the tables in the RAF (Fuji directory, 0xf00b and 0xf010), as opcodes that a
//! DNG reader applies: the samples in the DNG stay as they were measured. All
//! colors get the same geometry; the color fringes are `crate::solve::fringes`.
//!
//! A table holds a number, n radii and n percentages. Radius 1 is the corner of
//! the picture (the first number is its distance in px from the middle, divided
//! by n). What the cameras make of them was measured on nine lenses against
//! their JPEGs, and one rule fits them all:
//! - between the radii the values follow a smooth curve in r^2 (cubic spline,
//!   flat in the middle of the picture, where they are 0 or 100 %);
//! - distortion d: the picture at r comes from zoom * r * (1 + STRENGTH *
//!   d(r));
//! - the zoom is the largest at which no place on the edge of the picture is
//!   read outside of the frame;
//! - vignetting v: the light that is left at r before the distortion is
//!   corrected, so the gain there is 1 / v(r).

use crate::solve::warp::cholesky;
use fujimod_multishot::raf::Raf;

/// How much of the table's distortion the camera takes out: each lens by itself
/// asks for 0.945 to 0.96. Why it isn't 1 is not known.
const STRENGTH: f64 = 0.952;
/// Radii at which the opcodes are fitted.
const AT: usize = 400;

/// Table values over the square of the radius, as a cubic spline: level at 0,
/// straight at the last radius, constant beyond it.
struct Table {
    r2: Vec<f64>,
    v: Vec<f64>,
    /// second derivatives at the radii
    bend: Vec<f64>,
}

impl Table {
    /// `zero` is the value in the middle, in %. None if the values don't have
    /// that layout, or if they say that nothing is to be done.
    fn read(t: &[f64], zero: f64) -> Option<Self> {
        let n = t.len().checked_sub(1)? / 2;
        if n < 3 || t.len() != 2 * n + 1 {
            return None;
        }
        let (mut r, mut v) = t[1..].split_at(n);
        // bodies with 24 MP and less also give the middle
        if r[0] == 0. && v[0] == zero {
            (r, v) = (&r[1..], &v[1..]);
        }
        if r[0] <= 0.
            || r[r.len() - 1] < 1.
            || r.windows(2).any(|r| r[1] <= r[0])
            || v.iter().all(|&v| v == zero)
            || v.iter().any(|v| !(-50. ..=150.).contains(v))
        {
            return None;
        }
        let r2: Vec<f64> = std::iter::once(0.).chain(r.iter().map(|r| r * r)).collect();
        let v: Vec<f64> = std::iter::once(zero)
            .chain(v.iter().copied())
            .map(|v| v / 100.)
            .collect();
        // slopes agree at every radius: a tridiagonal system for the second
        // derivatives, solved from the outside in
        let n = r2.len();
        let step = |i: usize| (r2[i + 1] - r2[i], (v[i + 1] - v[i]) / (r2[i + 1] - r2[i]));
        let (mut part, mut rest) = (vec![0.; n], vec![0.; n]);
        for i in (0..n - 1).rev() {
            let (h, slope) = step(i);
            let (h0, slope0) = if i > 0 { step(i - 1) } else { (0., 0.) };
            let d = 2. * (h0 + h) - h * part[i + 1];
            part[i] = h0 / d;
            rest[i] = (6. * (slope - slope0) - h * rest[i + 1]) / d;
        }
        let mut bend = vec![rest[0]; n];
        (1..n).for_each(|i| bend[i] = rest[i] - part[i] * bend[i - 1]);
        Some(Self { r2, v, bend })
    }
    fn at(&self, r: f64) -> f64 {
        let last = self.v.len() - 1;
        let x = (r * r).min(self.r2[last]);
        let k = self.r2.partition_point(|&q| q <= x).clamp(1, last);
        let h = self.r2[k] - self.r2[k - 1];
        let (a, b) = ((self.r2[k] - x) / h, (x - self.r2[k - 1]) / h);
        a * self.v[k - 1]
            + b * self.v[k]
            + ((a * a * a - a) * self.bend[k - 1] + (b * b * b - b) * self.bend[k]) * h * h / 6.
    }
}

/// c for which sum c[i] * x[i] comes as close to y as possible everywhere:
/// least squares, again and again with more weight where it is off most. Also
/// the largest difference.
fn closest(rows: &[(Vec<f64>, f64)]) -> Option<(Vec<f64>, f64)> {
    let n = rows[0].0.len();
    let mut w = vec![1. / rows.len() as f64; rows.len()];
    let mut best: Option<(Vec<f64>, f64)> = None;
    for _ in 0..200 {
        let (mut m, mut g) = (vec![0.; n * n], vec![0.; n]);
        for ((x, y), w) in rows.iter().zip(&w) {
            for i in 0..n {
                g[i] += w * x[i] * y;
                (0..n).for_each(|j| m[i * n + j] += w * x[i] * x[j]);
            }
        }
        let c = cholesky(n, &m, &g)?;
        let off: Vec<f64> = rows
            .iter()
            .map(|(x, y)| (x.iter().zip(&c).map(|(x, c)| x * c).sum::<f64>() - y).abs())
            .collect();
        let most = off.iter().copied().fold(0., f64::max);
        if best.as_ref().is_none_or(|b| most < b.1) {
            best = Some((c, most));
        }
        w.iter_mut()
            .zip(&off)
            .for_each(|(w, d)| *w *= d + 1e-3 * most + 1e-15);
        let all: f64 = w.iter().sum();
        w.iter_mut().for_each(|w| *w /= all);
    }
    best
}

/// The corrections for a whole frame, over the way r to its corner.
#[derive(Clone, Debug, Default)]
pub struct Lens {
    /// The picture at r comes from r * (w0 + w1 r^2 + w2 r^4 + w3 r^6).
    pub warp: Option<[f64; 4]>,
    /// Gain 1 + g0 r^2 + ... + g4 r^10.
    pub gain: Option<[f64; 5]>,
    /// What the opcodes' few numbers miss at most: part of the way to the
    /// corner, and gain.
    pub warp_off: f64,
    pub gain_off: f64,
}

impl Lens {
    /// The tables of a RAF, for its whole picture. Without tables, or if they
    /// say that there is nothing to do, there are no corrections.
    pub fn new(raf: &Raf) -> Self {
        Self::from_tables(
            &raf.lens.distortion,
            &raf.lens.vignetting,
            raf.active.width as f64,
            raf.active.height as f64,
        )
    }

    /// For a frame of w x h.
    pub fn from_tables(distortion: &[f64], vignetting: &[f64], w: f64, h: f64) -> Self {
        let corner = w.hypot(h);
        let rs = || (1..=AT).map(|i| i as f64 / AT as f64);
        let mut out = Self::default();
        if let Some(t) = Table::read(distortion, 0.) {
            let read = |r: f64| 1. + STRENGTH * t.at(r);
            // places along two sides of the frame
            let zoom = 1.
                / (0..=AT)
                    .map(|i| i as f64 / AT as f64)
                    .map(|u| read((w * u).hypot(h) / corner).max(read(w.hypot(h * u) / corner)))
                    .fold(0., f64::max);
            let rows: Vec<_> = rs()
                .map(|r| {
                    (
                        (0..4).map(|i| r.powi(2 * i + 1)).collect(),
                        zoom * r * read(r),
                    )
                })
                .collect();
            if let Some((c, off)) = closest(&rows) {
                (out.warp, out.warp_off) = (Some(std::array::from_fn(|i| c[i])), off);
            }
        }
        if let Some(t) = Table::read(vignetting, 100.).filter(|t| rs().all(|r| t.at(r) > 0.05)) {
            let rows: Vec<_> = rs()
                .map(|r| ((1..=5).map(|i| r.powi(2 * i)).collect(), 1. / t.at(r) - 1.))
                .collect();
            if let Some((c, off)) = closest(&rows) {
                (out.gain, out.gain_off) = (Some(std::array::from_fn(|i| c[i])), off);
            }
        }
        out
    }

    pub fn is_none(&self) -> bool {
        self.warp.is_none() && self.gain.is_none()
    }

    /// OpcodeList3 for a picture that is the part `area` (x, y, width, height)
    /// of a frame of `full` px. An opcode can't have its center outside of the
    /// picture (Adobe's readers refuse the whole file then), so for such a part
    /// this is an error.
    pub fn opcodes(&self, area: [usize; 4], full: [usize; 2]) -> Result<Vec<u8>, String> {
        let [x, y, w, h] = area.map(|v| v as f64);
        let (mx, my) = (full[0] as f64 / 2., full[1] as f64 / 2.);
        let c = [(mx - x) / w, (my - y) / h];
        if c.iter().any(|c| !(0. ..=1.).contains(c)) {
            return Err(
                "the middle of the frame lies outside of this part of it, and a DNG can't say that"
                    .into(),
            );
        }
        // an opcode measures the radius by the picture's corner that is
        // furthest from the center
        let s = (mx - x).max(x + w - mx).hypot((my - y).max(y + h - my)) / mx.hypot(my);
        let mut list = vec![];
        let mut add = |id: u32, params: Vec<u8>| {
            // since DNG 1.3; flag 1: a reader that doesn't know it may leave it
            // out. Flag 2 (leave it out in previews) would let the picture
            // jump.
            [id, 0x0103_0000, 1, params.len() as u32]
                .iter()
                .for_each(|v| list.extend_from_slice(&v.to_be_bytes()));
            list.extend_from_slice(&params);
        };
        let be = |v: &[f64]| v.iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<u8>>();
        let mut n = 0u32;
        if let Some(g) = self.gain {
            let g: Vec<f64> = g
                .iter()
                .enumerate()
                .map(|(i, g)| g * s.powi(2 * i as i32 + 2))
                .chain(c)
                .collect();
            add(3, be(&g));
            n += 1;
        }
        if let Some(k) = self.warp {
            // one set for all colors; no tangential part
            let k: Vec<f64> = k
                .iter()
                .enumerate()
                .map(|(i, k)| k * s.powi(2 * i as i32))
                .chain([0., 0.])
                .chain(c)
                .collect();
            add(1, [&1u32.to_be_bytes()[..], &be(&k)].concat());
            n += 1;
        }
        Ok([&n.to_be_bytes()[..], &list].concat())
    }

    /// In words, for a frame whose corner is `corner` px from the middle.
    pub fn describe(&self, corner: f64) -> String {
        let mut s = vec![];
        if let Some(k) = self.warp {
            let at =
                |r: f64| (((k[3] * r * r + k[2]) * r * r + k[1]) * r * r + k[0] - 1.) * r * corner;
            s.push(format!(
                "distortion {:+.1} {:+.1} {:+.1} px at 25 / 50 / 100 % of the way to the corner \
                 (a DNG can say that to within {:.2} px)",
                at(0.25),
                at(0.5),
                at(1.),
                self.warp_off * corner
            ));
        }
        if let Some(g) = self.gain {
            s.push(format!(
                "vignetting: gain {:.3} in the corner, within {:.3} of the table",
                1. + g.iter().sum::<f64>(),
                self.gain_off
            ));
        }
        s.join("; ")
    }
}
