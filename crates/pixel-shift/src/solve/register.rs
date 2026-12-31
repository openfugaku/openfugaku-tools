//! Where every frame's photosites look in the reference frame.
//!
//! Start: a robust affine fit through shifts of coarse patches. The subject may
//! repeat every few px, so only the lowest frequencies count. (Multishot's
//! alignment also works here and ends within 0.004 px of it, but on one of four
//! real sets it left a faulty photosite in: see "Registration and multishot's
//! alignment" in the README.) Then Gauss-Newton on the frames' misfit against
//! the solved picture itself, summed over tiles spread over the frame, and solve
//! again. All frames move, the reference too; afterwards everything is shifted back so
//! that the reference stays put. (With the reference held fixed, an error the
//! other frames share would go away only by 1 / frames per round.)

use crate::solve::fft2::{C32, Fft2, Plans};
use crate::solve::frames::{Map, Noise, Stack, gaussian};
use crate::solve::samples::{Gather, Pick, Samples, Tile};
use crate::solve::solver::{Optics, View};
use crate::solve::tile::{Prior, Setup, Worker, units};
use crate::solve::warp::{Warp, cholesky, terms};
use rayon::prelude::*;
use std::sync::Arc;

const STEP: usize = 4;

/// Frame blurred with a Gaussian of 4 photosites (the color pattern is gone
/// then), every 4th value.
fn coarse(s: &Stack, j: usize) -> (Vec<f32>, usize, usize) {
    let r = 12isize;
    let mut k: Vec<f32> = (-r..=r).map(|i| (-(i * i) as f32 / 32.).exp()).collect();
    let t: f32 = k.iter().sum();
    k.iter_mut().for_each(|v| *v /= t);
    let (w, h) = (s.w.div_ceil(STEP), s.h.div_ceil(STEP));
    let mirror = |i: isize, n: usize| {
        if i < 0 {
            (-i - 1) as usize
        } else if i >= n as isize {
            2 * n - 1 - i as usize
        } else {
            i as usize
        }
    };
    let rows: Vec<Vec<f32>> = (0..s.h)
        .into_par_iter()
        .map(|y| {
            let raw = &s.raw[j][y * s.w..][..s.w];
            let v: Vec<f32> = raw
                .iter()
                .enumerate()
                .map(|(x, &r)| r as f32 - s.black[y % 6][x % 6])
                .collect();
            (0..w)
                .map(|x| {
                    k.iter()
                        .enumerate()
                        .map(|(i, c)| c * v[mirror((x * STEP) as isize + i as isize - r, s.w)])
                        .sum()
                })
                .collect()
        })
        .collect();
    let mut out = vec![0f32; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, o)| {
        for (i, c) in k.iter().enumerate() {
            for (o, v) in o
                .iter_mut()
                .zip(&rows[mirror((y * STEP) as isize + i as isize - r, s.h)])
            {
                *o += c * v;
            }
        }
    });
    (out, w, h)
}

/// Shift of b against a (n x n) from the lowest frequencies, and how far the
/// peak stands out.
fn low_shift(f: &mut Fft2, a: &[f32], b: &[f32]) -> (f64, f64, f64) {
    let (n, nf) = (f.p.n, f.p.nf);
    let hann = |i: usize| 0.5 - 0.5 * (2. * std::f64::consts::PI * i as f64 / (n - 1) as f64).cos();
    let mut spec = |p: &[f32]| {
        let m = p.iter().sum::<f32>() / p.len() as f32;
        let mut w: Vec<f32> = p
            .iter()
            .enumerate()
            .map(|(i, v)| (v - m) * (hann(i % n) * hann(i / n)) as f32)
            .collect();
        let mut s = vec![C32::new(0., 0.); n * nf];
        f.forward(&mut w, &mut s);
        s
    };
    let (a, b) = (spec(a), spec(b));
    let mut x: Vec<C32> = a.iter().zip(&b).map(|(a, b)| a.conj() * b).collect();
    let max = x.iter().map(|v| v.norm()).fold(0., f32::max).max(1e-30);
    for (i, v) in x.iter_mut().enumerate() {
        let (fx, fy) = (
            (i / n) as f64 / n as f64,
            crate::solve::fft2::freq(i % n, n),
        );
        *v *= (-(fx * fx + fy * fy) / 0.04).exp() as f32 / (v.norm() + 1e-6 * max);
    }
    let mut c = vec![0f32; n * n];
    f.inverse(&mut x, &mut c);
    let i = (0..n * n).max_by(|&p, &q| c[p].total_cmp(&c[q])).unwrap();
    let (px, py) = (i % n, i / n);
    let rms = (c.iter().map(|v| (v * v) as f64).sum::<f64>() / c.len() as f64).sqrt();
    let top = |l: f32, m: f32, r: f32| {
        let q = l - 2. * m + r;
        if q < 0. {
            ((l - r) / (2. * q)) as f64
        } else {
            0.
        }
    };
    let at = |x: usize, y: usize| c[(y % n) * n + x % n];
    let dx = px as f64 + top(at(px + n - 1, py), at(px, py), at(px + 1, py));
    let dy = py as f64 + top(at(px, py + n - 1), at(px, py), at(px, py + 1));
    let wrap = |d: f64| (d + n as f64 / 2.).rem_euclid(n as f64) - n as f64 / 2.;
    (wrap(dx), wrap(dy), c[i] as f64 / rms.max(1e-30))
}

/// Affine warps from coarse patches; patches that disagree lose their say.
pub fn start(s: &Stack) -> Vec<Warp> {
    let (a, w, h) = coarse(s, 0);
    let n = ((w.min(h) * 2 / 5).clamp(16, 256) / 2) * 2;
    let count = |l: usize| ((l as f64 / n as f64 * 1.3).ceil() as usize).max(3);
    let (nx, ny) = (count(w), count(h));
    let spots: Vec<(usize, usize)> = (0..nx * ny)
        .map(|i| ((i % nx) * (w - n) / (nx - 1), (i / nx) * (h - n) / (ny - 1)))
        .collect();
    let plans = Plans::new(n);
    let cut = |p: &[f32], (x, y): (usize, usize)| -> Vec<f32> {
        (y..y + n)
            .flat_map(|r| p[r * w + x..][..n].iter().copied())
            .collect()
    };
    let mut out = vec![Warp::zero(s.w, s.h, 1)];
    for j in 1..s.raw.len() {
        let (b, _, _) = coarse(s, j);
        let d: Vec<(f64, f64, f64)> = spots
            .par_iter()
            .map_init(
                || Fft2::new(&plans),
                |f, &p| low_shift(f, &cut(&a, p), &cut(&b, p)),
            )
            .collect();
        let mut warp = Warp::zero(s.w, s.h, 1);
        let phi: Vec<[f64; 3]> = spots
            .iter()
            .map(|&(x, y)| {
                let mut f = [0.; 3];
                warp.basis(
                    ((x + n / 2) * STEP) as f64,
                    ((y + n / 2) * STEP) as f64,
                    &mut f,
                );
                f
            })
            .collect();
        // start from the median shift (slope 0), then reweighted least squares
        let med = |f: &dyn Fn(&(f64, f64, f64)) -> f64| {
            let mut v: Vec<f64> = d.iter().map(f).collect();
            v.sort_by(f64::total_cmp);
            v[v.len() / 2] * STEP as f64
        };
        (warp.dx[0], warp.dy[0]) = (med(&|d| d.0), med(&|d| d.1));
        for round in 0..12 {
            let c = if round < 4 { 2. } else { 0.5 };
            let (mut m, mut gx, mut gy) = ([0.; 9], [0.; 3], [0.; 3]);
            for (f, d) in phi.iter().zip(&d) {
                let p = |c: &[f64]| c.iter().zip(f).map(|(a, b)| a * b).sum::<f64>();
                let (tx, ty) = (d.0 * STEP as f64, d.1 * STEP as f64);
                let e = ((tx - p(&warp.dx)).powi(2) + (ty - p(&warp.dy)).powi(2)) / (c * c);
                let q = d.2.powi(2) / (1. + e).powi(2);
                for r in 0..3 {
                    gx[r] += q * f[r] * tx;
                    gy[r] += q * f[r] * ty;
                    for c in 0..3 {
                        m[3 * r + c] += q * f[r] * f[c];
                    }
                }
            }
            // a weak pull of the slopes towards zero, for the case that few
            // patches agree
            let t = 1e-3 * m[0];
            m[4] += t;
            m[8] += t;
            if let (Some(x), Some(y)) = (cholesky(3, &m, &gx), cholesky(3, &m, &gy)) {
                (warp.dx, warp.dy) = (x, y);
            }
        }
        out.push(warp);
    }
    out
}

/// Brightness of every frame relative to the reference, per color, from
/// whole-frame sums over blocks that are far from clipping.
pub fn start_gains(s: &Stack) -> Vec<[f32; 3]> {
    let all: Vec<[Map; 3]> = (0..s.raw.len())
        .into_par_iter()
        .map(|j| Map::means(s, j, 0.))
        .collect();
    let top = 0.7 * s.range;
    // a brighter frame may be blown out where the first isn't
    let blown: Option<Vec<Vec<bool>>> = s.changing.as_ref().map(|_| {
        (0..s.raw.len())
            .into_par_iter()
            .map(|j| s.blown(j))
            .collect()
    });
    all.iter()
        .enumerate()
        .map(|(j, m)| {
            [0, 1, 2].map(|k| {
                let (mut a, mut b) = (0f64, 0f64);
                for (i, (v, r)) in m[k].v.iter().zip(&all[0][k].v).enumerate() {
                    if (0..3).all(|c| all[0][c].v[i] < top)
                        && blown.as_ref().is_none_or(|b| !b[0][i] && !b[j][i])
                    {
                        a += *v as f64;
                        b += *r as f64;
                    }
                }
                if b > 0. { (a / b) as f32 } else { 1. }
            })
        })
        .collect()
}

/// Tiles spread over the frame in nx x ny cells, in each cell the place with
/// the strongest coarse detail out of nine.
pub fn spread_tiles(
    s: &Stack,
    means: &Map,
    n: usize,
    scale: f64,
    nx: usize,
    ny: usize,
    textured: bool,
) -> Vec<Tile> {
    let side = n as f64 / scale;
    let (nx, ny) = (
        nx.min((s.w as f64 / side * 1.5).ceil() as usize),
        ny.min((s.h as f64 / side * 1.5).ceil() as usize),
    );
    let fine = gaussian(&means.v, means.w, means.h, 3.);
    let detail: Vec<f32> = means
        .v
        .iter()
        .zip(&fine)
        .map(|(a, b)| ((a - b) / b.max(1.)).powi(2) * b.max(0.))
        .collect();
    let block = crate::solve::frames::BLOCK as f64;
    let energy = |x: f64, y: f64| {
        let r = |p: f64, m: usize| {
            ((p.max(0.) / block) as usize).min(m)..(((p + side).max(0.) / block) as usize).min(m)
        };
        r(y, means.h)
            .map(|j| detail[j * means.w..][r(x, means.w)].iter().sum::<f32>())
            .sum::<f32>()
    };
    let mut out = vec![];
    for i in 0..nx * ny {
        // first photosite of the tile: from a little outside the frame to a
        // little outside on the other side
        let room = |l: usize| (l as f64 - side + 32.).max(0.);
        let (cw, ch) = (room(s.w) / nx as f64, room(s.h) / ny as f64);
        let (x, y) = ((i % nx) as f64 * cw - 16., (i / nx) as f64 * ch - 16.);
        let best = if textured && room(s.w) > 0. && room(s.h) > 0. {
            (0..9)
                .map(|c| (x + (c % 3) as f64 * cw / 3., y + (c / 3) as f64 * ch / 3.))
                .max_by(|a, b| energy(a.0, a.1).total_cmp(&energy(b.0, b.1)))
                .unwrap()
        } else {
            let mid = |p: f64, c: f64, l: usize| {
                if c > 0. {
                    p + c / 2.
                } else {
                    (l as f64 - side) / 2.
                }
            };
            (mid(x, cw, s.w), mid(y, ch, s.h))
        };
        out.push(Tile {
            n,
            ox: (best.0 * scale).round() as i64,
            oy: (best.1 * scale).round() as i64,
            scale,
        });
    }
    out
}

/// What the last registration step saw in one tile and frame.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Local {
    /// Center of the tile in photosites.
    pub x: f64,
    pub y: f64,
    pub frame: usize,
    /// Shift this tile alone would still like (px).
    pub dx: f64,
    pub dy: f64,
    /// Its error bar from the noise (px).
    pub err: f64,
    /// Brightness against the solved picture, green.
    pub gain: f64,
}

pub struct Registration {
    pub warps: Vec<Warp>,
    pub gains: Vec<[f32; 3]>,
    pub noise: Noise,
    pub local: Vec<Local>,
    /// Largest change of the last round (px).
    pub moved: f64,
}

pub struct Options {
    pub degree: usize,
    pub rounds: usize,
    pub steps: usize,
    pub eps: f32,
    pub lambda: f32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            degree: 1,
            rounds: 3,
            steps: 300,
            eps: 1.,
            lambda: 20.,
        }
    }
}

/// Sums for one frame: normal matrix and right side of the warp, and the
/// misfit.
struct Sums {
    m: Vec<f64>,
    g: Vec<f64>,
    miss: f64,
    count: f64,
}

pub fn refine(
    s: &Stack,
    o: &Arc<Optics>,
    tiles: &[Tile],
    means: &[Map; 3],
    mut r: Registration,
    opt: &Options,
    say: &dyn Fn(String),
) -> Registration {
    let nb = terms(opt.degree);
    r.warps
        .iter_mut()
        .for_each(|w| *w = w.with_degree(opt.degree));
    let k = 1; // green: most photosites, the finest detail
    for round in 0..opt.rounds {
        let unit = units(s, means, r.noise, tiles[0].scale, Prior::Signal);
        let setup = Setup {
            gather: Gather {
                stack: s,
                warps: &r.warps,
                gains: &r.gains,
                noise: r.noise,
                fringes: None,
            },
            unit: &unit,
            means,
            lambda: [opt.lambda; 3],
            steps: opt.steps,
            eps: opt.eps,
        };
        let seen: Vec<Vec<f32>> = tiles
            .par_iter()
            .map_init(
                || Worker::new(o),
                |w, t| {
                    w.solve(&setup, t, k, Pick::All, false);
                    let mut p = vec![0.; t.n * t.n];
                    w.view(View::Seen, &mut p);
                    p
                },
            )
            .collect();
        let before = r.warps.clone();
        for inner in 0..4 {
            let g = Gather {
                stack: s,
                warps: &r.warps,
                gains: &r.gains,
                noise: r.noise,
                fringes: None,
            };
            let per: Vec<(Vec<Sums>, Vec<Local>)> = tiles
                .par_iter()
                .zip(&seen)
                .map(|(t, p)| misfit(&g, o, t, p, k, nb))
                .collect();
            let mut worst = 0f64;
            let (mut miss, mut count) = (0., 0.);
            let mut step = vec![];
            for j in 0..s.raw.len() {
                let (mut m, mut v) = (vec![0.; 4 * nb * nb], vec![0.; 2 * nb]);
                for (q, _) in &per {
                    m.iter_mut().zip(&q[j].m).for_each(|(a, b)| *a += b);
                    v.iter_mut().zip(&q[j].g).for_each(|(a, b)| *a += b);
                    miss += q[j].miss;
                    count += q[j].count;
                }
                for i in 0..2 * nb {
                    m[i * 2 * nb + i] *= 1. + 1e-9;
                }
                step.push(cholesky(2 * nb, &m, &v).unwrap_or(vec![0.; 2 * nb]));
            }
            for (j, w) in r.warps.iter_mut().enumerate().skip(1) {
                for i in 0..nb {
                    w.dx[i] += step[j][i] - step[0][i];
                    w.dy[i] += step[j][nb + i] - step[0][nb + i];
                }
                worst = worst
                    .max((step[j][0] - step[0][0]).abs())
                    .max((step[j][nb] - step[0][nb]).abs());
            }
            r.local = per.into_iter().flat_map(|p| p.1).collect();
            // the frames' own misfit, a little more because the picture follows
            // its noise
            let k = (1.25 * miss / count.max(1.)) as f32;
            r.noise = Noise {
                a: r.noise.a * k,
                b: r.noise.b * k,
            };
            if worst < 2e-4 || inner == 3 {
                break;
            }
        }
        r.moved = r
            .warps
            .iter()
            .zip(&before)
            .flat_map(|(a, b)| [(a.dx[0] - b.dx[0]).abs(), (a.dy[0] - b.dy[0]).abs()])
            .fold(0., f64::max);
        say(format!(
            "registration round {}: moved by up to {:.4} px, misfit noise about {:.2} * signal",
            round + 1,
            r.moved,
            r.noise.a
        ));
    }
    r
}

/// The frames' misfit against the solved picture `p` of one tile.
fn misfit(
    g: &Gather,
    o: &Optics,
    t: &Tile,
    p: &[f32],
    k: usize,
    nb: usize,
) -> (Vec<Sums>, Vec<Local>) {
    let (mut s, mut clipped) = (Samples::default(), Samples::default());
    s.collect(g, t, k, Pick::All, true, &mut clipped);
    let (mut out, mut local) = (vec![], vec![]);
    let mut f = vec![0.; nb];
    for (j, warp) in g.warps.iter().enumerate() {
        let range = s.first[j]..s.first[j + 1];
        let q: Vec<[f32; 3]> = range
            .clone()
            .map(|i| s.slope(&o.table, t.n, p, i))
            .collect();
        // brightness and offset of this frame here
        let (mut c, mut a) = ([0f64; 3], [0f64; 2]);
        for (q, i) in q.iter().zip(range.clone()) {
            let (w, v, p) = (s.w[i] as f64, s.v[i] as f64, q[0] as f64);
            c[0] += w * p * p;
            c[1] += w * p;
            c[2] += w;
            a[0] += w * p * v;
            a[1] += w * v;
        }
        let det = c[0] * c[2] - c[1] * c[1];
        let (gain, off) = if det > 1e-9 * c[0] * c[2] {
            (
                (a[0] * c[2] - a[1] * c[1]) / det,
                (a[1] * c[0] - a[0] * c[1]) / det,
            )
        } else {
            (1., 0.)
        };
        let mut u = Sums {
            m: vec![0.; 4 * nb * nb],
            g: vec![0.; 2 * nb],
            miss: 0.,
            count: 0.,
        };
        let mut l = [0f64; 5];
        for (q, i) in q.iter().zip(range) {
            let e = s.v[i] as f64 - gain * q[0] as f64 - off;
            u.miss += e * e * s.w[i] as f64;
            u.count += 1.;
            // strong detail: the model itself is good to about 2 %
            let w = 1. / (1. / s.w[i] as f64 + (0.02 * s.v[i] as f64).powi(2));
            let (jx, jy) = (-gain * t.scale * q[1] as f64, -gain * t.scale * q[2] as f64);
            l[0] += w * jx * jx;
            l[1] += w * jx * jy;
            l[2] += w * jy * jy;
            l[3] += w * jx * e;
            l[4] += w * jy * e;
            warp.basis(s.site[i][0] as f64, s.site[i][1] as f64, &mut f);
            for r in 0..nb {
                u.g[r] += w * jx * e * f[r];
                u.g[nb + r] += w * jy * e * f[r];
                for c in 0..nb {
                    let ff = w * f[r] * f[c];
                    u.m[r * 2 * nb + c] += ff * jx * jx;
                    u.m[r * 2 * nb + nb + c] += ff * jx * jy;
                    u.m[(nb + r) * 2 * nb + c] += ff * jx * jy;
                    u.m[(nb + r) * 2 * nb + nb + c] += ff * jy * jy;
                }
            }
        }
        let det = (l[0] * l[2] - l[1] * l[1]).max(1e-30);
        let mid = |o: i64| t.site(o as f64 + t.n as f64 / 2.);
        local.push(Local {
            x: mid(t.ox),
            y: mid(t.oy),
            frame: j,
            dx: (l[3] * l[2] - l[4] * l[1]) / det,
            dy: (l[4] * l[0] - l[3] * l[1]) / det,
            err: ((l[0] + l[2]) / det).sqrt(),
            gain: gain + off * c[2] / c[1].max(1e-30),
        });
        out.push(u);
    }
    (out, local)
}
