//! How the places of the color pattern differ in sensitivity, measured on
//! smooth parts of the frames and evened out.
//!
//! A green photosite between a red and a blue one reads about 0.9 % more than
//! the others. The merge shows such differences as a fine grid, because all
//! frames have them at nearly the same places. They depend on the light a
//! little: some of what falls on the neighbors leaks in. README, "The grid".

use crate::solve::frames::{BLOCK, LEFT_OUT, Map, Stack};
use crate::solve::warp::cholesky;
use rayon::prelude::*;
use serde::Serialize;

/// The frame is cut into squares of `SQUARE` blocks, dealt out to `GROUPS`
/// groups. How much the result changes without one of them says how sure it is.
const GROUPS: usize = 8;
const SQUARE: usize = 16;
/// Fewer photosites than this per place, over all frames, tell nothing.
const LEAST: f64 = 1000.;
/// No photosite is corrected by more than this part of its value.
const MOST: f32 = 0.03;

/// What the differences may depend on, per color and block of 6 x 6 photosites:
/// brightness of the other two colors (R before G before B) against this one,
/// and 100 RAW units over the brightness (a place that reads the same few units
/// too much everywhere shows in the shade).
const N: usize = 3;
pub type Light = [f32; N];

/// Sums per place: products of (1, the light, error), weighted, row by row; at
/// the end how many.
const M: usize = N + 2;
type Sums = [f64; M * M + 1];

/// What was found for one color.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Color {
    pub usual: Light,
    /// The light that was seen, from and to: beyond it the differences are
    /// taken to stay the same.
    pub range: [Light; 2],
    /// The independent ways in which the light varies, as factors on light -
    /// usual (unit: a standard deviation).
    pub ways: [[f32; N]; N],
    /// Differences between the places, rms: in the usual light, and per
    /// standard deviation in each way. How uncertain each place's is. How much
    /// was used.
    pub rms: [f32; N + 1],
    pub error: [f32; N + 1],
    pub used: [f32; N + 1],
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Places {
    /// Per place, y % 12 * 12 + x % 12: reads this part too much in the usual
    /// light, and per standard deviation in each way.
    pub off: Vec<[f32; N + 1]>,
    pub colors: [Color; 3],
    /// Photosites that were looked at, as a part of all.
    pub part: f32,
}

/// The light in block b for color k. m: brightness of each color per block.
fn light(m: &[Map; 3], k: usize, b: usize) -> Light {
    let own = m[k].v[b].max(10.);
    let [p, q] = [[1, 2], [0, 2], [0, 1]][k].map(|o: usize| m[o].v[b] / own);
    [p, q, 100. / own]
}

/// Blocks where the scene is smooth: the blocks around are as bright, the
/// photosites scatter no more than their noise lets them, and nothing is
/// clipped or nearly black. m: the blocks' means, not blurred.
fn smooth(s: &Stack, frame: usize, m: &[Map; 3]) -> Vec<bool> {
    let (w, h) = (m[0].w, m[0].h);
    // scatter against the shot noise with some read noise, in units that depend
    // on the ISO; not a number: don't use
    let mut scatter = vec![f32::NAN; w * h];
    for (b, o) in scatter.iter_mut().enumerate() {
        let (bx, by) = (b % w, b / w);
        let mean = [0, 1, 2].map(|k| m[k].v[b]);
        if bx == 0 || by == 0 || bx + 1 == w || by + 1 == h || mean.iter().any(|&v| v < 20.) {
            continue;
        }
        let around = |i: usize| b + i % 3 + i / 3 * w - w - 1;
        let flat = (0..3).all(|k| {
            let (lo, hi) = (0..9).fold((f32::MAX, 0f32), |(l, h), i| {
                (l.min(m[k].v[around(i)]), h.max(m[k].v[around(i)]))
            });
            hi - lo < 0.04 * mean[k] + 2. * mean[k].sqrt()
        });
        if !flat {
            continue;
        }
        let (mut sum, mut n, mut clipped) = (0., 0., false);
        for y in by * BLOCK..(by + 1) * BLOCK {
            for x in bx * BLOCK..(bx + 1) * BLOCK {
                let r = s.raw[frame][y * s.w + x];
                clipped |= r as f32 >= s.clip;
                if r != LEFT_OUT && !s.skip[y % 12][x % 12] {
                    let v = mean[s.cfa.color(x, y) as usize];
                    (sum, n) = (
                        sum + (r as f32 - s.black[y % 6][x % 6] - v).powi(2) / (v + 8.),
                        n + 1.,
                    );
                }
            }
        }
        if !clipped && n > 0. {
            *o = sum / n;
        }
    }
    // over 3 x 3 blocks: a limit for each block alone would prefer those whose
    // photosites differ less than usual
    let wide: Vec<f32> = (0..w * h)
        .map(|b| {
            if scatter[b].is_nan() {
                f32::NAN
            } else {
                (0..9)
                    .map(|i| scatter[b + i % 3 + i / 3 * w - w - 1])
                    .sum::<f32>()
                    / 9.
            }
        })
        .collect();
    let mut all: Vec<f32> = wide.iter().copied().filter(|v| !v.is_nan()).collect();
    if all.is_empty() {
        return vec![false; w * h];
    }
    let n = all.len() / 5;
    let quiet = *all.select_nth_unstable_by(n, f32::total_cmp).1;
    wide.iter().map(|v| *v < 1.35 * quiet).collect()
}

/// The sums of one frame, by group and place, and per color from where to where
/// the light goes (but for the outermost 2 in 1000 blocks).
fn sums(s: &Stack, frame: usize) -> (Vec<Sums>, [[Light; 2]; 3]) {
    let mut m = Map::means(s, frame, 0.);
    // of a photosite's noise variance: enough up to ISO 800 or so, and known if
    // the exposure changed
    let grain = s
        .changing
        .as_ref()
        .map_or(2., |c| (1.5 * c.grain * c.amplification[frame]).max(2.));
    let ok = smooth(s, frame, &m);
    let w = m[0].w;
    m.iter_mut().for_each(|m| m.blur(1.));
    let mut out = vec![[0.; M * M + 1]; GROUPS * 144];
    let blocks: Vec<usize> = (0..ok.len()).filter(|&b| ok[b]).collect();
    let mut range = [[[f32::MAX; N], [f32::MIN; N]]; 3];
    for (k, range) in range.iter_mut().enumerate() {
        for i in 0..N {
            let mut v: Vec<f32> = blocks.iter().map(|&b| light(&m, k, b)[i]).collect();
            v.sort_unstable_by(f32::total_cmp);
            if let (Some(lo), Some(hi)) = (v.get(v.len() / 500), v.iter().rev().nth(v.len() / 500))
            {
                (range[0][i], range[1][i]) = (*lo, *hi);
            }
        }
    }
    for b in blocks {
        let (bx, by) = (b % w, b / w);
        let group = (bx / SQUARE + 3 * (by / SQUARE)) % GROUPS;
        for k in 0..3 {
            let v = &m[k].v;
            // the scene is a plane here
            let (mid, sx, sy) = (
                v[b],
                (v[b + 1] - v[b - 1]) / (2 * BLOCK) as f32,
                (v[b + w] - v[b - w]) / (2 * BLOCK) as f32,
            );
            let mut f = [1.; M];
            f[1..=N]
                .iter_mut()
                .zip(light(&m, k, b))
                .for_each(|(f, l)| *f = l as f64);
            for y in 0..BLOCK {
                for x in 0..BLOCK {
                    let (px, py) = (bx * BLOCK + x, by * BLOCK + y);
                    let r = s.raw[frame][py * s.w + px];
                    if s.cfa.color(px, py) as usize != k
                        || r == LEFT_OUT
                        || s.skip[py % 12][px % 12]
                    {
                        continue;
                    }
                    let should = mid + sx * (x as f32 - 2.5) + sy * (y as f32 - 2.5);
                    let e = (r as f32 - s.black[py % 6][px % 6]) / should - 1.;
                    // faulty photosites don't count
                    if e * e * should * should > 25. * (grain * should + 20.) {
                        continue;
                    }
                    f[M - 1] = e as f64;
                    let g = (should * should / (should + 8.)) as f64;
                    let o = &mut out[group * 144 + py % 12 * 12 + px % 12];
                    for (row, a) in o.as_chunks_mut::<M>().0.iter_mut().zip(f) {
                        row.iter_mut().zip(f).for_each(|(o, c)| *o += g * a * c);
                    }
                    o[M * M] += 1.;
                }
            }
        }
    }
    (out, range)
}

/// Main directions of a symmetric matrix (Jacobi): rows of unit length, and the
/// variance along each.
fn directions(mut a: [[f64; N]; N]) -> ([[f64; N]; N], [f64; N]) {
    let mut v: [[f64; N]; N] =
        std::array::from_fn(|i| std::array::from_fn(|j| (i == j) as u8 as f64));
    for _ in 0..30 {
        for p in 0..N {
            for q in p + 1..N {
                let (sin, cos) = (0.5 * (2. * a[p][q]).atan2(a[p][p] - a[q][q])).sin_cos();
                for row in &mut a {
                    (row[p], row[q]) = (cos * row[p] + sin * row[q], cos * row[q] - sin * row[p]);
                }
                for m in [&mut a, &mut v] {
                    for i in 0..N {
                        (m[p][i], m[q][i]) =
                            (cos * m[p][i] + sin * m[q][i], cos * m[q][i] - sin * m[p][i]);
                    }
                }
            }
        }
    }
    (v, std::array::from_fn(|i| a[i][i]))
}

/// Least squares for one place: error = off + slopes * ways. None: it can't be
/// told.
fn fit(t: &Sums, c: &Color) -> Option<Vec<f64>> {
    // 1 and the ways from 1 and the light
    let f: [[f64; N + 1]; N + 1] = std::array::from_fn(|i| {
        if i == 0 {
            return std::array::from_fn(|j| (j == 0) as u8 as f64);
        }
        let way = c.ways[i - 1];
        let usual = -way
            .iter()
            .zip(&c.usual)
            .map(|(f, u)| *f as f64 * *u as f64)
            .sum::<f64>();
        std::array::from_fn(|j| if j == 0 { usual } else { way[j - 1] as f64 })
    });
    let n = N + 1;
    let dot = |i: usize, j: usize| {
        (0..n * n)
            .map(|q| f[i][q / n] * f[j][q % n] * t[q / n * M + q % n])
            .sum::<f64>()
    };
    // (a way that doesn't vary is held at 0)
    let m: Vec<f64> = (0..n * n)
        .map(|q| {
            dot(q / n, q % n)
                + if q / n == q % n && q > 0 {
                    1e-3 * t[0]
                } else {
                    0.
                }
        })
        .collect();
    let g: Vec<f64> = (0..n)
        .map(|i| (0..n).map(|q| f[i][q] * t[q * M + M - 1]).sum())
        .collect();
    cholesky(n, &m, &g)
}

impl Places {
    /// None: too little of the scene is smooth.
    pub fn measure(s: &Stack) -> Option<Self> {
        if s.w < 6 * BLOCK || s.h < 6 * BLOCK {
            return None;
        }
        let frames: Vec<_> = (0..s.raw.len())
            .into_par_iter()
            .map(|j| sums(s, j))
            .collect();
        let add = |a: &mut Sums, b: &Sums| a.iter_mut().zip(b).for_each(|(a, b)| *a += b);
        // of group g
        let all: Vec<Sums> = (0..GROUPS * 144)
            .map(|i| {
                let mut t = [0.; M * M + 1];
                frames.iter().for_each(|f| add(&mut t, &f.0[i]));
                t
            })
            .collect();
        let seen = all.iter().map(|t| t[M * M]).sum::<f64>();
        let mut found = Self {
            off: vec![[0.; N + 1]; 144],
            colors: [Color::default(); 3],
            part: (seen / (s.raw.len() * s.w * s.h) as f64) as f32,
        };
        for k in 0..3 {
            let places: Vec<usize> = (0..144)
                .filter(|p| s.cfa.color(p % 12, p / 12) as usize == k && !s.skip[p / 12][p % 12])
                .collect();
            // without group g; GROUPS: with all
            let sum = |p: usize, g: usize| {
                let mut t = [0.; M * M + 1];
                (0..GROUPS)
                    .filter(|&i| i != g)
                    .for_each(|i| add(&mut t, &all[i * 144 + p]));
                t
            };
            if places.iter().any(|&p| sum(p, GROUPS)[M * M] < LEAST) {
                return None;
            }
            let mut t = [0.; M * M + 1];
            places.iter().for_each(|&p| add(&mut t, &sum(p, GROUPS)));
            let mean: [f64; N] = std::array::from_fn(|i| t[i + 1] / t[0]);
            let cov = |i: usize, j: usize| t[(i + 1) * M + j + 1] / t[0] - mean[i] * mean[j];
            // Main directions of the light's scatter. (A kind of light that
            // hardly varies says nothing.)
            let size: [f64; N] = std::array::from_fn(|i| {
                if cov(i, i) > 1e-5 {
                    cov(i, i).sqrt()
                } else {
                    f64::INFINITY
                }
            });
            let (v, var) = directions(std::array::from_fn(|i| {
                std::array::from_fn(|j| cov(i, j) / size[i] / size[j])
            }));
            let mut c = Color {
                usual: mean.map(|v| v as f32),
                range: std::array::from_fn(|e| {
                    let by = [f32::min, f32::max][e];
                    std::array::from_fn(|i| {
                        frames.iter().map(|f| f.1[k][e][i]).reduce(by).unwrap_or(0.)
                    })
                }),
                ways: std::array::from_fn(|i| {
                    std::array::from_fn(|j| {
                        if var[i] > 1e-3 {
                            (v[i][j] / size[j] / var[i].sqrt()) as f32
                        } else {
                            0.
                        }
                    })
                }),
                ..Default::default()
            };
            // per place, and all of them together change nothing: brightness
            // and color stay
            let solve = |g: usize| -> Option<Vec<Vec<f64>>> {
                let mut v = places
                    .iter()
                    .map(|&p| fit(&sum(p, g), &c))
                    .collect::<Option<Vec<_>>>()?;
                for i in 0..=N {
                    let mean = v.iter().map(|v| v[i]).sum::<f64>() / v.len() as f64;
                    v.iter_mut().for_each(|v| v[i] -= mean);
                }
                Some(v)
            };
            let v = solve(GROUPS)?;
            let without = (0..GROUPS).map(solve).collect::<Option<Vec<_>>>()?;
            for i in 0..=N {
                let n = places.len() as f64;
                let rms = v.iter().map(|v| v[i] * v[i]).sum::<f64>() / n;
                let error = without
                    .iter()
                    .flat_map(|u| u.iter().zip(&v).map(|(u, v)| (u[i] - v[i]).powi(2)))
                    .sum::<f64>()
                    * (GROUPS - 1) as f64
                    / GROUPS as f64
                    / n;
                // `rms` contains `error`. What isn't certain isn't used.
                let part = if rms > 2. * error {
                    1. - error / rms
                } else {
                    0.
                };
                (c.rms[i], c.error[i], c.used[i]) =
                    (rms.sqrt() as f32, error.sqrt() as f32, part as f32);
                places
                    .iter()
                    .zip(&v)
                    .for_each(|(&p, v)| found.off[p][i] = (part * v[i]) as f32);
            }
            found.colors[k] = c;
        }
        Some(found)
    }

    /// Where this light lies for the photosites of color k: 1, and standard
    /// deviations in each way.
    pub fn ways(&self, k: usize, light: Light) -> [f32; N + 1] {
        let c = &self.colors[k];
        let l: Light =
            std::array::from_fn(|i| light[i].clamp(c.range[0][i], c.range[1][i]) - c.usual[i]);
        std::array::from_fn(|i| {
            if i == 0 {
                1.
            } else {
                c.ways[i - 1].iter().zip(&l).map(|(f, l)| f * l).sum()
            }
        })
    }

    /// The part by which photosite (x, y) reads too much.
    #[inline(always)]
    pub fn off(&self, x: usize, y: usize, ways: &[f32; N + 1]) -> f32 {
        self.off[y % 12 * 12 + x % 12]
            .iter()
            .zip(ways)
            .map(|(o, w)| o * w)
            .sum::<f32>()
            .clamp(-MOST, MOST)
    }

    /// Takes the differences out of the RAW values. Clipped photosites stay
    /// clipped, others below.
    pub fn apply(&self, s: &mut Stack) {
        let maps: Vec<[Map; 3]> = (0..s.raw.len())
            .into_par_iter()
            .map(|j| Map::means(s, j, BLOCK as f64))
            .collect();
        let (w, clip, black, cfa) = (s.w, s.clip, s.black, s.cfa);
        for (j, (raw, m)) in s.raw.iter_mut().zip(&maps).enumerate() {
            raw.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
                let from = (y / BLOCK).min(m[0].h - 1) * m[0].w;
                for (n, part) in row.chunks_mut(BLOCK).enumerate() {
                    let b = from + n.min(m[0].w - 1);
                    let ways = [0, 1, 2].map(|k| self.ways(k, light(m, k, b)));
                    for (i, r) in part.iter_mut().enumerate() {
                        let x = n * BLOCK + i;
                        if *r == LEFT_OUT || *r as f32 >= clip {
                            continue;
                        }
                        let off = self.off(x, y, &ways[cfa.color(x, y) as usize]);
                        if off != 0. {
                            let black = black[y % 6][x % 6];
                            let v = black + (*r as f32 - black) / (1. + off);
                            // Rounded up or down by chance: in the shade the
                            // correction is less than one RAW unit and would
                            // get lost.
                            *r = (v + chance(x, y, j)).floor().clamp(1., clip.ceil() - 1.) as u16;
                        }
                    }
                }
            });
        }
    }

    pub fn describe(&self) -> String {
        let all = |f: &dyn Fn(&Color) -> f32| {
            [0, 1, 2]
                .map(|k| format!("{:.2}", 100. * f(&self.colors[k])))
                .join(" / ")
        };
        let ways = (1..=N)
            .map(|i| all(&|c| c.rms[i] * c.used[i]))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "places of the color pattern differ by {} % rms (R / G / B, +- {}), and with the \
             light by {ways} %; evened out (seen on {:.0} % of the photosites)",
            all(&|c| c.rms[0] * c.used[0]),
            all(&|c| c.error[0]),
            100. * self.part
        )
    }
}

/// 0 to 1, always the same for a photosite.
fn chance(x: usize, y: usize, frame: usize) -> f32 {
    let mut h = (x as u64) | (y as u64) << 16 | (frame as u64) << 32 | 1 << 60;
    h = (h ^ (h >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((h ^ (h >> 31)) >> 44) as f32 / (1 << 20) as f32
}
