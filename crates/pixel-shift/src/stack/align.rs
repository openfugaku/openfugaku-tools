//! How the pictures lie on each other: one similarity each (size, turn, shift),
//! from the shifts of small tiles, weighted by the detail both pictures have
//! there. Coarse to fine.
//!
//! Multishot's matcher (`fujimod_multishot::align`) compares the brightness of
//! the two pictures. That doesn't fit here: a change of focus changes the
//! contrast of every detail, and uneven contrast looks like a shift. So the
//! detail is brought to the same contrast everywhere before it is compared.

use crate::stack::linalg::{M4, inverse, median, quantile, solve};
use crate::stack::plane::{Plane, blur_on, down_on, reflect};
use crate::stack::warp::{Map, SAME};
use rayon::prelude::*;
use std::collections::VecDeque;

/// Variance of a tile's shift = UNIT / its weight, at least.
const UNIT: f64 = 1e-4;
/// Every picture against so many next ones.
const PAIRS: usize = 3;
/// Size, turn, shift (px) change evenly from picture to picture, but for about
/// this much.
const EVENLY: [f64; 4] = [3e-4, 5e-5, 0.2, 0.2];
const TILE: usize = 32;
const ROUNDS: usize = 4;
/// The edge has no partner in the other picture.
const EDGE: usize = 6;

type P4 = [f64; 4];

fn similarity(p: &P4) -> [[f64; 2]; 2] {
    [[1. + p[0], -p[1]], [p[1], 1. + p[0]]]
}

/// Fine detail of a picture at every size, with the same contrast everywhere: a
/// change of focus makes it uneven, and that looks like a shift.
struct Contrast {
    w: usize,
    h: usize,
    levels: Vec<Plane>,
}

impl Contrast {
    fn new(gray: Plane) -> Self {
        let (w, h) = (gray.w, gray.h);
        let top = (w.min(h) as f64 / 110.).log2().max(0.) as usize;
        let mut levels = Vec::with_capacity(top + 1);
        let mut now = gray;
        for level in 0..=top {
            let next = (level < top).then(|| down_on(true, &now));
            let mut fine = blur_on(true, &now, 1.);
            subtract(&mut fine, &blur_on(true, &now, 4.));
            drop(now);
            let mut energy = fine.clone();
            energy
                .v
                .par_iter_mut()
                .with_min_len(1 << 14)
                .for_each(|v| *v *= *v);
            let energy = blur_on(true, &energy, 6.);
            let quiet = (0.5 / 4f64.powi(level as i32)) as f32;
            fine.v
                .par_iter_mut()
                .with_min_len(1 << 14)
                .zip(&energy.v)
                .for_each(|(v, e)| *v /= (e + quiet).sqrt());
            levels.push(fine);
            now = next.unwrap_or_default();
        }
        Self { w, h, levels }
    }
}

fn subtract(a: &mut Plane, b: &Plane) {
    a.v.par_iter_mut()
        .with_min_len(1 << 14)
        .zip(&b.v)
        .for_each(|(a, b)| *a -= b);
}

/// Sums over a tile: products of the slopes (h along the row, v along the
/// column) of both pictures, x and z, and of the pictures.
type Sums = [f64; 13];

#[inline(always)]
fn dot(a: &[f32], b: &[f32]) -> f64 {
    let mut s = [0f32; 8];
    let ((a, rest_a), (b, rest_b)) = (a.as_chunks::<8>(), b.as_chunks::<8>());
    for (a, b) in a.iter().zip(b) {
        (0..8).for_each(|i| s[i] += a[i] * b[i]);
    }
    let rest: f32 = rest_a.iter().zip(rest_b).map(|(a, b)| a * b).sum();
    s.iter().map(|v| *v as f64).sum::<f64>() + rest as f64
}

/// Row y of the picture moved by m, linear between pixels.
fn moved_row(a: &Plane, m: &Map, y: usize, out: &mut [f32]) {
    let (w, h) = (a.w as i64, a.h as i64);
    for (x, o) in out.iter_mut().enumerate() {
        let (sx, sy) = (
            m[0][0] * x as f64 + m[0][1] * y as f64 + m[0][2],
            m[1][0] * x as f64 + m[1][1] * y as f64 + m[1][2],
        );
        let (fx, fy) = (sx.floor(), sy.floor());
        let (i, j, p, q) = (fx as i64, fy as i64, (sx - fx) as f32, (sy - fy) as f32);
        let [c, d, e, f] = if i >= 0 && j >= 0 && i + 1 < w && j + 1 < h {
            let at = j as usize * a.w + i as usize;
            let (r, s) = (&a.v[at..at + 2], &a.v[at + a.w..at + a.w + 2]);
            [r[0], r[1], s[0], s[1]]
        } else {
            let (i, i1, j, j1) = (
                reflect(i, a.w),
                reflect(i + 1, a.w),
                reflect(j, a.h),
                reflect(j + 1, a.h),
            );
            [a.row(j)[i], a.row(j)[i1], a.row(j1)[i], a.row(j1)[i1]]
        };
        *o = (c * (1. - p) + d * p) * (1. - q) + (e * (1. - p) + f * p) * q;
    }
}

/// Slopes of a row (Sobel / 8) from it and its neighbors, inside of the edge.
fn slopes(r: &[f32], s: &[f32], t: &[f32], h: &mut [f32], v: &mut [f32]) {
    let n = r.len();
    for (o, ((a, b), c)) in h[1..n - 1]
        .iter_mut()
        .zip(r.windows(3).zip(s.windows(3)).zip(t.windows(3)))
    {
        *o = ((a[2] - a[0]) + (c[2] - c[0]) + (b[2] - b[0]) * 2.) * 0.125;
    }
    for (o, (a, c)) in v[1..n - 1].iter_mut().zip(r.windows(3).zip(t.windows(3))) {
        *o = ((c[0] - a[0]) + (c[2] - a[2]) + (c[1] - a[1]) * 2.) * 0.125;
    }
}

fn tile_sums(x: &Plane, y: &Plane, m: &Map) -> Vec<Sums> {
    let (w, h) = (x.w, x.h);
    let (across, high) = (w / TILE, h / TILE);
    let mut out = vec![[0f64; 13]; across * high];
    out.par_chunks_mut(across).enumerate().for_each(|(j, out)| {
        let (from, to) = ((j * TILE).max(EDGE), ((j + 1) * TILE).min(h - EDGE));
        let mut z = [vec![0f32; w], vec![0f32; w], vec![0f32; w]];
        moved_row(y, m, from - 1, &mut z[0]);
        moved_row(y, m, from, &mut z[1]);
        let [mut xh, mut xv, mut zh, mut zv] = std::array::from_fn(|_| vec![0f32; w]);
        for r in from..to {
            moved_row(y, m, r + 1, &mut z[2]);
            slopes(x.row(r - 1), x.row(r), x.row(r + 1), &mut xh, &mut xv);
            slopes(&z[0], &z[1], &z[2], &mut zh, &mut zv);
            let (xr, zr) = (x.row(r), &z[1]);
            for (i, s) in out.iter_mut().enumerate() {
                let q = (i * TILE).max(EDGE)..((i + 1) * TILE).min(w - EDGE);
                let [a, b, ah, av, bh, bv] = [xr, zr, &xh, &xv, &zh, &zv].map(|v| &v[q.clone()]);
                let add = [
                    dot(ah, bh),
                    dot(ah, bv),
                    dot(av, bh),
                    dot(av, bv),
                    dot(a, bh),
                    dot(b, ah),
                    dot(a, bv),
                    dot(b, av),
                    dot(a, a),
                    dot(b, b),
                    dot(a, b),
                    dot(ah, ah) + dot(av, av),
                    dot(bh, bh) + dot(bv, bv),
                ];
                s.iter_mut().zip(add).for_each(|(s, a)| *s += a);
            }
            z.rotate_left(1);
        }
    });
    out
}

/// What a pair of pictures says: size - 1, turn, x, y around the middle, and
/// how well that is known (inverse of the covariance).
struct Pair {
    i: usize,
    j: usize,
    p: P4,
    known: M4,
}

/// Size and turn as a matrix, out of the logarithm of the size and the angle.
fn turned(p: &[f64]) -> [[f64; 2]; 2] {
    let (s, c) = p[1].sin_cos();
    [[c, -s], [s, c]].map(|r| r.map(|v| v * p[0].exp()))
}

impl Pair {
    /// In numbers that can be added up (see `maps`), if the second picture has
    /// the size and turn `second`: logarithm of the size, angle, shift before
    /// both, and how well that is known.
    fn added(&self, second: &[[f64; 2]; 2]) -> Self {
        let own = similarity(&self.p);
        let [[a, b], [c, d]] = *second;
        let det = a * d - b * c;
        let [x, y] = [self.p[2], self.p[3]];
        let p = [
            own[0][0].hypot(own[1][0]).ln(),
            own[1][0].atan2(own[0][0]),
            (d * x - b * y) / det,
            (a * y - c * x) / det,
        ];
        // what a little more of these numbers adds to those of the pair
        let mut by = M4::default();
        for r in 0..2 {
            for c in 0..2 {
                (by[r][c], by[2 + r][2 + c]) = (own[r][c], second[r][c]);
            }
        }
        let known = std::array::from_fn(|i| {
            std::array::from_fn(|j| {
                (0..16)
                    .map(|k| by[k / 4][i] * self.known[k / 4][k % 4] * by[k % 4][j])
                    .sum()
            })
        });
        Self {
            i: self.i,
            j: self.j,
            p,
            known,
        }
    }
}

/// How b lies on a. What the coarser sizes say keeps counting, for pairs with
/// nothing sharp in common.
fn line_up(a: &Contrast, b: &Contrast) -> (P4, M4) {
    let (w, h) = (a.w as f64, a.h as f64);
    let middle = [(w - 1.) / 2., (h - 1.) / 2.];
    let mut p = [0f64; 4];
    let mut known: M4 = Default::default();
    [1. / 0.003f64.powi(2), 1. / 0.001f64.powi(2), 1., 1.]
        .iter()
        .enumerate()
        .for_each(|(i, v)| known[i][i] = *v);
    for level in (0..a.levels.len()).rev() {
        let (x, y) = (&a.levels[level], &b.levels[level]);
        let k = 2f64.powi(level as i32);
        let (across, high) = (x.w / TILE, x.h / TILE);
        if across < 2 || high < 2 {
            continue;
        }
        let center = |i: usize| ((i * TILE) as f64 + TILE as f64 / 2. - 0.5) * k;
        let at: Vec<[f64; 2]> = (0..high)
            .flat_map(|j| (0..across).map(move |i| [center(i) - middle[0], center(j) - middle[1]]))
            .collect();
        let before = p;
        let mut info: M4 = Default::default();
        for _ in 0..ROUNDS {
            let s = similarity(&p);
            let shift =
                |r: usize| (p[2 + r] + middle[r] - s[r][0] * middle[0] - s[r][1] * middle[1]) / k;
            let sums = tile_sums(
                x,
                y,
                &[[s[0][0], s[0][1], shift(0)], [s[1][0], s[1][1], shift(1)]],
            );
            let q;
            (q, info) = fit(
                &sums,
                &at,
                k,
                &known,
                &std::array::from_fn(|i| before[i] - p[i]),
            );
            (0..4).for_each(|i| p[i] += q[i]);
            if (q[0] * w / 2.)
                .abs()
                .max((q[1] * h / 2.).abs())
                .max(q[2].abs())
                .max(q[3].abs())
                < 0.002
            {
                break;
            }
        }
        for (k, i) in known.iter_mut().zip(&info) {
            k.iter_mut().zip(i).for_each(|(k, i)| *k += i);
        }
    }
    let mut spread = inverse(&known).map(|r| r.map(|v| 4. * v));
    [1e-5f64, 1e-5, 0.005, 0.005]
        .iter()
        .enumerate()
        .for_each(|(i, v)| spread[i][i] += v * v);
    (p, inverse(&spread))
}

/// One similarity through the shifts of all tiles, and how well it is known. k:
/// size of a pixel of this level.
fn fit(sums: &[Sums], at: &[[f64; 2]], k: f64, known: &M4, first: &P4) -> (P4, M4) {
    let n = (TILE * TILE) as f64;
    let tiles: Vec<Sums> = sums.iter().map(|s| s.map(|v| v / n)).collect();
    let quiet = 0.02 * median(tiles.iter().map(|t| (t[11] * t[12]).sqrt()).collect()) + 1e-9;
    // a blurred picture is the sharp one with less contrast: x dz - z dx is 0
    // for those at every place, (x - z) d(x + z) isn't
    let found: Vec<[f64; 3]> = tiles
        .iter()
        .map(
            |&[xx, xy, yx, yy, xzh, zxh, xzv, zxv, ex, ez, both, sx, sz]| {
                let (xy, xr, yr) = ((xy + yx) / 2., (xzh - zxh) / 2., (xzv - zxv) / 2.);
                // detail both have, in the weaker direction
                let weaker = ((xx + yy) / 2. - (((xx - yy) / 2.).powi(2) + xy * xy).sqrt()).max(0.);
                let det = if weaker > 0. {
                    (xx + quiet) * (yy + quiet) - xy * xy
                } else {
                    1.
                };
                let (u, v) = (
                    ((yy + quiet) * xr - xy * yr) / det * k,
                    ((xx + quiet) * yr - xy * xr) / det * k,
                );
                let alike = (both / (ex * ez + 1e-12).sqrt()).clamp(0., 1.);
                let unlike = 1. - alike * alike + 0.003;
                // about 1 / variance; chance alone gives up to 0.3
                let good = weaker * weaker / ((ex * sz + ez * sx) * unlike + 1e-9)
                    * ((alike - 0.25) / 0.35).clamp(0., 1.).powi(2)
                    / (k * k);
                [u, v, good]
            },
        )
        .collect();
    let some: Vec<f64> = found.iter().map(|f| f[2]).filter(|g| *g > 0.).collect();
    let most = if some.is_empty() {
        1.
    } else {
        10. * median(some)
    };
    // two equations a tile
    let rows: Vec<(P4, f64, f64)> = [0, 1]
        .iter()
        .flat_map(|&r| {
            found.iter().zip(at).map(move |(f, c)| {
                (
                    if r == 0 {
                        [c[0], -c[1], 1., 0.]
                    } else {
                        [c[1], c[0], 0., 1.]
                    },
                    f[r],
                    f[2].min(most) + 1e-12,
                )
            })
        })
        .collect();
    let strong = quantile(rows.iter().map(|r| r.2).collect(), 0.75);
    let mut unit = rows.iter().map(|r| r.2).sum::<f64>() / rows.len() as f64;
    let mut far = vec![1f64; rows.len()];
    let (mut q, mut info) = ([0f64; 4], M4::default());
    for _ in 0..8 {
        info = M4::default();
        let mut goal: P4 = std::array::from_fn(|i| (0..4).map(|j| known[i][j] * first[j]).sum());
        for ((row, to, use_), f) in rows.iter().zip(&far) {
            for i in 0..4 {
                let v = row[i] * use_ * f / unit;
                goal[i] += v * to;
                (0..4).for_each(|j| info[i][j] += v * row[j]);
            }
        }
        let left: Vec<f64> = (0..16)
            .map(|i| info[i / 4][i % 4] + known[i / 4][i % 4])
            .collect();
        q = solve(&left, &goal, 4).try_into().unwrap();
        let off: Vec<f64> = rows
            .iter()
            .map(|(row, to, _)| to - (0..4).map(|i| row[i] * q[i]).sum::<f64>())
            .collect();
        let count = far.iter().filter(|f| **f > 0.3).count() as f64;
        unit = rows
            .iter()
            .zip(&far)
            .zip(&off)
            .map(|((r, f), o)| r.2 * f * o * o)
            .sum::<f64>()
            / count
            + UNIT;
        let spread =
            1.48 * median(
                rows.iter()
                    .zip(&off)
                    .filter(|(r, _)| r.2 >= strong)
                    .map(|(_, o)| o.abs())
                    .collect(),
            ) + 1e-6;
        // tiles far off the common fit count less
        far.iter_mut()
            .zip(&off)
            .for_each(|(f, o)| *f = 1. / (1. + (o / (2. * spread)).powi(2)).powi(2));
    }
    (q, info)
}

/// Takes the gray pictures one after another and keeps the last few.
pub struct Aligner {
    size: [usize; 2],
    n: usize,
    last: VecDeque<Contrast>,
    pairs: Vec<Pair>,
}

impl Aligner {
    pub fn new(w: usize, h: usize) -> Self {
        Self {
            size: [w, h],
            n: 0,
            last: VecDeque::new(),
            pairs: vec![],
        }
    }

    pub fn add(&mut self, gray: Plane) {
        assert_eq!(self.size, [gray.w, gray.h]);
        let new = Contrast::new(gray);
        for (back, old) in self.last.iter().rev().enumerate() {
            let (p, known) = line_up(old, &new);
            self.pairs.push(Pair {
                i: self.n - 1 - back,
                j: self.n,
                p,
                known,
            });
        }
        if self.last.len() == PAIRS {
            self.last.pop_front();
        }
        self.last.push_back(new);
        self.n += 1;
    }

    /// Point of the middle picture -> point of every picture: all pairs
    /// together. What is well known counts most, and neighbors change evenly.
    pub fn maps(mut self) -> Vec<Map> {
        self.last.clear();
        let (n, size, middle) = (self.n, 4 * self.n, self.n / 2);
        if n < 2 {
            return vec![SAME; n];
        }
        self.pairs.sort_by_key(|p| (p.i, p.j));
        let mut left = vec![0f64; size * size];
        for i in 1..n - 1 {
            for (k, evenly) in EVENLY.iter().enumerate() {
                let row = [(4 * i - 4 + k, 1.), (4 * i + k, -2.), (4 * i + 4 + k, 1.)];
                for (r, a) in row {
                    row.iter()
                        .for_each(|(c, b)| left[r * size + c] += a * b / evenly.powi(2));
                }
            }
        }
        (4 * middle..4 * middle + 4).for_each(|i| left[i * size + i] += 1e12);
        // Sizes and turns multiply and the shifts are turned and enlarged by
        // them. With picture = exp(size, turn) (point + shift) everything adds
        // up instead: the size and turn of a pair is the difference of the two,
        // and its shift, divided by the size and turn of the second picture, is
        // the difference of the shifts. That size comes from the round before.
        let mut trust = vec![1f64; self.pairs.len()];
        let mut p = vec![0f64; size];
        for _ in 0..10 {
            let (mut a, mut b) = (left.clone(), vec![0f64; size]);
            let pairs: Vec<Pair> = self
                .pairs
                .iter()
                .map(|q| q.added(&turned(&p[4 * q.j..])))
                .collect();
            for (q, t) in pairs.iter().zip(&trust) {
                for r in 0..4 {
                    let goal: f64 = t * (0..4).map(|c| q.known[r][c] * q.p[c]).sum::<f64>();
                    b[4 * q.i + r] -= goal;
                    b[4 * q.j + r] += goal;
                    for c in 0..4 {
                        let v = t * q.known[r][c];
                        a[(4 * q.i + r) * size + 4 * q.i + c] += v;
                        a[(4 * q.j + r) * size + 4 * q.j + c] += v;
                        a[(4 * q.i + r) * size + 4 * q.j + c] -= v;
                        a[(4 * q.j + r) * size + 4 * q.i + c] -= v;
                    }
                }
            }
            p = solve(&a, &b, size);
            // a pair that disagrees with the rest counts less
            for (q, t) in pairs.iter().zip(&mut trust) {
                let o: P4 = std::array::from_fn(|k| p[4 * q.j + k] - p[4 * q.i + k] - q.p[k]);
                let off: f64 = (0..16)
                    .map(|i| o[i / 4] * q.known[i / 4][i % 4] * o[i % 4])
                    .sum();
                *t = 1. / (1. + off / 16.).powi(2);
            }
        }
        let center = [
            (self.size[0] as f64 - 1.) / 2.,
            (self.size[1] as f64 - 1.) / 2.,
        ];
        (0..n)
            .map(|i| {
                if i == middle {
                    return SAME;
                }
                let s = turned(&p[4 * i..]);
                let from = [p[4 * i + 2] - center[0], p[4 * i + 3] - center[1]];
                std::array::from_fn(|r| {
                    [
                        s[r][0],
                        s[r][1],
                        center[r] + s[r][0] * from[0] + s[r][1] * from[1],
                    ]
                })
            })
            .collect()
    }
}

/// A map between pictures of half the size -> between the whole ones: the
/// centers of the small pixels are at 2 x + 0.5.
pub fn from_half(m: &Map) -> Map {
    if *m == SAME {
        return SAME;
    }
    m.map(|r| [r[0], r[1], 2. * r[2] + 0.5 - 0.5 * (r[0] + r[1])])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 30 pictures at full size, every pair exactly known: the maps have to be
    /// the products.
    #[test]
    fn maps_multiply() {
        let (n, w, h) = (30, 12480, 8320);
        let center = [(w as f64 - 1.) / 2., (h as f64 - 1.) / 2.];
        // around the middle: size and turn, shift
        let truth: Vec<([[f64; 2]; 2], [f64; 2])> = (0..n)
            .map(|i| {
                let far = (n / 2) as f64 - i as f64;
                (
                    turned(&[far * 1.002f64.ln(), far * 2e-5]),
                    [0.8 * far, -0.5 * far],
                )
            })
            .collect();
        let mut a = Aligner::new(w, h);
        a.n = n;
        for i in 0..n {
            for j in i + 1..(i + 1 + PAIRS).min(n) {
                let ((s, t), (u, v)) = (truth[i], truth[j]);
                let det = s[0][0] * s[1][1] - s[0][1] * s[1][0];
                let back = [
                    [s[1][1] / det, -s[0][1] / det],
                    [-s[1][0] / det, s[0][0] / det],
                ];
                let own: [[f64; 2]; 2] = std::array::from_fn(|r| {
                    std::array::from_fn(|c| u[r][0] * back[0][c] + u[r][1] * back[1][c])
                });
                let shift = [0, 1].map(|r| v[r] - own[r][0] * t[0] - own[r][1] * t[1]);
                let mut known = M4::default();
                [1e10, 1e10, 4e4, 4e4]
                    .iter()
                    .enumerate()
                    .for_each(|(k, v)| known[k][k] = *v);
                a.pairs.push(Pair {
                    i,
                    j,
                    p: [own[0][0] - 1., own[1][0], shift[0], shift[1]],
                    known,
                });
            }
        }
        let mut worst = 0f64;
        for (m, (s, t)) in a.maps().iter().zip(&truth) {
            for (x, y) in [
                (0., 0.),
                (w as f64, 0.),
                (0., h as f64),
                (w as f64, h as f64),
            ] {
                let off = |r: usize| {
                    m[r][0] * x + m[r][1] * y + m[r][2]
                        - (s[r][0] * (x - center[0]) + s[r][1] * (y - center[1]) + center[r] + t[r])
                };
                worst = worst.max(off(0).hypot(off(1)));
            }
        }
        println!("corners off by {worst:.4} px at most");
        assert!(worst < 0.01, "{worst}");
    }
}
