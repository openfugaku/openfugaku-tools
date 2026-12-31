//! How far the picture moved between two photos of the same scene, to a few
//! hundredths of a pixel, and what a photo looks like (blown out, sharp).
//!
//! A photo is read once (`look`): 24 places spread over the frame are blurred
//! and thinned to 128 x 128 numbers each, and kept as spectra. After that a
//! comparison of any two photos (`moved`) takes milliseconds. The shift is the
//! top of the phase correlation, found between the grid points by Newton's
//! method.
//!
//! Multishot's matcher (`fujimod_multishot::align`) is not used here: it finds a
//! full affine map between two photos that belong together. This has to tell
//! sets apart among hundreds of photos that mostly don't, in milliseconds per
//! pair, and to say where a part of the scene moved by itself.

use crate::rafinfo::DAMAGED;
use crate::solve::fft2::{C32, Fft2, Plans, freq};
use fujimod_multishot::raf::{Raf, Rect};
use fujimod_multishot::source::FrameSource;
use fujimod_multishot::xtrans::XTrans;
use std::f64::consts::PI;
use std::path::Path;
use std::sync::OnceLock;

/// Places; thinning; samples per place; pixels around a place that the blur
/// needs.
pub const COLS: usize = 6;
pub const ROWS: usize = 4;
pub const PLACES: usize = COLS * ROWS;
const STEP: usize = 4;
const N: usize = 128;
const NF: usize = N / 2 + 1;
const PAD: usize = 16;
/// The correlation looks at detail coarser than about 1 / BAND samples.
const BAND: f64 = 0.2;
/// px: places this close to each other show the same movement; this far off it
/// is another one.
const AGREE: f64 = 0.35;
const AWAY: f64 = 0.7;
/// Height of a trustworthy top: 1 = the two photos show exactly the same thing
/// there.
const GOOD: f64 = 0.25;
/// px between the middle and an edge: more is not a tripod.
const TURN: f64 = 3.;
/// Three places each, drawn once at random and kept, so that the same photos
/// always give the same answer.
const TRIPLES: &[[usize; 3]] = &include!("triples.in");

/// What is kept of one photo.
#[derive(Clone, Debug, Default)]
pub struct Look {
    /// Per place the half spectrum, as `Fft2` lays it out: row =
    /// horizontal frequency.
    pub spectra: Vec<Vec<C32>>,
    /// Per place: contrast of the thinned picture in units of its noise.
    pub detail: Vec<f64>,
    /// Per place: squared contrast of neighboring green photosites, against the
    /// brightness.
    pub fine: Vec<f64>,
    /// Part of the frame that is blown out.
    pub white: f64,
    /// Brightness of the middle gray, 0 to 1.
    pub level: f64,
}

#[derive(Clone, Debug)]
pub struct Move {
    /// px; None when the photos don't show one common movement.
    pub xy: Option<[f64; 2]>,
    /// Per place: has enough detail to tell.
    pub seen: Vec<bool>,
    /// Per place: did clearly something else.
    pub away: Vec<bool>,
}

fn low() -> &'static (Plans, Vec<f32>, Vec<f32>, f64) {
    static LOW: OnceLock<(Plans, Vec<f32>, Vec<f32>, f64)> = OnceLock::new();
    LOW.get_or_init(|| {
        let mut l: Vec<f32> = (0..NF * N)
            .map(|i| {
                (-(((i / N) as f64 / N as f64).hypot(freq(i % N, N)) / BAND).powi(2)).exp() as f32
            })
            .collect();
        l[0] = 0.;
        let hann = |i: usize| 0.5 - 0.5 * (2. * PI * i as f64 / (N - 1) as f64).cos();
        let window = (0..N * N)
            .map(|i| (hann(i / N) * hann(i % N)) as f32)
            .collect();
        // the half spectrum counts twice, but for its first and last row
        let all = l
            .iter()
            .enumerate()
            .map(|(i, v)| *v as f64 * twice(i / N))
            .sum();
        (Plans::new(N), l, window, all)
    })
}

fn twice(kx: usize) -> f64 {
    if kx == 0 || kx == NF - 1 { 1. } else { 2. }
}

/// Top left corners, inside the frame.
fn places(h: usize, w: usize) -> Vec<(usize, usize)> {
    let side = N * STEP;
    let at = |i: usize, l: usize, n: usize| {
        (PAD as f64 + (i + 1) as f64 * ((l - side - 2 * PAD) as f64 / (n + 1) as f64)) as usize
    };
    (0..PLACES)
        .map(|i| (at(i / COLS, h, ROWS), at(i % COLS, w, COLS)))
        .collect()
}

/// raw: photosites, w per row; `color` is that of the first photosite on. None:
/// too small a picture.
pub fn look_at(raw: &[u16], w: usize, color: XTrans, black: f32, white: f32) -> Option<Look> {
    let h = raw.len() / w;
    if w.min(h) < N * STEP + 2 * PAD {
        return None;
    }
    let every = |n: usize| {
        (0..h)
            .step_by(n)
            .flat_map(move |y| (0..w).step_by(n).map(move |x| raw[y * w + x]))
    };
    let limit = black as f64 + 0.98 * (white - black) as f64;
    let (mut top, mut count) = (0usize, 0usize);
    every(3).for_each(|v| (top, count) = (top + (v as f64 >= limit) as usize, count + 1));
    let mut small: Vec<u16> = every(12).collect();
    small.sort_unstable();
    let mid =
        (small[(small.len() - 1) / 2] as f64 + small[small.len() / 2] as f64) / 2. - black as f64;
    let mut out = Look {
        white: top as f64 / count as f64,
        level: mid / (white - black) as f64,
        ..Look::default()
    };

    let r = 3 * STEP;
    let mut k: Vec<f64> = (0..=2 * r)
        .map(|i| (-0.5 * ((i as f64 - r as f64) / STEP as f64).powi(2)).exp())
        .collect();
    let sum: f64 = k.iter().sum();
    k.iter_mut().for_each(|v| *v /= sum);
    let (plans, _, window, _) = low();
    let mut fft = Fft2::new(plans);
    let side = N * STEP + 2 * PAD;
    for (y0, x0) in places(h, w) {
        let at = |y: usize, x: usize| raw[(y0 - PAD + y) * w + x0 - PAD + x] as f32 - black;
        // blurred, every STEP-th value: first down, then across
        let rows: Vec<Vec<f64>> = (0..N)
            .map(|y| {
                (0..side)
                    .map(|x| {
                        k.iter()
                            .enumerate()
                            .map(|(i, c)| c * at(PAD + y * STEP + i - r, x) as f64)
                            .sum()
                    })
                    .collect()
            })
            .collect();
        let mut s: Vec<f64> = rows
            .iter()
            .flat_map(|row| {
                (0..N)
                    .map(|x| {
                        k.iter()
                            .zip(&row[PAD + x * STEP - r..])
                            .map(|(c, v)| c * v)
                            .sum::<f64>()
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        let mean = s.iter().sum::<f64>() / s.len() as f64;
        s.iter_mut().for_each(|v| *v -= mean);
        let (mut all, mut miss, mut pairs) = (0f64, 0f64, 0f64);
        for y in 0..side {
            for x in 0..side {
                let v = at(y, x);
                all += v as f64;
                let c = |x: usize| color.color(x0 - PAD + x, y0 - PAD + y);
                if x + 1 < side && c(x) == 1 && c(x + 1) == 1 {
                    miss += ((at(y, x + 1) - v) as f64).powi(2);
                    pairs += 1.;
                }
            }
        }
        let light = (all / (side * side) as f64).max(1.);
        // photon noise of the X-T4 at ISO 160 to 800, after the blur
        let noise = (light + 25.).sqrt() / (2. * PI.sqrt() * STEP as f64);
        out.detail.push(contrast(&s) / noise);
        out.fine.push(miss / pairs.max(1.) / (light * light));
        let mut real: Vec<f32> = s.iter().zip(window).map(|(v, w)| *v as f32 * w).collect();
        let mut spec = vec![C32::new(0., 0.); N * NF];
        fft.forward(&mut real, &mut spec);
        out.spectra.push(spec);
    }
    Some(out)
}

/// Standard deviation of a place against its mean over 9 x 9, mirrored at the
/// border.
fn contrast(s: &[f64]) -> f64 {
    let mirror = |i: isize| {
        (if i < 0 {
            -i - 1
        } else if i >= N as isize {
            2 * N as isize - 1 - i
        } else {
            i
        }) as usize
    };
    let mean9 = |f: &dyn Fn(usize) -> f64, i: usize| {
        (i as isize - 4..=i as isize + 4)
            .map(|j| f(mirror(j)))
            .sum::<f64>()
            / 9.
    };
    let across: Vec<f64> = (0..N * N)
        .map(|i| mean9(&|x| s[i / N * N + x], i % N))
        .collect();
    let d: Vec<f64> = (0..N * N)
        .map(|i| s[i] - mean9(&|y| across[y * N + i % N], i / N))
        .collect();
    let mean = d.iter().sum::<f64>() / d.len() as f64;
    (d.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / d.len() as f64).sqrt()
}

pub const LOSSY: &str = "recorded with lossy compression, which can't be merged: set RAW \
                         RECORDING to LOSSLESS COMPRESSED or UNCOMPRESSED";

/// Reads a photo, or says why that isn't possible.
pub fn look(path: &Path) -> Result<Look, String> {
    let why = |e: std::io::Error| match e.to_string() {
        m if m.contains("lossy compression") => LOSSY.to_string(),
        _ if [
            std::io::ErrorKind::InvalidData,
            std::io::ErrorKind::UnexpectedEof,
        ]
        .contains(&e.kind()) =>
        {
            DAMAGED.to_string()
        }
        m => format!("can't be read ({m})"),
    };
    let raf = Raf::open(path).map_err(why)?;
    // the active area and a few photosites more where there are any: the limits
    // in this file were measured on that part
    let a = raf.active;
    let wide = Rect {
        left: a.left.wrapping_sub(6),
        top: a.top.wrapping_sub(7),
        width: a.width + 6,
        height: a.height + 10,
    };
    let part = if a.left >= 6
        && a.top >= 7
        && wide.left + wide.width <= raf.raw_width
        && wide.top + wide.height <= raf.raw_height
    {
        wide
    } else {
        a
    };
    let raw = raf.part(part).map_err(why)?;
    let c = raf.calibration();
    look_at(
        &raw,
        part.width,
        raf.cfa_raw.shifted(part.left, part.top),
        c.black[0][0],
        c.white,
    )
    .ok_or("too small a picture".into())
}

/// Per place: shift of b against a in px, and the height of the top.
fn tops(a: &Look, b: &Look) -> (Vec<[f64; 2]>, Vec<f64>) {
    let (plans, low, _, all) = low();
    let mut fft = Fft2::new(plans);
    let mut c = vec![0f32; N * N];
    a.spectra
        .iter()
        .zip(&b.spectra)
        .map(|(a, b)| {
            let mut x: Vec<C32> = a.iter().zip(b).map(|(a, b)| a.conj() * b).collect();
            let most = x.iter().map(|v| v.norm()).fold(0f32, f32::max);
            x.iter_mut().zip(low).for_each(|(v, l)| {
                *v = if most > 0. {
                    *v / (v.norm() + 1e-6 * most) * l
                } else {
                    C32::new(0., 0.)
                }
            });
            let w = x.clone();
            fft.inverse(&mut x, &mut c);
            let top = (1..N * N).fold(0, |m, i| if c[i] > c[m] { i } else { m });
            let wrap = |v: usize| ((v + N / 2) % N) as f64 - (N / 2) as f64;
            let (mut dy, mut dx) = (wrap(top / N), wrap(top % N));
            // value, slopes and bends of the correlation at (dx, dy)
            let at = |dy: f64, dx: f64| {
                let turn = |f: f64, d: f64| (2. * PI * f * d).sin_cos();
                let ey: Vec<(f64, f64)> = (0..N).map(|j| turn(freq(j, N), dy)).collect();
                let mut s = [0f64; 6];
                for kx in 0..NF {
                    let (fx, (sx, cx)) = (
                        2. * PI * kx as f64 / N as f64,
                        turn(kx as f64 / N as f64, dx),
                    );
                    for (j, (sy, cy)) in ey.iter().enumerate() {
                        let fy = 2. * PI * freq(j, N);
                        let v = w[kx * N + j];
                        let (re, im) = (cx * cy - sx * sy, sx * cy + cx * sy);
                        let (er, ei) = (
                            twice(kx) * (v.re as f64 * re - v.im as f64 * im),
                            twice(kx) * (v.re as f64 * im + v.im as f64 * re),
                        );
                        s = [
                            s[0] + er,
                            s[1] - ei * fy,
                            s[2] - ei * fx,
                            s[3] - er * fy * fy,
                            s[4] - er * fx * fx,
                            s[5] - er * fy * fx,
                        ];
                    }
                }
                s
            };
            for _ in 0..4 {
                let [_, gy, gx, hyy, hxx, hxy] = at(dy, dx);
                let det = hyy * hxx - hxy * hxy;
                if det > 0. && hyy < 0. {
                    dy += (-(hxx * gy - hxy * gx) / det).clamp(-0.5, 0.5);
                    dx += (-(hyy * gx - hxy * gy) / det).clamp(-0.5, 0.5);
                }
            }
            ([dx * STEP as f64, dy * STEP as f64], at(dy, dx)[0] / all)
        })
        .unzip()
}

/// The movement that most places agree on, at the middle of the frame.
pub fn moved(a: &Look, b: &Look) -> Move {
    let (d, top) = tops(a, b);
    agree(
        &d,
        &top,
        a.detail
            .iter()
            .zip(&b.detail)
            .map(|(a, b)| a.min(*b) > 4.)
            .collect(),
    )
}

/// 1, across, down (-1 to 1) of a place.
fn plane(i: usize) -> [f64; 3] {
    [
        1.,
        2. * ((i % COLS) as f64 + 0.5) / COLS as f64 - 1.,
        2. * ((i / COLS) as f64 + 0.5) / ROWS as f64 - 1.,
    ]
}

type Plane = [[f64; 2]; 3];

fn on_plane(p: &Plane, i: usize) -> [f64; 2] {
    let f = plane(i);
    [0, 1].map(|c| (0..3).map(|k| f[k] * p[k][c]).sum())
}

/// The plane closest to d at these places (least squares; the flattest one if
/// they lie on a line).
fn through(d: &[[f64; 2]], at: &[usize]) -> Plane {
    let (mut m, mut g) = ([[0f64; 3]; 3], [[0f64; 2]; 3]);
    for &i in at {
        let f = plane(i);
        for r in 0..3 {
            (0..3).for_each(|c| m[r][c] += f[r] * f[c]);
            (0..2).for_each(|c| g[r][c] += f[r] * d[i][c]);
        }
    }
    // main directions (Jacobi)
    let mut v = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
    for _ in 0..12 {
        for (p, q) in [(0, 1), (0, 2), (1, 2)] {
            if m[p][q].abs() < 1e-300 {
                continue;
            }
            let t = (m[q][q] - m[p][p]) / (2. * m[p][q]);
            let t = (if t < 0. { -1. } else { 1. }) / (t.abs() + (t * t + 1.).sqrt());
            let c = 1. / (t * t + 1.).sqrt();
            let s = t * c;
            for r in &mut m {
                (r[p], r[q]) = (c * r[p] - s * r[q], s * r[p] + c * r[q]);
            }
            for k in 0..3 {
                (m[p][k], m[q][k]) = (c * m[p][k] - s * m[q][k], s * m[p][k] + c * m[q][k]);
                (v[k][p], v[k][q]) = (c * v[k][p] - s * v[k][q], s * v[k][p] + c * v[k][q]);
            }
        }
    }
    let most = (0..3).map(|i| m[i][i]).fold(0., f64::max);
    let mut out = [[0.; 2]; 3];
    for e in (0..3).filter(|&e| m[e][e] > 1e-12 * most) {
        for c in 0..2 {
            let a = (0..3).map(|k| v[k][e] * g[k][c]).sum::<f64>() / m[e][e];
            (0..3).for_each(|k| out[k][c] += a * v[k][e]);
        }
    }
    out
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_unstable_by(f64::total_cmp);
    (v[(v.len() - 1) / 2] + v[v.len() / 2]) / 2.
}

/// d: shift per place, top: how sure, seen: enough detail there. Either all
/// places moved alike, or evenly changing over the frame: the camera turned a
/// little.
pub fn agree(d: &[[f64; 2]], top: &[f64], seen: Vec<bool>) -> Move {
    let good: Vec<usize> = (0..d.len()).filter(|&i| seen[i] && top[i] > GOOD).collect();
    let off = |i: usize, p: [f64; 2]| (d[i][0] - p[0]).hypot(d[i][1] - p[1]);
    let all = |at: &[usize]| [0, 1].map(|c| median(at.iter().map(|&i| d[i][c]).collect()));
    let found = |mid: [f64; 2], at: &dyn Fn(usize) -> [f64; 2]| {
        let away = (0..d.len())
            .map(|i| seen[i] && (!good.contains(&i) || off(i, at(i)) > AWAY))
            .collect();
        Move {
            xy: Some(mid),
            seen: seen.clone(),
            away,
        }
    };
    if good.len() < 3 {
        return Move {
            xy: None,
            away: vec![false; d.len()],
            seen,
        };
    }
    let near = |i: usize| good.iter().copied().filter(move |&j| off(j, d[i]) < AGREE);
    // the first of those with the most neighbors
    let lead = good
        .iter()
        .rev()
        .copied()
        .max_by_key(|&i| near(i).count())
        .unwrap();
    let mid = all(&near(lead).collect::<Vec<_>>());
    let same: Vec<usize> = good
        .iter()
        .copied()
        .filter(|&i| off(i, mid) < AGREE)
        .collect();
    if good.len() >= 8 {
        // planes through three places each; the one that most places lie on
        let on = |p: &Plane| {
            good.iter()
                .copied()
                .filter(|&i| off(i, on_plane(p, i)) < AGREE)
                .collect::<Vec<_>>()
        };
        let mut best: Option<Vec<usize>> = None;
        for t in TRIPLES.iter().filter(|t| t.iter().all(|&i| i < good.len())) {
            let p = through(d, &t.map(|i| good[i]));
            if p[1..].iter().flatten().all(|v| v.abs() < TURN) {
                let o = on(&p);
                if best.as_ref().is_none_or(|b| o.len() > b.len()) {
                    best = Some(o);
                }
            }
        }
        if let Some(mut at) = best {
            let mut fit = [[0.; 2]; 3];
            for _ in 0..2 {
                fit = through(d, &at);
                at = on(&fit);
            }
            if at.len() >= same.len().max(8) {
                return found(fit[0], &|i| on_plane(&fit, i));
            }
        }
    }
    if (same.len() as f64) < (0.25 * seen.iter().filter(|s| **s).count() as f64).max(3.) {
        return Move {
            xy: None,
            away: vec![false; d.len()],
            seen,
        };
    }
    let mid = all(&same);
    found(mid, &|_| mid)
}
