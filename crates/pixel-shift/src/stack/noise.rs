//! How much noise there is at which brightness, from the places without detail,
//! and values where it is the same everywhere.

use crate::stack::plane::{Plane, blur};

pub const WHITE: f32 = 65535.;
/// One gray picture out of the three evened colors, for lining up and the depth
/// map.
pub const MIX: [f32; 3] = [0.4, 0.5, 0.1];
/// Tiles of so many pixels are measured.
pub const TILE: usize = 32;
/// The blur that tells fine detail from the rest needs so many rows more; at
/// least.
pub const EDGE: usize = 16;
const FINE: f64 = 1.5;
/// What of the noise's variance is left of its fine detail, per color: the
/// noise of a merged picture is alike in neighboring pixels.
const FINE_GAIN: [f64; 3] = [0.4434075951576233, 0.4434075951576233, 0.21021762490272522];

/// Variance = a + b * level.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Noise {
    pub a: f32,
    pub b: f32,
}

/// When it can't be measured, and for lining up at half size.
pub const USUAL: [Noise; 3] = [
    Noise { a: 300., b: 0.7 },
    Noise { a: 200., b: 0.4 },
    Noise { a: 45., b: 0.3 },
];

impl Noise {
    /// Linear -> values where the noise has variance 1.
    #[inline(always)]
    pub fn even(self, x: f32) -> f32 {
        2. / self.b * (self.b * x + self.a).sqrt()
    }
}

/// Level and fine variance of a tile, infinite where something is cut off at
/// white.
pub type Tile = (f32, f32);

/// The tiles of `rows` rows of one color. a: those and `top` more above; more
/// below if there are any. Columns that don't fill a tile are left out.
pub fn tiles(a: &Plane, top: usize, rows: usize) -> Vec<Tile> {
    let soft = blur(a, FINE);
    let across = a.w / TILE;
    let mut out = Vec::with_capacity(across * (rows / TILE));
    for j in 0..rows / TILE {
        let mut sums = vec![(0f64, 0f64, false); across];
        for y in top + j * TILE..top + (j + 1) * TILE {
            let (sharp, soft) = (
                a.row(y).as_chunks::<TILE>().0,
                soft.row(y).as_chunks::<TILE>().0,
            );
            for ((s, a), b) in sums.iter_mut().zip(sharp).zip(soft) {
                s.0 += a.iter().sum::<f32>() as f64;
                s.1 += a.iter().zip(b).map(|(a, b)| (a - b) * (a - b)).sum::<f32>() as f64;
                s.2 |= a.iter().any(|v| *v > WHITE * 0.95);
            }
        }
        let n = (TILE * TILE) as f64;
        out.extend(sums.iter().map(|s| {
            (
                (s.0 / n) as f32,
                if s.2 { f32::INFINITY } else { (s.1 / n) as f32 },
            )
        }));
    }
    out
}

/// Per tile the least fine detail of all pictures: with one of them out of
/// focus there, only noise is left.
pub fn fit(color: usize, pictures: &[Vec<Tile>]) -> Noise {
    let mut all: Vec<(f64, f64)> = (0..pictures[0].len())
        .map(|i| {
            pictures
                .iter()
                .map(|p| p[i])
                .reduce(|a, b| if b.1 < a.1 { b } else { a })
                .unwrap()
        })
        // cut off at white; or at black: no noise there either, but not because
        // it is quiet
        .filter(|t| t.1.is_finite() && t.1 > 0.)
        .map(|t| (t.0 as f64, t.1 as f64 / FINE_GAIN[color]))
        .collect();
    if all.len() < 24 {
        return USUAL[color];
    }
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (each, more) = (all.len() / 12, all.len() % 12);
    let mut rest = &mut all[..];
    let mut points = vec![];
    for k in 0..12 {
        let (part, after) = rest.split_at_mut(each + (k < more) as usize);
        rest = after;
        part.sort_by(|a, b| a.1.total_cmp(&b.1));
        let quiet = &part[..part.len().min((part.len() / 4).max(3))];
        let n = quiet.len();
        points.push((
            quiet.iter().map(|q| q.0).sum::<f64>() / n as f64,
            (quiet[(n - 1) / 2].1 + quiet[n / 2].1) / 2.,
        ));
    }
    let least = points.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
    let most = points.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
    let mean = points.iter().map(|p| p.1).sum::<f64>() / 12.;
    // as many per cent everywhere
    let mut weight: Vec<f64> = points.iter().map(|p| 1. / p.1).collect();
    let (mut a, mut b) = (0., 0.);
    for _ in 0..3 {
        (a, b) = if most - least > 1. {
            line(&points, &weight)
        } else {
            (mean, 0.)
        };
        (a, b) = (a.max(1.), b.max(1e-3));
        weight = points
            .iter()
            .map(|(l, v)| 1. / (a + b * l) * if *v > 1.5 * (a + b * l) { 0.2 } else { 1. })
            .collect();
    }
    Noise {
        a: a as f32,
        b: b as f32,
    }
}

/// a + b x with the least squares of weight * error.
fn line(p: &[(f64, f64)], weight: &[f64]) -> (f64, f64) {
    let w = || weight.iter().map(|w| w * w);
    let n: f64 = w().sum();
    let (x, y) = (
        w().zip(p).map(|(w, p)| w * p.0).sum::<f64>() / n,
        w().zip(p).map(|(w, p)| w * p.1).sum::<f64>() / n,
    );
    let xx: f64 = w().zip(p).map(|(w, p)| w * (p.0 - x).powi(2)).sum();
    let xy: f64 = w().zip(p).map(|(w, p)| w * (p.0 - x) * (p.1 - y)).sum();
    (y - xy / xx * x, xy / xx)
}
