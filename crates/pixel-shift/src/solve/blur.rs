//! The lens's real blur of red and blue over the frame, against green: a
//! Gaussian that differs along and across the radius, with a skew along it.
//!
//! What can be known from the frames alone is how much MORE blurred one color
//! is than another: wherever detail is gray, red, green and blue saw the same
//! picture. How blurred green itself is cannot be known (a soft subject looks
//! the same), so green keeps the round `Optics::lens` that is assumed for
//! everything, and red and blue get theirs plus the measured difference:
//! afterwards they are as sharp as green, not sharper.
//!
//! Measuring: on the tiles of `fringes::measure`, green (as seen) is blurred
//! until it explains the red and blue photosites themselves, in windows of 40
//! px that each have their own level, tilt and amount of color. Only windows
//! with gray detail that green explains down to the finest parts count: print
//! mixes its colors from dots that lie side by side, and those look like a blur
//! of one color against the other. A law with few numbers per color goes
//! through the tiles. It is part of `Fringes`, because the two belong together:
//! a lopsided blur looks like a shift, so the law of the shift is corrected.
//!
//! What is hardly known is hardly used (`certain`): with few tiles, or tiles
//! that disagree, red and blue stay as they are.

use crate::solve::fft2::{C32, Fft2, freq};
use crate::solve::fringes::{self, Fringes, TERMS};
use crate::solve::samples::{Gather, Pick, Samples, Tile};
use crate::solve::solver::Optics;
use crate::solve::warp::cholesky;
use rayon::prelude::*;
use std::f64::consts::PI;

/// The blur of one color at one place, without the photosite's own.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct Shape {
    /// Unit vector along the radius.
    pub dir: [f64; 2],
    /// Variances (px^2) along the radius and across it.
    pub along: f64,
    pub across: f64,
    /// Third moment along the radius (px^3).
    pub third: f64,
}

impl Shape {
    /// Transfer at a frequency (periods per photosite, x and y): amount and
    /// phase.
    #[inline(always)]
    pub fn at(&self, fx: f64, fy: f64) -> (f64, f64) {
        let (m, p) = self.exponent(fx, fy);
        (m.exp(), p)
    }
    #[inline(always)]
    fn exponent(&self, fx: f64, fy: f64) -> (f64, f64) {
        let (a, b) = (
            fx * self.dir[0] + fy * self.dir[1],
            fy * self.dir[0] - fx * self.dir[1],
        );
        (
            -2. * PI * PI * (self.along * a * a + self.across * b * b),
            (2. * PI * a).powi(3) * self.third / 6.,
        )
    }
    /// With the photosite's own blur, on the (transposed) half spectrum of an n
    /// x n picture with `scale` samples per photosite.
    pub fn fill(&self, n: usize, scale: f64, out: &mut [C32]) {
        let sinc = |x: f64| {
            if x == 0. {
                1.
            } else {
                (PI * x).sin() / (PI * x)
            }
        };
        for (i, row) in out.chunks_exact_mut(n).enumerate() {
            let fx = i as f64 / n as f64 * scale;
            for (j, h) in row.iter_mut().enumerate() {
                let fy = freq(j, n) * scale;
                let (m, p) = self.at(fx, fy);
                let m = m * sinc(fx) * sinc(fy);
                // the picture is real, so the highest frequency has no phase
                *h = C32::new(
                    (m * p.cos()) as f32,
                    if 2 * i == n || 2 * j == n {
                        0.
                    } else {
                        (m * p.sin()) as f32
                    },
                );
            }
        }
    }
}

/// A color's fine detail is lifted by at most this factor to become as sharp as
/// green. What the lens left less of is mostly noise and errors of the measured
/// blur, and at a hard bright edge it comes out as ripples.
pub const LIFT: f64 = 3.;

impl Shape {
    /// What keeps a sharpened picture within `LIFT`, on the same spectrum: 1
    /// where this blur takes no more than the round one of `lens` px, and
    /// falling with it where it leaves next to nothing.
    pub fn hold(&self, n: usize, scale: f64, lens: f64) -> Vec<f32> {
        let extra = Self {
            along: self.along - lens * lens,
            across: self.across - lens * lens,
            ..*self
        };
        let c = 1. / (LIFT * LIFT - 1.);
        (0..n * (n / 2 + 1))
            .map(|z| {
                let e2 = (2.
                    * extra
                        .exponent((z / n) as f64 / n as f64 * scale, freq(z % n, n) * scale)
                        .0)
                    .exp();
                ((e2 * (1. + c) / (e2 + c)).sqrt().min(1.)) as f32
            })
            .collect()
    }

    /// What this blur does more than another one, on the same spectrum.
    pub fn beyond<'a>(
        &'a self,
        other: &'a Self,
        n: usize,
        scale: f64,
    ) -> impl Iterator<Item = C32> + 'a {
        (0..n * (n / 2 + 1)).map(move |z| {
            let (i, j) = (z / n, z % n);
            let (fx, fy) = (i as f64 / n as f64 * scale, freq(j, n) * scale);
            let (s, p) = self.exponent(fx, fy);
            let (t, q) = other.exponent(fx, fy);
            let (m, p) = (
                (s - t).exp() as f32,
                if 2 * i == n || 2 * j == n {
                    0.
                } else {
                    (p - q) as f32
                },
            );
            C32::new(m * p.cos(), m * p.sin())
        })
    }
}

/// Unknowns: variances (constant, two terms of the tilt, then r^2, r^4 and two
/// decenterd terms along and the same across), third moment (r^3, r^5).
const N: usize = 11;
const N3: usize = 2;

/// How much more blurred a color is than green (variances, px^2, and the third
/// moment along the radius, px^3).
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize)]
pub struct Law {
    pub c: [f64; N],
    pub third: [f64; N3],
}

fn columns(u: f64, v: f64) -> ([f64; N], [f64; N]) {
    let r2 = u * u + v * v;
    (
        [1., u, v, r2, r2 * r2, u * r2, v * r2, 0., 0., 0., 0.],
        [1., u, v, 0., 0., 0., 0., r2, r2 * r2, u * r2, v * r2],
    )
}

fn columns3(r: f64) -> [f64; N3] {
    [r.powi(3), r.powi(5)]
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

impl Law {
    /// Along, across, third moment; u, v: place against the center, 1 = the
    /// corner's distance.
    pub fn at(&self, u: f64, v: f64) -> (f64, f64, f64) {
        // the law ends at the corner, tiles may reach a little further
        let s = 1. / u.hypot(v).max(1.);
        let (u, v) = (u * s, v * s);
        let (a, b) = columns(u, v);
        (
            dot(&a, &self.c),
            dot(&b, &self.c),
            dot(&columns3(u.hypot(v)), &self.third),
        )
    }
}

impl Fringes {
    /// The blur of color k around a place (photosites), if it is not the round
    /// one of `lens` px.
    pub fn shape(&self, k: usize, x: f64, y: f64, lens: f64) -> Option<Shape> {
        if self.blur[k] == Law::default() {
            return None;
        }
        let (dx, dy) = (x - self.cx, y - self.cy);
        let (along, across, third) = self.blur[k].at(dx / self.corner, dy / self.corner);
        let (along, across) = (
            (along + lens * lens).max(0.),
            (across + lens * lens).max(0.),
        );
        // no picture of a point is more lopsided than about this
        let most = 2.5 * along.powf(1.5);
        let r = dx.hypot(dy).max(1e-9);
        Some(Shape {
            dir: [dx / r, dy / r],
            along,
            across,
            third: third.clamp(-most, most),
        })
    }
}

/// What one tile says about one color.
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct Spot {
    pub tile: usize,
    pub x: f64,
    pub y: f64,
    /// Variance against green along, across and mixed (px^2), third moment
    /// along (px^3), what is left of the shift (px).
    pub v: [f64; 6],
    pub sigma: [f64; 6],
    pub windows: usize,
    /// Weight that the robust fit left it (1 = full).
    pub weight: f64,
}

const SIDE: f64 = 40.;
/// Unknowns of a tile: variances along, across, mixed, third moment, shift x,
/// y. Of a window: level, tilt x and y, amount of green.
const U: usize = 6;
const V: usize = 4;
/// Pull towards 0 (one sigma).
const LOOSE: [f64; U] = [1.5, 1.5, 0.3, 5., 0.3, 0.3];
/// Largest gain where green has to be sharpened to look like a sharper color.
const GAIN: f64 = 2.5;

/// Color k on tile t: `green` as seen there. `gray`: change of the color per
/// change of green of gray detail.
fn look(
    g: &Gather,
    o: &Optics,
    (index, t): (usize, &Tile),
    k: usize,
    green: &[f32],
    gray: f64,
) -> Option<Spot> {
    let (mut s, mut clipped) = (Samples::default(), Samples::default());
    s.collect(g, t, k, Pick::All, true, &mut clipped);
    let n = t.n;
    let edge = (n as f64 / 16. / t.scale).max(12.) + 4.;
    let count = ((n as f64 / t.scale - 2. * edge) / SIDE + 1e-9) as usize;
    let mid = t.site((t.ox + n as i64 / 2) as f64 - 0.5);
    let mid = [mid, t.site((t.oy + n as i64 / 2) as f64 - 0.5)];
    let f = Fringes::none(g.stack.w, g.stack.h);
    let r = (mid[0] - f.cx).hypot(mid[1] - f.cy).max(1e-9);
    let dir = [(mid[0] - f.cx) / r, (mid[1] - f.cy) / r];
    // photosites by window
    let mut by: Vec<Vec<usize>> = vec![vec![]; count * count];
    let place = |at: u32, f: [u16; 2]| {
        let p = |i: usize, f: u16| (i as f64 + 1.5 + f as f64 / 1024.) / t.scale - edge;
        (
            p(at as usize % n, f[0]) / SIDE,
            p(at as usize / n, f[1]) / SIDE,
        )
    };
    let window = |(x, y): (f64, f64)| {
        (x >= 0. && y >= 0. && x < count as f64 && y < count as f64)
            .then_some(y as usize * count + x as usize)
    };
    for i in 0..s.len() {
        if let Some(j) = window(place(s.at[i], s.frac[i])) {
            by[j].push(i);
        }
    }
    let mut white = vec![0usize; count * count];
    clipped
        .at
        .iter()
        .zip(&clipped.frac)
        .filter_map(|(&a, &f)| window(place(a, f)))
        .for_each(|j| white[j] += 1);
    let windows: Vec<Vec<usize>> = by
        .into_iter()
        .zip(white)
        .filter(|(b, w)| b.len() >= 300 && 500 * w <= b.len())
        .map(|(b, _)| b)
        .collect();
    if windows.len() < 4 {
        return None;
    }

    let mut fft = Fft2::new(&o.plans);
    let (mut work, mut spec) = (green.to_vec(), vec![C32::new(0., 0.); n * o.plans.nf]);
    fft.forward(&mut work, &mut spec);
    // per frequency: along and across the radius, how much of it is fine detail
    // (finer than a Gaussian of 1.5 px)
    struct Step {
        x: f64,
        y: f64,
        a: f64,
        b: f64,
        fine: f32,
        /// The highest frequency has no phase in a real picture.
        last: bool,
    }
    let steps: Vec<Step> = (0..spec.len())
        .map(|z| {
            let (i, j) = (z / n, z % n);
            let (x, y) = (i as f64 / n as f64 * t.scale, freq(j, n) * t.scale);
            let f = x.hypot(y);
            Step {
                x,
                y,
                a: x * dir[0] + y * dir[1],
                b: y * dir[0] - x * dir[1],
                fine: (1. - (-4.5 * PI * PI * f * f).exp()) as f32,
                last: 2 * i == n || 2 * j == n,
            }
        })
        .collect();
    let mut x = [0f64; U];
    let mut out = None;
    for round in 0..9 {
        // green blurred by x, and how it changes with the variances and the
        // third moment (filled in the order of `steps`: a^2, b^2, a b, a^3 with
        // a quarter turn, the fine part)
        let mut now = spec.clone();
        for (h, f) in now.iter_mut().zip(&steps) {
            let m = (-2. * PI * PI * (x[0] * f.a * f.a + x[1] * f.b * f.b + 2. * x[2] * f.a * f.b))
                .exp()
                .min(GAIN)
                / (n * n) as f64;
            let q = (2. * PI * f.a).powi(3) / 6. * x[3] - 2. * PI * (f.x * x[4] + f.y * x[5]);
            *h *= if f.last {
                C32::new((m * q.cos()) as f32, 0.)
            } else {
                C32::new((m * q.cos()) as f32, (m * q.sin()) as f32)
            };
        }
        let maps: Vec<Vec<f32>> = (0..6)
            .map(|z| {
                let two = -2. * PI * PI;
                let mut p: Vec<C32> = now
                    .iter()
                    .zip(&steps)
                    .map(|(h, f)| match z {
                        0 => *h,
                        1 => h * (two * f.a * f.a) as f32,
                        2 => h * (two * f.b * f.b) as f32,
                        3 => h * (2. * two * f.a * f.b) as f32,
                        4 if f.last => C32::new(0., 0.),
                        4 => C32::new(-h.im, h.re) * ((2. * PI * f.a).powi(3) / 6.) as f32,
                        _ => h * f.fine,
                    })
                    .collect();
                let mut m = vec![0f32; n * n];
                fft.inverse(&mut p, &mut m);
                m
            })
            .collect();
        let mut read: Vec<Vec<f32>> = vec![];
        for m in &maps {
            let mut v = vec![0f32; s.len()];
            s.read(&o.table, n, m, &mut v);
            read.push(v);
        }
        let (mut m, mut r) = (vec![0f64; U * U], vec![0f64; U]);
        let mut scores: Vec<[f64; U]> = vec![];
        for w in &windows {
            // rows: value, weight, the window's own columns, the common ones
            // per amount of green
            let level = w.iter().map(|&i| s.v[i] as f64).sum::<f64>() / w.len() as f64;
            let rows: Vec<(f64, f64, [f64; V], [f64; U], f64)> = w
                .iter()
                .map(|&i| {
                    let [_, gx, gy] = s.slope(&o.table, n, &maps[0], i);
                    let (px, py) = place(s.at[i], s.frac[i]);
                    let v = s.v[i] as f64;
                    let weight = 1. / (1. / s.w[i] as f64 + (0.02 * v).powi(2));
                    // looking further by d means the picture lies back by d
                    (
                        v,
                        weight,
                        [
                            level,
                            level * (px.fract() - 0.5),
                            level * (py.fract() - 0.5),
                            read[0][i] as f64,
                        ],
                        [
                            read[1][i] as f64,
                            read[2][i] as f64,
                            read[3][i] as f64,
                            read[4][i] as f64,
                            -gx as f64 * t.scale,
                            -gy as f64 * t.scale,
                        ],
                        read[5][i] as f64,
                    )
                })
                .collect();
            let Some((own, amount, flat)) = nuisance(&rows) else {
                continue;
            };
            // the window's columns taken out of the common ones and of the
            // values
            let (mut nn, mut nc, mut cc, mut nv, mut cv, mut left, mut fine) = (
                [0f64; V * V],
                [0f64; V * U],
                [0f64; U * U],
                [0f64; V],
                [0f64; U],
                0.,
                0.,
            );
            for (v, w, a, c, f) in &rows {
                let e = v - dot(a, &own);
                left += w * e * e;
                fine += w * (amount * f).powi(2);
                for i in 0..V {
                    nv[i] += w * a[i] * e;
                    (0..V).for_each(|j| nn[i * V + j] += w * a[i] * a[j]);
                    (0..U).for_each(|j| nc[i * U + j] += w * a[i] * c[j] * amount);
                }
                for i in 0..U {
                    cv[i] += w * c[i] * amount * e;
                    (0..U).for_each(|j| cc[i * U + j] += w * c[i] * c[j] * amount * amount);
                }
            }
            (0..V).for_each(|i| nn[i * V + i] *= 1. + 1e-9);
            let mut score = cv;
            for j in 0..U {
                let col: Vec<f64> = (0..V).map(|i| nc[i * U + j]).collect();
                let Some(z) = cholesky(V, &nn, &col) else {
                    continue;
                };
                score[j] -= dot(&z, &nv);
                for i in 0..U {
                    cc[i * U + j] -= (0..V).map(|l| nc[l * U + i] * z[l]).sum::<f64>();
                }
            }
            // gray, and explained by green down to the fine parts
            let count = rows.len() as f64;
            let (left, fine) = (left / count, fine / count);
            if amount <= 0. || flat / count < 1.3 || fine < 0.5 {
                continue;
            }
            let over = |v: f64, free: f64, scale: f64| ((v - free).max(0.) / scale).powi(2);
            // in the first rounds the blur itself is still in what is left
            let part = if round < 3 { 0.5 } else { 1. };
            let own = (-0.5
                * (over((amount / gray).ln().abs(), 0.03, 0.1)
                    + part * over((left - 1.).max(0.) / fine, 0.05, 0.1)))
            .exp();
            if own < 0.01 {
                continue;
            }
            // a window full of edges knows more than others, but not without
            // end
            let own = own / left.max(1.);
            for i in 0..U {
                r[i] += own * score[i];
                (0..U).for_each(|j| m[i * U + j] += own * cc[i * U + j]);
            }
            scores.push(score.map(|v| v * own));
        }
        if scores.len() < 4 {
            return None;
        }
        for i in 0..U {
            m[i * U + i] += 1. / LOOSE[i].powi(2);
            r[i] -= x[i] / LOOSE[i].powi(2);
        }
        let step = cholesky(U, &m, &r)?;
        // error bars from what whole windows ask for together
        let mut sigma = [0f64; U];
        for (i, sigma) in sigma.iter_mut().enumerate() {
            let one: Vec<f64> = (0..U).map(|j| (i == j) as u8 as f64).collect();
            let c = cholesky(U, &m, &one)?;
            *sigma = (scores.iter().map(|q| dot(q, &c).powi(2)).sum::<f64>() * scores.len() as f64
                / (scores.len() as f64 - 2.)
                + c[i])
                .sqrt();
        }
        let short = (0.6 / step[..3].iter().map(|v| v.abs()).fold(1e-9, f64::max))
            .min(3. / step[3].abs().max(1e-9))
            .min(1.);
        x.iter_mut().zip(&step).for_each(|(x, d)| *x += short * d);
        out = Some(Spot {
            tile: index,
            x: mid[0],
            y: mid[1],
            v: x,
            sigma,
            windows: scores.len(),
            weight: 1.,
        });
        if round > 3 && step.iter().zip(&sigma).all(|(d, s)| d.abs() < 0.2 * s) {
            break;
        }
    }
    out.filter(|s| {
        s.v.iter().chain(&s.sigma).all(|v| v.is_finite()) && s.sigma[0] < 0.5 && s.sigma[1] < 0.5
    })
}

/// The window's own columns alone: their amounts, that of green, and the misfit
/// without green.
#[allow(clippy::type_complexity)]
fn nuisance(rows: &[(f64, f64, [f64; V], [f64; U], f64)]) -> Option<([f64; V], f64, f64)> {
    let fit = |n: usize| {
        let (mut m, mut g) = (vec![0f64; n * n], vec![0f64; n]);
        for (v, w, a, _, _) in rows {
            for i in 0..n {
                g[i] += w * a[i] * v;
                (0..n).for_each(|j| m[i * n + j] += w * a[i] * a[j]);
            }
        }
        (0..n).for_each(|i| m[i * n + i] *= 1. + 1e-9);
        cholesky(n, &m, &g)
    };
    let (three, all) = (fit(3)?, fit(V)?);
    let flat = rows
        .iter()
        .map(|(v, w, a, _, _)| w * (v - dot(&three, &a[..3])).powi(2))
        .sum();
    Some((std::array::from_fn(|i| all[i]), all[3], flat))
}

/// What came out for one color.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Found {
    /// The law that is used (after `certain`).
    pub law: Law,
    /// As measured, at `AT` parts of the way to the corner, the decenterd terms
    /// left out: variance along, across, third moment, and their uncertainties.
    pub at: Vec<[f64; 6]>,
    /// The same three numbers of `law`.
    pub used: Vec<[f64; 3]>,
    pub tiles: usize,
    /// What whole tiles miss the law by (px^2).
    pub scatter: f64,
    pub gray: f64,
    /// What the law of the fringes has to change now that the lopsided blur is
    /// no longer taken for a shift.
    pub shift: fringes::Law,
    /// How far that moves the corner outwards (px).
    pub moved: f64,
    pub spots: Vec<Spot>,
}

pub const AT: [f64; 5] = [0., 0.25, 0.5, 0.75, 0.9];

/// How large the terms of a law may be (one sigma, px^2 in the corner):
/// constant, tilt, r^2 and r^4, decenterd terms.
const PULL: [f64; N] = [1., 0.3, 0.3, 3., 3., 0.5, 0.5, 2., 2., 0.5, 0.5];
const PULL3: [f64; N3] = [10., 10.];

/// The law through all tiles, robust.
pub fn fit(spots: &mut [Spot], b: &Fringes, gray: f64) -> Option<Found> {
    let place = |s: &Spot| ((s.x - b.cx) / b.corner, (s.y - b.cy) / b.corner);
    let mut scatter = 0.1;
    // the law bends towards the tiles, so few of them miss it by less than they
    // are wrong
    let values = 2. * spots.len() as f64;
    let few = values / (values - N as f64).max(1.);
    let (mut x, mut m) = (vec![0.; N], vec![]);
    for _ in 0..30 {
        let mut g = vec![0.; N];
        m = vec![0.; N * N];
        (0..N).for_each(|i| m[i * N + i] = PULL[i].powi(-2));
        for s in spots.iter() {
            let (u, v) = place(s);
            let (a, c) = columns(u, v);
            for (row, z) in [(a, 0), (c, 1)] {
                let w = s.weight / (s.sigma[z].powi(2) + scatter * scatter);
                for i in 0..N {
                    g[i] += w * row[i] * s.v[z];
                    (0..N).for_each(|j| m[i * N + j] += w * row[i] * row[j]);
                }
            }
        }
        x = cholesky(N, &m, &g)?;
        let miss: Vec<[f64; 2]> = spots
            .iter()
            .map(|s| {
                let (u, v) = place(s);
                let (a, c) = columns(u, v);
                [s.v[0] - dot(&a, &x), s.v[1] - dot(&c, &x)]
            })
            .collect();
        // the scatter at which half of the misses lie within the median of a
        // Gaussian
        let mut all: Vec<f64> = miss
            .iter()
            .zip(spots.iter())
            .flat_map(|(e, s)| [0, 1].map(|i| (e[i].powi(2) / 0.455 - s.sigma[i].powi(2)).max(0.)))
            .collect();
        if all.is_empty() {
            break;
        }
        all.sort_by(f64::total_cmp);
        scatter = (all[all.len() / 2] * few).sqrt().clamp(0.03, 2.);
        for (s, e) in spots.iter_mut().zip(&miss) {
            let far: f64 = (0..2)
                .map(|i| e[i].powi(2) / (s.sigma[i].powi(2) + scatter * scatter))
                .sum();
            s.weight = (5. / (3. + far)).min(1.);
        }
    }
    let (mut m3, mut g3) = (vec![0.; N3 * N3], vec![0.; N3]);
    (0..N3).for_each(|i| m3[i * N3 + i] = PULL3[i].powi(-2));
    for s in spots.iter() {
        let (u, v) = place(s);
        let row = columns3(u.hypot(v));
        let w = s.weight / (s.sigma[3].powi(2) + 0.25 + (0.3 * s.v[3]).powi(2));
        for i in 0..N3 {
            g3[i] += w * row[i] * s.v[3];
            (0..N3).for_each(|j| m3[i * N3 + j] += w * row[i] * row[j]);
        }
    }
    let y = cholesky(N3, &m3, &g3)?;
    let known = |m: &[f64], x: &[f64], row: &[f64]| {
        [
            dot(row, x),
            cholesky(x.len(), m, row).map_or(f64::INFINITY, |c| dot(&c, row).max(0.).sqrt()),
        ]
    };
    // over the radius, without the decenterd terms, which change sign with the
    // direction
    let round = |r: f64| {
        let (mut a, mut c) = columns(r, 0.);
        [1, 5, 9].iter().for_each(|&i| (a[i], c[i]) = (0., 0.));
        (a, c, columns3(r))
    };
    let at = AT
        .iter()
        .map(|&r| {
            let (a, c, z) = round(r);
            let ([a, ea], [c, ec], [z, ez]) =
                (known(&m, &x, &a), known(&m, &x, &c), known(&m3, &y, &z));
            [a, c, z, ea, ec, ez]
        })
        .collect();

    // the laws again, through what is certain of them all over the frame
    let (z, mz) = shift(spots, b)?;
    let (mut variance, mut third, mut moves) =
        (Refit::new(N), Refit::new(N3), Refit::new(fringes::N));
    for i in 0..13 * 9 {
        let (px, py) = (b.cx * (i % 13) as f64 / 6., b.cy * (i / 13) as f64 / 4.);
        let (u, v) = ((px - b.cx) / b.corner, (py - b.cy) / b.corner);
        let (a, c) = columns(u, v);
        for row in [a, c] {
            let [value, e] = known(&m, &x, &row);
            // of one place, the law says no more than tiles agree with it
            let e = e.hypot(scatter);
            variance.add(&row, value * certain(value, e), e);
        }
        let row = columns3(u.hypot(v));
        let [value, e] = known(&m3, &y, &row);
        third.add(&row, value * certain(value, e), e);
        for row in fringes::columns(b, px, py) {
            let [value, e] = known(&mz, &z, &row);
            moves.add(&row, value * certain(value, e), e);
        }
    }
    let (x, y, s) = (variance.solve()?, third.solve()?, moves.solve()?);
    let law = Law {
        c: std::array::from_fn(|i| x[i]),
        third: std::array::from_fn(|i| y[i]),
    };
    let shift = fringes::Law {
        c: std::array::from_fn(|i| s[i] / b.corner),
        k: [s[TERMS], s[TERMS + 1]],
        q: [s[TERMS + 2], s[TERMS + 3]],
    };
    let used = AT
        .iter()
        .map(|&r| round(r))
        .map(|(a, c, z)| [dot(&a, &x), dot(&c, &x), dot(&z, &y)])
        .collect();
    let moved = shift.c.iter().sum::<f64>() * b.corner;
    Some(Found {
        law,
        at,
        used,
        tiles: spots.len(),
        scatter,
        gray,
        shift,
        moved,
        spots: spots.to_vec(),
    })
}

/// The part of a measured difference that is used, given its uncertainty:
/// nearly all of a clear one, nothing of one within its error bar. (The square
/// of a measured value is on average that of the true one plus that of the
/// error: James and Stein's rule.)
fn certain(value: f64, error: f64) -> f64 {
    if error.is_finite() && value.abs() > error {
        1. - (error / value).powi(2)
    } else {
        0.
    }
}

/// Least squares for the coefficients of a law.
struct Refit {
    n: usize,
    m: Vec<f64>,
    g: Vec<f64>,
}

impl Refit {
    fn new(n: usize) -> Self {
        Self {
            n,
            m: vec![0.; n * n],
            g: vec![0.; n],
        }
    }
    fn add(&mut self, row: &[f64], value: f64, error: f64) {
        // no place is known better than this (px^2 or px^3), and the pull to 0
        // of an unknown one still counts
        let w = 1. / (error.min(1e3).powi(2) + 1e-4);
        for i in 0..self.n {
            self.g[i] += w * row[i] * value;
            (0..self.n).for_each(|j| self.m[i * self.n + j] += w * row[i] * row[j]);
        }
    }
    fn solve(mut self) -> Option<Vec<f64>> {
        (0..self.n).for_each(|i| self.m[i * self.n + i] += 1e-9 + 1e-9 * self.m[i * self.n + i]);
        cholesky(self.n, &self.m, &self.g)
    }
}

/// The part of the shift that is left, as coefficients of the law of the
/// fringes (px) and the matrix of their fit (robust, weakly pulled to 0).
fn shift(spots: &[Spot], f: &Fringes) -> Option<(Vec<f64>, Vec<f64>)> {
    const N: usize = fringes::N;
    let rows: Vec<([[f64; N]; 2], &Spot)> = spots
        .iter()
        .map(|s| (fringes::columns(f, s.x, s.y), s))
        .collect();
    let (mut x, mut m) = (vec![0.; N], vec![]);
    for _ in 0..10 {
        let mut g = vec![0.; N];
        m = vec![0.; N * N];
        (0..N).for_each(|i| m[i * N + i] = if i < TERMS { 1. } else { 25. });
        for (c, s) in &rows {
            let far = (0..2)
                .map(|j| {
                    (s.v[4 + j] - dot(&c[j], &x)).powi(2) / (s.sigma[4 + j].powi(2) + 0.05 * 0.05)
                })
                .sum::<f64>();
            for j in 0..2 {
                let w =
                    s.weight * (5. / (3. + far)).min(1.) / (s.sigma[4 + j].powi(2) + 0.05 * 0.05);
                for a in 0..N {
                    g[a] += w * c[j][a] * s.v[4 + j];
                    (0..N).for_each(|b| m[a * N + b] += w * c[j][a] * c[j][b]);
                }
            }
        }
        x = cholesky(N, &m, &g)?;
    }
    Some((x, m))
}

impl Found {
    /// The numbers that are used, for the screen: along and across the radius.
    fn line(&self) -> String {
        let f = |i: usize| {
            self.used
                .iter()
                .map(|a| format!("{:+.2}", a[i]))
                .collect::<Vec<_>>()
                .join(" ")
        };
        format!(
            "{} along and {} across the radius ({} tiles)",
            f(0),
            f(1),
            self.tiles
        )
    }
}

/// Measures red and blue against green on the tiles where green (as seen) is
/// already solved. `gray`: per color, as `fringes::Found::gray`. The laws go
/// into `law`, whose shifts were found by `fringes::measure` and are corrected.
pub fn measure(
    g: &Gather,
    o: &Optics,
    tiles: &[Tile],
    green: &[Vec<f32>],
    gray: [f64; 3],
    law: &mut Fringes,
    say: &dyn Fn(String),
) -> [Option<Found>; 3] {
    let before = *law;
    let g = &Gather {
        fringes: Some(&before),
        ..*g
    };
    let all: Vec<[Option<Spot>; 2]> = (0..tiles.len())
        .into_par_iter()
        .map(|i| [0, 2].map(|k| look(g, o, (i, &tiles[i]), k, &green[i], gray[k])))
        .collect();
    let mut found = [None, None, None];
    for (z, k) in [0, 2].into_iter().enumerate() {
        let mut spots: Vec<Spot> = all.iter().filter_map(|a| a[z]).collect();
        found[k] = if spots.len() < 6 {
            None
        } else {
            fit(&mut spots, &before, gray[k])
        };
        if let Some(f) = &found[k] {
            law.blur[k] = f.law;
            let l = &mut law.law[k];
            (0..TERMS).for_each(|i| l.c[i] += f.shift.c[i]);
            (0..2).for_each(|i| (l.k[i], l.q[i]) = (l.k[i] + f.shift.k[i], l.q[i] + f.shift.q[i]));
        }
    }
    let line = |k: usize| {
        found[k]
            .as_ref()
            .map_or("too little gray detail, left as it is".into(), |f| f.line())
    };
    say(format!(
        "blur against green (variance, px^2) at 0 / 25 / 50 / 75 / 90 % of the way to the corner: \
         red {}; blue {}",
        line(0),
        line(2)
    ));
    found
}
