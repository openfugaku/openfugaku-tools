//! The lens's color fringes: how far red and blue land from where green lands,
//! over the frame, and how to find that from the frames themselves.
//!
//! shift = (c0 + c1 r^2 + c2 r^4) * (place - center) + a constant, r = 1 in the
//! corner, at the place of the red or blue photosite in its own frame; plus two
//! numbers for a lens whose center is not the frame's (`Law::q`; ours is off
//! sideways, the same in two scenes). A photosite at p that is shifted by s saw
//! what green would have recorded at p - s; `Samples::collect` reads the
//! picture there.
//!
//! Measuring: green is solved on tiles spread over the frame, the outer ring
//! included. Then the red and blue photosites themselves are compared with that
//! green picture, in windows of 40 px: value = a * green + b * (fine part of
//! green) + level + tilt, and how much further the photosites should look so
//! that the least color is left. (Blue is not only shifted but blurred to one
//! side, so other definitions of its place differ by some tenths of a px.)
//! Nothing is resampled, and a second pass is only another look with the law
//! found so far. A window's error bar comes from its misfit, summed in blocks
//! of 5 px because the misfit of colored detail is not random from photosite to
//! photosite.
//!
//! Colored detail has another shift than gray detail: it sends light from only
//! a part of the blue (or red) band, and the shift changes inside the band.
//! Yellow print in the corner asks for 1.4 px of blue where black on white asks
//! for 3. All colored windows can err to the same side, so many of them are no
//! better than one. Each window therefore gets a possible error that grows with
//! its distance from gray (how much the color changes per change of green,
//! against the same number for the windows that green explains best) and with
//! the part that green does not explain; it goes into the window's weight and,
//! taken as common to all windows, into the uncertainty of the law. With that,
//! two scenes with different colors give the same law. The law is a robust fit
//! through all windows; the camera's own values take part as a weak prior.

use crate::solve::blur;
use crate::solve::frames::{BLOCK, Map, Stack, gaussian};
use crate::solve::samples::{Gather, Pick, Samples, Tile};
use crate::solve::solver::{Optics, View};
use crate::solve::tile::{Setup, Worker};
use crate::solve::warp::cholesky;
use rayon::prelude::*;
use std::sync::Arc;

pub const TERMS: usize = 3;
/// Unknowns per color: the terms, the constant and the lens's own center.
pub(crate) const N: usize = TERMS + 4;

/// The shift of one color against green.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize)]
pub struct Law {
    /// Outward shift over the distance from the center: c0 + c1 r^2 + c2 r^4.
    pub c: [f64; TERMS],
    /// Constant shift (px), x and y.
    pub k: [f64; 2],
    /// The lens's center is not the frame's: what moving the center changes in
    /// c1 r^2 * (place
    /// - center), px at the corner's distance along x and y.
    pub q: [f64; 2],
}

impl Law {
    pub fn is_zero(&self) -> bool {
        *self == Self::default()
    }
    #[inline(always)]
    fn factor(&self, r2: f64) -> f64 {
        (self.c[2] * r2 + self.c[1]) * r2 + self.c[0]
    }
}

#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct Fringes {
    /// Center of the frame and distance of its corner, photosites.
    pub cx: f64,
    pub cy: f64,
    pub corner: f64,
    /// Per color; green stays 0.
    pub law: [Law; 3],
    /// Blur against green, likewise.
    pub blur: [blur::Law; 3],
}

impl Fringes {
    pub fn none(w: usize, h: usize) -> Self {
        Self {
            cx: (w as f64 - 1.) / 2.,
            cy: (h as f64 - 1.) / 2.,
            corner: (w as f64 / 2.).hypot(h as f64 / 2.),
            law: [Law::default(); 3],
            blur: [blur::Law::default(); 3],
        }
    }

    /// The camera's values (`Raf::fringes`): a length, n radii (1 = corner), n
    /// red and n blue factors, the length again. They say where to fetch a
    /// color from in order to correct it, so the shift is the opposite. None if
    /// there are none in that layout.
    pub fn from_file(v: &[f64], w: usize, h: usize) -> Option<Self> {
        let n = v.len().checked_sub(2)? / 3;
        let r = v.get(1..=n)?;
        if n < TERMS
            || v.len() != 3 * n + 2
            || r.windows(2).any(|r| r[1] <= r[0])
            || r[0] <= 0.
            || r[n - 1] > 2.
            || v[n + 1..=3 * n].iter().any(|f| f.abs() > 0.01)
        {
            return None;
        }
        let mut out = Self::none(w, h);
        for (k, first) in [(0, n + 1), (2, 2 * n + 1)] {
            // least squares in px of shift
            let (mut m, mut g) = ([0.; TERMS * TERMS], [0.; TERMS]);
            for (r, f) in r.iter().zip(&v[first..]) {
                let x: [f64; TERMS] = std::array::from_fn(|i| r.powi(2 * i as i32 + 1));
                for i in 0..TERMS {
                    g[i] -= x[i] * f * r;
                    (0..TERMS).for_each(|j| m[i * TERMS + j] += x[i] * x[j]);
                }
            }
            out.law[k].c.copy_from_slice(&cholesky(TERMS, &m, &g)?);
        }
        Some(out)
    }

    /// Shift of color k at a photosite (px).
    #[inline(always)]
    pub fn shift(&self, k: usize, x: f64, y: f64) -> (f64, f64) {
        let l = &self.law[k];
        let (a, b) = (x - self.cx, y - self.cy);
        let r2 = (a * a + b * b) / (self.corner * self.corner);
        let f = l.factor(r2);
        let (u, v) = (a / self.corner, b / self.corner);
        let along = 2. * (u * l.q[0] + v * l.q[1]);
        (
            f * a + l.k[0] + r2 * l.q[0] + along * u,
            f * b + l.k[1] + r2 * l.q[1] + along * v,
        )
    }

    /// Outward shift (px) at a part r of the way to the corner, the constant
    /// left out.
    pub fn outward(&self, k: usize, r: f64) -> f64 {
        self.law[k].factor(r * r) * r * self.corner
    }
}

/// One window: the shift that its red or blue photosites ask for.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Window {
    pub tile: usize,
    /// Mean place of its photosites.
    pub x: f64,
    pub y: f64,
    /// Shift against green (px) and its variances (xx, xy, yy).
    pub s: [f64; 2],
    pub v: [f64; 3],
    /// Part of the color's detail that green explains.
    pub part: f64,
    /// Change of the color per change of green (RAW values, gains taken out):
    /// what gray detail has depends on the light alone.
    pub ratio: f64,
    /// How far colored detail may mislead it (px).
    pub bias: f64,
    /// Weight that the robust fit left it (1 = full).
    pub weight: f64,
}

/// Side of a window and of the blocks in it, photosites.
const SIDE: f64 = 40.;
const CELL: f64 = 5.;
/// Unknowns of a window: level, tilt in x and y, green, fine part of green,
/// shift in x and y.
const U: usize = 7;

struct Row {
    w: f64,
    v: f64,
    /// Place in the tile's picture (samples).
    p: [f64; 2],
    /// 1, tilt, green, fine green.
    a: [f64; 5],
    /// Slope of green, per photosite.
    g: [f64; 2],
    cell: usize,
    at: [u16; 2],
}

/// Shifts of color k in the windows of tile t: `p` is green as seen, `soft` the
/// same picture a little softer.
fn look(
    g: &Gather,
    o: &Optics,
    (index, t): (usize, &Tile),
    k: usize,
    p: &[f32],
    soft: &[f32],
) -> Vec<Window> {
    let (mut s, mut clipped) = (Samples::default(), Samples::default());
    s.collect(g, t, k, Pick::All, true, &mut clipped);
    let edge = margin(t.n, t.scale);
    let count = ((t.n as f64 / t.scale - 2. * edge) / SIDE + 1e-9) as usize;
    let sample = |at: u32, f: [u16; 2]| {
        [(at as usize % t.n, f[0]), (at as usize / t.n, f[1])]
            .map(|(i, f)| i as f64 + 1. + f as f64 / 1024.)
    };
    let place = |at: u32, f: [u16; 2]| {
        let [x, y] = sample(at, f).map(|v| (v + 0.5) / t.scale - edge);
        (x, y)
    };
    let window = |(x, y): (f64, f64)| {
        let (i, j) = ((x / SIDE).floor(), (y / SIDE).floor());
        (i >= 0. && j >= 0. && i < count as f64 && j < count as f64)
            .then_some(j as usize * count + i as usize)
    };
    let mut white = vec![0usize; count * count];
    clipped
        .at
        .iter()
        .zip(&clipped.frac)
        .filter_map(|(&a, &f)| window(place(a, f)))
        .for_each(|i| white[i] += 1);
    let mut rows: Vec<Vec<Row>> = (0..count * count).map(|_| vec![]).collect();
    for i in 0..s.len() {
        let (x, y) = place(s.at[i], s.frac[i]);
        let Some(j) = window((x, y)) else { continue };
        let (x, y) = (x % SIDE, y % SIDE);
        rows[j].push(Row {
            // strong detail: the model itself is good to about 2 %
            w: 1. / (1. / s.w[i] as f64 + (0.02 * s.v[i] as f64).powi(2)),
            v: s.v[i] as f64,
            p: sample(s.at[i], s.frac[i]),
            a: [1., x / SIDE - 0.5, y / SIDE - 0.5, 0., 0.],
            g: [0.; 2],
            cell: (y / CELL) as usize * (SIDE / CELL) as usize + (x / CELL) as usize,
            at: [s.site[i][0], s.site[i][1]],
        });
    }
    let laws = g.fringes;
    rows.iter_mut()
        .zip(white)
        .filter(|(r, white)| r.len() >= 300 && 500 * white <= r.len())
        .filter_map(|(r, _)| {
            // each window goes to its own best place; the law is only where it
            // starts
            let mut off = [0f64; 2];
            for _ in 0..8 {
                r.retain_mut(|r| {
                    let (x, y) = (r.p[0] - off[0] * t.scale, r.p[1] - off[1] * t.scale);
                    let (Some(q), Some(z)) =
                        (o.table.slope(p, t.n, x, y), o.table.slope(soft, t.n, x, y))
                    else {
                        return false;
                    };
                    (r.a[3], r.a[4]) = (q[0] as f64, (q[0] - z[0]) as f64);
                    r.g = [q[1] as f64 * t.scale, q[2] as f64 * t.scale];
                    true
                });
                let mut w = solve(r)?;
                // along an edge nothing holds the window: a direction with an
                // error bar of 1 px takes half the step
                let (p, d) = (inverse(&w.v, 0.), w.s);
                let g = [p[0] * d[0] + p[1] * d[1], p[1] * d[0] + p[2] * d[1]];
                let q = inverse(&[p[0], p[1], p[2]], 1.);
                let step = [q[0] * g[0] + q[1] * g[1], q[1] * g[0] + q[2] * g[1]];
                let short = (0.7 / step[0].hypot(step[1]).max(1e-9)).min(1.);
                off = [off[0] + short * step[0], off[1] + short * step[1]];
                if far(step, inverse(&w.v, 0.01)) < 0.05 {
                    (w.tile, w.x, w.y) = (
                        index,
                        mean(r, |r| r.at[0] as f64),
                        mean(r, |r| r.at[1] as f64),
                    );
                    let now = laws.map_or((0., 0.), |l| l.shift(k, w.x, w.y));
                    w.s = [off[0] + now.0, off[1] + now.1];
                    return Some(w);
                }
            }
            None
        })
        .collect()
}

fn mean(r: &[Row], f: impl Fn(&Row) -> f64) -> f64 {
    r.iter().map(f).sum::<f64>() / r.len() as f64
}

/// Least squares in one window. None: nothing to see here.
fn solve(all: &[Row]) -> Option<Window> {
    // everything in units of the mean brightness
    let (level, green) = (mean(all, |r| r.v), mean(all, |r| r.a[3]));
    if !(level > 1. && green > 1.) {
        return None;
    }
    let rows: Vec<Row> = all
        .iter()
        .map(|r| Row {
            w: r.w * level * level,
            v: r.v / level,
            a: [r.a[0], r.a[1], r.a[2], r.a[3] / green - 1., r.a[4] / green],
            g: r.g.map(|v| v / green),
            ..*r
        })
        .collect();
    // b: the amount of green, which makes the columns of the shift
    let column = |r: &Row, b: f64| -> [f64; U] {
        // the slope of green itself, not of the green that is made as soft as
        // the color: the shift that leaves the least color at an edge
        let j = |i: usize| -b * r.g[i];
        [r.a[0], r.a[1], r.a[2], r.a[3], r.a[4], j(0), j(1)]
    };
    let normal = |n: usize, b: f64| {
        let (mut m, mut g) = (vec![0.; n * n], vec![0.; n]);
        for r in rows.iter() {
            let c = column(r, b);
            for i in 0..n {
                g[i] += r.w * c[i] * r.v;
                for j in 0..=i {
                    m[i * n + j] += r.w * c[i] * c[j];
                }
            }
        }
        for i in 0..n {
            (0..i).for_each(|j| m[j * n + i] = m[i * n + j]);
            m[i * n + i] *= 1. + 1e-9;
        }
        (m, g)
    };
    let miss = |x: &[f64], b: f64| {
        rows.iter()
            .map(|r| {
                r.w * (r.v - column(r, b).iter().zip(x).map(|(a, b)| a * b).sum::<f64>()).powi(2)
            })
            .sum::<f64>()
            / rows.len() as f64
    };
    let flat = {
        let (m, g) = normal(3, 0.);
        miss(&cholesky(3, &m, &g)?, 0.)
    };
    let mut b = {
        let (m, g) = normal(5, 0.);
        cholesky(5, &m, &g)?[3]
    };
    let mut x = vec![];
    let mut m = vec![];
    for _ in 0..2 {
        let g;
        (m, g) = normal(U, b);
        x = cholesky(U, &m, &g)?;
        b = x[3];
    }
    // the shift's rows of the inverse, and from them the errors that the blocks
    // really made
    let unit = |i: usize| -> Vec<f64> { (0..U).map(|j| (i == j) as u8 as f64).collect() };
    let (ix, iy) = (cholesky(U, &m, &unit(5))?, cholesky(U, &m, &unit(6))?);
    let mut cells = vec![[0f64; 2]; ((SIDE / CELL) as usize + 1).pow(2)];
    for r in rows.iter() {
        let c = column(r, b);
        let e = r.w * (r.v - c.iter().zip(&x).map(|(a, b)| a * b).sum::<f64>());
        cells[r.cell][0] += e * c.iter().zip(&ix).map(|(a, b)| a * b).sum::<f64>();
        cells[r.cell][1] += e * c.iter().zip(&iy).map(|(a, b)| a * b).sum::<f64>();
    }
    let sum = |f: &dyn Fn(&[f64; 2]) -> f64| cells.iter().map(f).sum::<f64>();
    let v = [
        sum(&|c| c[0] * c[0]),
        sum(&|c| c[0] * c[1]),
        sum(&|c| c[1] * c[1]),
    ];
    // 1: only noise is left
    let left = miss(&x, b);
    let part = if flat > 1.3 {
        1. - (left - 1.).max(0.) / (flat - 1.)
    } else {
        0.
    };
    let least = (v[0] + v[2]) / 2. - ((v[0] - v[2]).powi(2) / 4. + v[1] * v[1]).sqrt();
    (b > 0. && part > 0.5 && least < 0.25 && v.iter().chain(&x).all(|v| v.is_finite())).then_some(
        Window {
            tile: 0,
            x: 0.,
            y: 0.,
            s: [x[5], x[6]],
            v,
            part,
            ratio: b * level / green,
            bias: 0.,
            weight: 1.,
        },
    )
}

/// Rim of a tile (photosites) where its picture is not good enough.
fn margin(n: usize, scale: f64) -> f64 {
    (n as f64 / 16. / scale).max(12.)
}

/// Tiles spread evenly from edge to edge of the frame: about a fifth of those
/// that would fit, but 30 if there are so many. Each may move within its cell
/// to where the detail is; those of the outer ring only along their edge, and
/// the corners not at all.
pub fn tiles(s: &Stack, green: &Map, n: usize, scale: f64) -> Vec<Tile> {
    let edge = margin(n, scale);
    let used = n as f64 / scale - 2. * edge;
    let part = (30. / (s.w as f64 / used * s.h as f64 / used))
        .sqrt()
        .clamp(0.45, 1.);
    let count = |l: usize| {
        ((l as f64 / used * part).round() as usize).max(if l as f64 > 1.3 * used { 2 } else { 1 })
    };
    let (nx, ny) = (count(s.w), count(s.h));
    let soft = gaussian(&green.v, green.w, green.h, 3.);
    let detail: Vec<f32> = green
        .v
        .iter()
        .zip(&soft)
        .map(|(a, b)| ((a - b) / b.max(1.)).powi(2) * b.max(0.))
        .collect();
    let energy = |&(x, y): &(f64, f64)| {
        let r = |p: f64, m: usize| {
            ((p.max(0.) / BLOCK as f64) as usize).min(m)
                ..(((p + used).max(0.) / BLOCK as f64) as usize).min(m)
        };
        r(y, green.h)
            .map(|j| detail[j * green.w..][r(x, green.w)].iter().sum::<f32>())
            .sum::<f32>()
    };
    // first places of the used part that cell i of an axis may take
    let axis = |i: usize, count: usize, l: usize| {
        let room = l as f64 - used;
        if count == 1 {
            return vec![room / 2.];
        }
        let step = room / (count - 1) as f64;
        let free = if i == 0 || i + 1 == count {
            0.
        } else {
            (step - used).max(0.) / 2.
        };
        let mid = i as f64 * step;
        if free > 0. {
            vec![mid - free, mid, mid + free]
        } else {
            vec![mid]
        }
    };
    (0..nx * ny)
        .map(|i| {
            let all: Vec<(f64, f64)> = axis(i / nx, ny, s.h)
                .iter()
                .flat_map(|&y| axis(i % nx, nx, s.w).into_iter().map(move |x| (x, y)))
                .collect();
            let best = all
                .into_iter()
                .max_by(|a, b| energy(a).total_cmp(&energy(b)))
                .unwrap();
            Tile {
                n,
                ox: ((best.0 - edge) * scale).round() as i64,
                oy: ((best.1 - edge) * scale).round() as i64,
                scale,
            }
        })
        .collect()
}

/// What came out for one color.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Found {
    pub law: Law,
    /// Outward shift at `AT` parts of the way to the corner, px, the constant
    /// left out, and its uncertainty (one sigma).
    pub outward: [f64; AT.len()],
    pub sigma: [f64; AT.len()],
    pub sigma_k: [f64; 2],
    pub sigma_q: [f64; 2],
    /// Windows, how many of them have gray detail and fit the law, and what
    /// those typically miss it by beyond their own error bars (px).
    pub windows: usize,
    pub kept: usize,
    pub scatter: f64,
    /// What whole tiles miss it by (px).
    pub local: f64,
    /// Change of the color per change of green (RAW values) taken for gray.
    pub gray: f64,
    /// How much more blurred than green, if it was asked for and found.
    pub blur: Option<blur::Found>,
}

pub const AT: [f64; 5] = [0.25, 0.5, 0.75, 0.9, 1.];

/// How far the camera's values are off (px, one sigma) at some parts of the way
/// to the corner, and the constant.
const TRUST: [(f64, f64); TERMS] = [(0.4, 0.6), (0.75, 1.), (1., 2.)];
const TRUST_K: f64 = 0.5;
/// And how far the center term may be from 0 (px).
const TRUST_Q: f64 = 0.2;

/// Columns of the law (in px of shift in the corner) at a place: for x and for
/// y.
pub(crate) fn columns(f: &Fringes, x: f64, y: f64) -> [[f64; N]; 2] {
    let (a, b) = ((x - f.cx) / f.corner, (y - f.cy) / f.corner);
    let r2 = a * a + b * b;
    [
        [a, a * r2, a * r2 * r2, 1., 0., r2 + 2. * a * a, 2. * a * b],
        [b, b * r2, b * r2 * r2, 0., 1., 2. * a * b, r2 + 2. * b * b],
    ]
}

/// Possible error of a window (px, in the corner): per part of the detail that
/// green does not explain, and per e-fold of `ratio` away from gray, each
/// beyond what noise and a little color do.
const BIAS: [(f64, f64); 2] = [(1.5, 0.05), (2., 0.05)];
/// So many windows with the same bias are worth no more than one.
const SHARED: f64 = 50.;
/// What all windows of a tile may be off by together (px): the lens is not
/// exactly the law, and print is not exactly in register. Measured on the tiles
/// that know their place well, if there are at least eight, but never less than
/// half of this.
const LOCAL: f64 = 0.15;
/// The frame is divided into so many cells per axis for the uncertainty:
/// windows in one cell may err together.
const CELLS: [usize; 2] = [5, 4];

/// Symmetric 2 x 2 (xx, xy, yy) with t added on the diagonal, inverted.
fn inverse(v: &[f64; 3], t: f64) -> [f64; 3] {
    let (a, b, c) = (v[0] + t, v[1], v[2] + t);
    let d = a * c - b * b;
    [c / d, -b / d, a / d]
}

/// e' P e.
fn far(e: [f64; 2], p: [f64; 3]) -> f64 {
    e[0] * e[0] * p[0] + 2. * e[0] * e[1] * p[1] + e[1] * e[1] * p[2]
}

/// The error (between lo and hi) at which half of the misses `d` lie within the
/// median of chi^2 with two degrees of freedom.
fn spread(mut lo: f64, mut hi: f64, d: impl Fn(f64) -> Vec<f64>) -> f64 {
    for _ in 0..14 {
        let mid = f64::sqrt(lo * hi);
        let mut d = d(mid);
        let at = d.len() / 2;
        if *d.select_nth_unstable_by(at, f64::total_cmp).1 > 1.386 {
            lo = mid
        } else {
            hi = mid
        }
    }
    hi
}

/// `ratio` of gray detail: the weighted median of the windows that green
/// explains almost completely (black print, most edges); of all, if those are
/// few.
fn gray(windows: &[Window]) -> f64 {
    let best = windows.iter().filter(|w| w.part > 0.95).count() >= 20;
    let mut v: Vec<(f64, f64)> = windows
        .iter()
        .filter(|w| !best || w.part > 0.95)
        .map(|w| (w.ratio.max(1e-3), 1. / (0.01 + w.v[0] + w.v[2])))
        .collect();
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    let half = v.iter().map(|v| v.1).sum::<f64>() / 2.;
    let mut sum = 0.;
    v.iter()
        .find(|v| {
            sum += v.1;
            sum >= half
        })
        .map_or(1., |v| v.0)
}

/// The law through all windows, robust, with the camera's values `prior` as a
/// weak pull.
pub fn fit(windows: &mut [Window], f: &Fringes, prior: &Law) -> Option<Found> {
    // the prior: three places, the constant and the center, together as many as
    // there are unknowns
    let row = |r: f64| -> [f64; N] {
        std::array::from_fn(|i| {
            if i < TERMS {
                r * (r * r).powi(i as i32)
            } else {
                0.
            }
        })
    };
    let one = |j: usize| -> [f64; N] { std::array::from_fn(|i| (i == j) as u8 as f64) };
    let mut pull: Vec<([f64; N], f64, f64)> = TRUST
        .iter()
        .map(|&(r, sigma)| (row(r), prior.factor(r * r) * r * f.corner, sigma))
        .collect();
    pull.extend([0, 1].map(|i| (one(TERMS + i), prior.k[i], TRUST_K)));
    pull.extend([2, 3].map(|i| (one(TERMS + i), 0., TRUST_Q)));

    let c: Vec<[[f64; N]; 2]> = windows.iter().map(|w| columns(f, w.x, w.y)).collect();
    let gray = gray(windows);
    for (w, c) in windows.iter_mut().zip(&c) {
        let over = |v: f64, (slope, free): (f64, f64)| slope * (v - free).max(0.);
        w.bias = (c[0][0].hypot(c[1][0])
            * (over(1. - w.part, BIAS[0]) + over((w.ratio.max(1e-3) / gray).ln().abs(), BIAS[1])))
        .min(1.5);
        w.weight = 1.;
    }
    // the scatter is measured on the windows without much bias, or on the fifty
    // best
    let mut least: Vec<f64> = windows.iter().map(|w| w.bias).collect();
    least.sort_by(f64::total_cmp);
    let good = least
        .get(50.min(least.len().saturating_sub(1)))
        .map_or(0.05, |b| b.max(0.05));
    let miss = |i: usize, x: &[f64], w: &Window| {
        [0, 1].map(|j| w.s[j] - c[i][j].iter().zip(x).map(|(a, b)| a * b).sum::<f64>())
    };
    // many windows in one tile know its place no better than `local`; comes
    // back with that number, measured anew
    let precision =
        |windows: &[Window], extra: f64, local: f64, x: &[f64]| -> (Vec<[f64; 3]>, f64) {
            let mut p: Vec<[f64; 3]> = windows
                .iter()
                .map(|w| {
                    inverse(&w.v, extra * extra + SHARED * w.bias * w.bias).map(|p| p * w.weight)
                })
                .collect();
            let mut sum = vec![[0.; 5]; windows.iter().map(|w| w.tile + 1).max().unwrap_or(0)];
            for (i, (w, p)) in windows.iter().zip(&p).enumerate() {
                let e = miss(i, x, w);
                let add = [
                    p[0],
                    p[1],
                    p[2],
                    p[0] * e[0] + p[1] * e[1],
                    p[1] * e[0] + p[2] * e[1],
                ];
                sum[w.tile].iter_mut().zip(add).for_each(|(s, a)| *s += a);
            }
            // each tile's mean miss and its variance
            let tiles: Vec<([f64; 2], [f64; 3])> = sum
                .iter()
                .map(|s| {
                    let v = inverse(&[s[0], s[1], s[2]], 1e-6);
                    ([v[0] * s[3] + v[1] * s[4], v[1] * s[3] + v[2] * s[4]], v)
                })
                .collect();
            let sure: Vec<_> = tiles
                .iter()
                .filter(|t| t.1[0] + t.1[2] < 2. * 0.05 * 0.05)
                .collect();
            let new = if sure.len() < 8 {
                LOCAL
            } else {
                spread(0.07, 0.4, |l| {
                    sure.iter()
                        .map(|(e, v)| far(*e, inverse(v, l * l)))
                        .collect()
                })
            };
            // the shared part of each tile's error bar, and Student's t for
            // what it misses the law by
            let share: Vec<f64> = tiles
                .iter()
                .zip(&sum)
                .map(|((e, v), s)| {
                    (5. / (3. + far(*e, inverse(v, local * local)))).min(1.)
                        / (1. + local * local * (s[0] + s[2]) / 2.)
                })
                .collect();
            windows
                .iter()
                .zip(&mut p)
                .for_each(|(w, p)| *p = p.map(|v| v * share[w.tile]));
            (p, new)
        };
    // windows differ by more than their error bars and biases: places where the
    // lens leaves the law, print that is out of register
    let (mut extra, mut local) = (0.3f64, LOCAL);
    let mut x = vec![0.; N];
    let mut m = vec![];
    for round in 0..40 {
        let mut g = vec![0.; N];
        m = vec![0.; N * N];
        for (row, want, sigma) in &pull {
            for i in 0..N {
                g[i] += row[i] * want / (sigma * sigma);
                (0..N).for_each(|j| m[i * N + j] += row[i] * row[j] / (sigma * sigma));
            }
        }
        let (p, new) = precision(windows, extra, local, &x);
        // the first rounds start from nothing
        local = if round < 3 { LOCAL } else { new };
        for ((w, c), p) in windows.iter().zip(&c).zip(p) {
            for i in 0..N {
                let (a, b) = (
                    c[0][i] * p[0] + c[1][i] * p[1],
                    c[0][i] * p[1] + c[1][i] * p[2],
                );
                g[i] += a * w.s[0] + b * w.s[1];
                (0..N).for_each(|j| m[i * N + j] += a * c[0][j] + b * c[1][j]);
            }
        }
        let new = cholesky(N, &m, &g)?;
        let moved = new
            .iter()
            .zip(&x)
            .map(|(a, b)| (a - b).abs())
            .fold(0., f64::max);
        x = new;
        if windows.is_empty() || (round > 8 && moved < 1e-4) {
            break;
        }
        // half of the good windows lie within the median of chi^2 with two
        // degrees of freedom
        let e: Vec<[f64; 2]> = windows
            .iter()
            .enumerate()
            .map(|(i, w)| miss(i, &x, w))
            .collect();
        let off = |w: &Window, e: &[f64; 2], extra: f64| {
            far(*e, inverse(&w.v, extra * extra + w.bias * w.bias))
        };
        extra = spread(0.005, 1., |extra| {
            windows
                .iter()
                .zip(&e)
                .filter(|(w, _)| w.bias <= good)
                .map(|(w, e)| off(w, e, extra))
                .collect()
        });
        for (w, e) in windows.iter_mut().zip(&e) {
            // Student's t with 3 degrees of freedom
            w.weight = (5. / (3. + off(w, e, extra))).min(1.);
        }
    }
    // uncertainty: the error bars themselves (with LOCAL) and the prior's, what
    // whole cells really miss together, all biases to the same side
    let (p, _) = precision(windows, extra, local, &x);
    let mut u = vec![[0f64; N]; CELLS[0] * CELLS[1] + 1];
    let cell = |v: f64, size: f64, n: usize| ((v / size * n as f64).max(0.) as usize).min(n - 1);
    for (i, w) in windows.iter().enumerate() {
        let (p, e) = (p[i], miss(i, &x, w));
        let (a, b) = (c[i][0][0], c[i][1][0]);
        let out = w.bias / a.hypot(b).max(1e-9);
        let at =
            cell(w.y, 2. * f.cy + 1., CELLS[1]) * CELLS[0] + cell(w.x, 2. * f.cx + 1., CELLS[0]);
        let mut add = |to: usize, e: [f64; 2]| {
            for (j, u) in u[to].iter_mut().enumerate() {
                *u += c[i][0][j] * (p[0] * e[0] + p[1] * e[1])
                    + c[i][1][j] * (p[1] * e[0] + p[2] * e[1]);
            }
        };
        add(at, e);
        add(CELLS[0] * CELLS[1], [a * out, b * out]);
    }
    let sigma = |row: &[f64; N]| -> Option<f64> {
        let a = cholesky(N, &m, row)?;
        let dot = |u: &[f64; N]| u.iter().zip(&a).map(|(a, b)| a * b).sum::<f64>();
        Some((u.iter().map(|u| dot(u).powi(2)).sum::<f64>() + dot(row)).sqrt())
    };
    let mut found = Found {
        law: Law {
            c: std::array::from_fn(|i| x[i] / f.corner),
            k: [x[TERMS], x[TERMS + 1]],
            q: [x[TERMS + 2], x[TERMS + 3]],
        },
        outward: [0.; AT.len()],
        sigma: [0.; AT.len()],
        sigma_k: [0.; 2],
        sigma_q: [0.; 2],
        windows: windows.len(),
        kept: windows
            .iter()
            .filter(|w| w.weight > 0.5 && w.bias <= 0.05)
            .count(),
        scatter: extra,
        local,
        gray,
        blur: None,
    };
    for (i, &r) in AT.iter().enumerate() {
        found.outward[i] = row(r).iter().zip(&x).map(|(a, b)| a * b).sum();
        found.sigma[i] = sigma(&row(r))?;
    }
    for i in 0..2 {
        found.sigma_k[i] = sigma(&one(TERMS + i))?;
        found.sigma_q[i] = sigma(&one(TERMS + 2 + i))?;
    }
    Some(found)
}

/// Softness of green (sigma, px) in each pass: coarse first, because a fine
/// pattern only shows a shift smaller than itself.
const PASSES: [f64; 6] = [3., 1.5, 0., 0., 0., 0.];

/// Measures red and blue on the tiles. `s.gather` must not correct anything
/// yet; `prior`: the camera's values (or zeros). `blurs`: also how much more
/// blurred than green they are.
pub fn measure(
    s: &Setup,
    o: &Arc<Optics>,
    tiles: &[Tile],
    prior: &Fringes,
    blurs: bool,
    say: &dyn Fn(String),
) -> (Fringes, [Option<Found>; 3], [Vec<Window>; 3]) {
    let green: Vec<Vec<f32>> = tiles
        .par_iter()
        .map_init(
            || Worker::new(o),
            |w, t| {
                w.solve(s, t, 1, Pick::All, false);
                let mut p = vec![0.; t.n * t.n];
                w.view(View::Seen, &mut p);
                p
            },
        )
        .collect();
    let (mut now, mut found, mut seen) = (*prior, [None, None, None], [vec![], vec![], vec![]]);
    for (pass, &sigma) in PASSES.iter().enumerate() {
        let jobs: Vec<usize> = (0..tiles.len()).collect();
        let g = Gather {
            fringes: Some(&now),
            ..s.gather
        };
        let all: Vec<[Vec<Window>; 2]> = jobs
            .par_iter()
            .map(|&i| {
                let t = &tiles[i];
                let p = gaussian(&green[i], t.n, t.n, sigma * t.scale);
                let soft = gaussian(&p, t.n, t.n, sigma.max(0.7) * t.scale);
                [0, 2].map(|k| look(&g, o, (i, t), k, &p, &soft))
            })
            .collect();
        let before = now;
        for (z, k) in [0, 2].into_iter().enumerate() {
            seen[k] = all.iter().flat_map(|w| w[z].iter().cloned()).collect();
            found[k] = fit(&mut seen[k], &before, &prior.law[k]);
            now.law[k] = found[k].as_ref().map_or(prior.law[k], |f| f.law);
        }
        // largest change along the diagonals and the edges
        let moved = [0, 2]
            .iter()
            .flat_map(|&k| (0..=20).map(move |i| (k, i as f64 / 10. - 1.)))
            .flat_map(|(k, a)| [(k, a, a * 2. / 3.), (k, a, 0.)])
            .map(|(k, a, b)| {
                let (x, y) = (now.cx + a * now.cx, now.cy + b * now.cy * 1.5);
                let (p, q) = (now.shift(k, x, y), before.shift(k, x, y));
                (p.0 - q.0).hypot(p.1 - q.1)
            })
            .fold(0., f64::max);
        let line = |k: usize| {
            found[k]
                .as_ref()
                .map_or("not found".into(), |f: &Found| f.line())
        };
        say(format!(
            "fringes, pass {}: changed by up to {moved:.3} px\n             red  {}\n             \
             blue {}",
            pass + 1,
            line(0),
            line(2)
        ));
        if pass > 2 && moved < 0.01 {
            break;
        }
    }
    if blurs {
        let gray = [0, 1, 2].map(|k| found[k].as_ref().map_or(1., |f| f.gray));
        let more = blur::measure(&s.gather, o, tiles, &green, gray, &mut now, say);
        found
            .iter_mut()
            .zip(more)
            .for_each(|(f, m)| _ = f.as_mut().map(|f| f.blur = m));
    }
    (now, found, seen)
}

impl Found {
    /// The law in one line.
    pub fn line(&self) -> String {
        let at: Vec<String> = self
            .outward
            .iter()
            .zip(&self.sigma)
            .map(|(v, s)| format!("{v:+.2}+-{s:.2}"))
            .collect();
        format!(
            "{} px outwards at 25 / 50 / 75 / 90 / 100 % of the way to the corner; constant \
             {:+.2}+-{:.2} {:+.2}+-{:.2}, center {:+.2}+-{:.2} {:+.2}+-{:.2}; {} windows, {} of \
             them gray and fitting, scatter {:.2} px, tiles {:.2} px",
            at.join(" "),
            self.law.k[0],
            self.sigma_k[0],
            self.law.k[1],
            self.sigma_k[1],
            self.law.q[0],
            self.sigma_q[0],
            self.law.q[1],
            self.sigma_q[1],
            self.windows,
            self.kept,
            self.scatter,
            self.local
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_cameras_values() {
        // factors that grow with r^2: 1e-4 + 2e-4 r^2 for red, half of it with
        // the other sign for blue
        let r = [0.35, 0.5, 0.61, 0.71, 0.79, 0.87, 0.94, 1., 1.06];
        let f = |r: &f64| 1e-4 + 2e-4 * r * r;
        let mut v = vec![416.6];
        v.extend(r);
        v.extend(r.iter().map(f));
        v.extend(r.iter().map(|r| -f(r) / 2.));
        v.push(416.6);
        let l = Fringes::from_file(&v, 6240, 4160).unwrap();
        for r in [0.2, 0.7, 1.] {
            assert!(
                (l.outward(0, r) + f(&r) * r * l.corner).abs() < 1e-3,
                "red {}",
                l.outward(0, r)
            );
            assert!((l.outward(2, r) - f(&r) * r * l.corner / 2.).abs() < 1e-3);
        }
        // outwards to the right of the center means to the right
        assert!(
            l.shift(2, 6000., l.cy).0 > 0.
                && l.shift(0, 6000., l.cy).0 < 0.
                && l.shift(1, 6000., 0.) == (0., 0.)
        );
        assert!(
            Fringes::from_file(&v[..28], 6240, 4160).is_none()
                && Fringes::from_file(&[], 6240, 4160).is_none()
        );
    }
}
