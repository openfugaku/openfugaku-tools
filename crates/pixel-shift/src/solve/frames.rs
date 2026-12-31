//! The frames of one set, in memory, and the smooth maps made from them.

use crate::solve::warp::{Warp, cholesky};
use fujimod_multishot::raf::Raf;
use fujimod_multishot::source::FrameSource;
use fujimod_multishot::xtrans::XTrans;
use rayon::prelude::*;
use std::io;
use std::path::Path;

/// The green photosites of the X-T4 that record fine detail differently, by
/// their place in the active area. Found by comparing photos of the same scene;
/// most likely they are the autofocus pixels.
pub fn odd_green(x: usize, y: usize) -> bool {
    (y % 12 == 5 && x % 3 == 1) || (y % 12 == 9 && x % 3 != 2)
}

/// RAW value of a photosite that does not count (a real one is never this far
/// below black).
pub const LEFT_OUT: u16 = 0;

pub struct Stack {
    pub w: usize,
    pub h: usize,
    pub cfa: XTrans,
    pub black: [[f32; 6]; 6],
    /// RAW value (black included) from which a photosite counts as clipped.
    pub clip: f32,
    /// White level with the black level taken off: 1.0 in the DNG.
    pub range: f32,
    /// Photosites left out, by (y % 12, x % 12).
    pub skip: [[bool; 12]; 12],
    pub names: Vec<String>,
    pub raw: Vec<Vec<u16>>,
    /// Only if the exposure changed during the set (README, "Sets with a
    /// changing exposure"); None: all frames count as equally exposed.
    pub changing: Option<Changing>,
    /// Noise variance to add per color where the photos disagree
    /// (`unsteady::even_out`); None: not looked at yet.
    pub unsteady: Option<[Map; 3]>,
}

/// What differs between frames of different exposure times and ISO values,
/// besides the brightness (`Registration::gains`).
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Changing {
    /// RAW units per electron against the first frame, per frame. The photon
    /// noise's variance grows with it, that of the read noise with its square.
    pub amplification: Vec<f32>,
    /// Noise variance of flat parts of the first frame, as a part of the
    /// signal.
    pub grain: f32,
}

/// A photosite that `Stack::drop_odd` left out.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Odd {
    pub x: usize,
    pub y: usize,
    pub color: u8,
    /// How far it is off, in standard deviations and without the sign: median
    /// over the frames.
    pub z: f32,
    /// How sure it is that a wrong brightness factor and offset explain that
    /// (about standard deviations).
    pub sure: f32,
    /// Median error as a part of what it should have read.
    pub error: f32,
    /// In how many frames others saw the same place.
    pub frames: usize,
}

/// Faulty are those with at least this `sure`, and at least this `z * sure`
/// (surer ones may be off by less, or in a part of the frames only). README,
/// "Faulty photosites".
const SURE: f32 = 8.;
const OFF: f32 = 12.;
/// The nearest `MOST` photosites that looked within `NEAR` px of the same place
/// say what one should have read.
const NEAR: f64 = 1.5;
const MOST: usize = 12;
/// drop_odd works in squares of this side: the warps count as constant inside.
const CELL: usize = 192;

/// Who else saw what a photosite saw, and how to work out from them what it
/// should have read.
struct Others {
    /// Frame, way (x, y) to the other photosite, weight.
    from: Vec<(usize, i32, i32, f32)>,
    /// Error variance of the result: how much of the scene's variance, how much
    /// of the noise. And how much of the scene's variance the others show among
    /// themselves.
    scene: f32,
    noise: f32,
    shown: f32,
}

/// Noise variance of a RAW value: a * signal + b.
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct Noise {
    pub a: f32,
    pub b: f32,
}

impl Noise {
    #[inline(always)]
    pub fn var(&self, signal: f32) -> f32 {
        (self.a * signal + self.b).max(self.floor())
    }
    pub fn floor(&self) -> f32 {
        20. * self.a.max(0.05)
    }
    /// The same sensor, amplified k times as much.
    pub fn amplified(&self, k: f32) -> Self {
        Self {
            a: self.a * k,
            b: self.b * k * k,
        }
    }
}

fn median(v: impl Iterator<Item = f32>) -> f32 {
    let mut v: Vec<f32> = v.collect();
    v.sort_unstable_by(f32::total_cmp);
    (v[(v.len() - 1) / 2] + v[v.len() / 2]) / 2.
}

fn bad(m: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, m)
}

impl Stack {
    pub fn read(paths: &[impl AsRef<Path>], skip_odd: bool) -> io::Result<(Self, Raf)> {
        let rafs = paths
            .iter()
            .map(Raf::open)
            .collect::<io::Result<Vec<_>>>()?;
        let first = rafs.first().ok_or_else(|| bad("no frames".into()))?.clone();
        for r in &rafs {
            if (r.active, r.cfa(), &r.model) != (first.active, first.cfa(), &first.model) {
                return Err(bad(format!(
                    "{} has another size, layout or camera than {}",
                    r.label(),
                    first.label()
                )));
            }
        }
        let c = first.calibration().clone();
        let mut skip = [[false; 12]; 12];
        if skip_odd && first.model.contains("X-T4") {
            for (y, r) in skip.iter_mut().enumerate() {
                for (x, s) in r.iter_mut().enumerate() {
                    *s = odd_green(x, y) && first.cfa().color(x, y) == 1;
                }
            }
        }
        let raw = rafs
            .iter()
            .map(Raf::plane)
            .collect::<io::Result<Vec<_>>>()?;
        let mut s = Self {
            w: first.active.width,
            h: first.active.height,
            cfa: first.cfa(),
            black: c.black,
            clip: c.white * 0.995 - 0.5,
            range: c.white - c.black[0][0],
            skip,
            names: rafs.iter().map(Raf::label).collect(),
            raw,
            changing: None,
            unsteady: None,
        };
        let shot = |r: &Raf| (r.exposure.seconds, r.exposure.iso, r.exposure_bias);
        if rafs.iter().any(|r| shot(r) != shot(&first)) {
            // the black level wanders by a unit from photo to photo
            for (raw, r) in s.raw.iter_mut().zip(&rafs) {
                let by = (c.black[0][0] - r.calibration().black[0][0]).round() as i32;
                if by != 0 {
                    let clip = s.clip;
                    raw.par_iter_mut()
                        .filter(|v| (**v as f32) < clip)
                        .for_each(|v| *v = (*v as i32 + by).clamp(1, clip as i32 - 1) as u16);
                }
            }
            // a larger dynamic range (DR200, DR400) is less amplification at
            // the same ISO
            let told = |r: &Raf| {
                r.exposure.iso.unwrap_or(200).max(1) as f32
                    * 2f32.powf(r.exposure_bias.unwrap_or(0.) as f32)
            };
            s.exposures_differ(
                &rafs
                    .iter()
                    .map(|r| told(r) / told(&first))
                    .collect::<Vec<_>>(),
            );
        }
        Ok((s, first))
    }

    /// Finds out how the frames' noise differs. `told`: amplification against
    /// the first frame by what the camera says. Its ISO values are rounded
    /// (12800 against 10000 was 1.17, not 1.28), so the noise of flat parts
    /// decides, as long as there are enough of them and it is not far from
    /// `told`.
    pub fn exposures_differ(&mut self, told: &[f32]) {
        let grain: Vec<Option<f32>> = (0..self.raw.len())
            .into_par_iter()
            .map(|j| self.grain(j))
            .collect();
        let amplification = told.iter().zip(&grain).map(|(&t, g)| match (g, grain[0]) {
            (Some(g), Some(first)) if (0.7..1.4).contains(&(g / first / t)) => g / first,
            _ => t,
        });
        self.changing = Some(Changing {
            amplification: amplification.collect(),
            grain: grain[0].unwrap_or(1.2),
        });
    }

    /// Noise variance of the flattest parts of a frame as a part of the signal:
    /// from the diagonal differences in squares of green photosites. None: too
    /// small a picture, or too dark or blown out.
    fn grain(&self, j: usize) -> Option<f32> {
        const SIDE: usize = 48;
        let raw = &self.raw[j];
        let squares: Vec<(usize, usize)> = (0..36)
            .map(|i| (i % 6, i / 6))
            .filter(|&(x, y)| {
                [(0, 0), (1, 0), (0, 1), (1, 1)]
                    .iter()
                    .all(|d| self.cfa.color(x + d.0, y + d.1) == 1)
            })
            .collect();
        let mut parts: Vec<f32> = (0..(self.w / SIDE) * (self.h / SIDE))
            .filter_map(|b| {
                let (x0, y0) = (b % (self.w / SIDE) * SIDE, b / (self.w / SIDE) * SIDE);
                let (mut sum, mut miss, mut n) = (0f32, 0f32, 0f32);
                for y in (0..SIDE - 6).step_by(6) {
                    for x in (0..SIDE - 6).step_by(6) {
                        for &(sx, sy) in &squares {
                            let (x, y) = (x0 + x + sx, y0 + y + sy);
                            let v = [(0, 0), (1, 1), (1, 0), (0, 1)]
                                .map(|(dx, dy)| raw[(y + dy) * self.w + x + dx]);
                            if v.iter().any(|&v| v as f32 >= self.clip || v == LEFT_OUT) {
                                return None;
                            }
                            let v = v.map(|v| v as f32 - self.black[0][0]);
                            sum += v.iter().sum::<f32>() / 4.;
                            miss += (v[0] + v[1] - v[2] - v[3]).powi(2) / 4.;
                            n += 1.;
                        }
                    }
                }
                (n > 0. && sum > 30. * n).then(|| miss / sum)
            })
            .collect();
        if parts.len() < 500 {
            return None;
        }
        let at = parts.len() / 10;
        Some(*parts.select_nth_unstable_by(at, f32::total_cmp).1)
    }

    /// The noise of frame j's RAW values, where `noise` is that of the first
    /// frame.
    pub fn noise(&self, noise: Noise, j: usize) -> Noise {
        self.changing
            .as_ref()
            .map_or(noise, |c| noise.amplified(c.amplification[j]))
    }

    /// Noise variance to add for a photosite of color k that looks at (x, y),
    /// for a frame with this gain.
    #[inline(always)]
    pub fn unsteady(&self, k: usize, x: f64, y: f64, gain: f32) -> f32 {
        self.unsteady
            .as_ref()
            .map_or(0., |m| m[k].at(x, y) * gain * gain)
    }

    /// The same for its values with the gain taken out: a factor on the photon
    /// noise, whose square goes with the read noise.
    pub fn coarser(&self, j: usize, gain: f32) -> f32 {
        self.changing
            .as_ref()
            .map_or(1., |c| c.amplification[j] / gain)
    }

    /// Per block of `Map::means`: has a clipped photosite.
    pub fn blown(&self, j: usize) -> Vec<bool> {
        let (w, h) = (self.w / BLOCK, self.h / BLOCK);
        (0..w * h)
            .map(|b| {
                (0..BLOCK).any(|y| {
                    self.raw[j][(b / w * BLOCK + y) * self.w + b % w * BLOCK..][..BLOCK]
                        .iter()
                        .any(|&r| r as f32 >= self.clip)
                })
            })
            .collect()
    }

    /// Leaves out hot and dead photosites (`LEFT_OUT`): those that stand out
    /// from all of their color's neighbors in at least three quarters of the
    /// frames although the subject moved in between. Returns how many.
    pub fn drop_hot(&mut self, warps: &[Warp], noise: Noise) -> usize {
        let (w, h, frames) = (self.w, self.h, self.raw.len());
        // +1 above, -1 below all neighbors of its color up to 3 photosites away
        let side = |j: usize, x: usize, y: usize| -> i32 {
            let (raw, k, v) = (&self.raw[j], self.cfa.color(x, y), self.raw[j][y * w + x]);
            let (mut lo, mut hi) = (u16::MAX, 0);
            for ny in y.saturating_sub(3)..(y + 4).min(h) {
                for nx in x.saturating_sub(3)..(x + 4).min(w) {
                    if (nx, ny) != (x, y) && self.cfa.color(nx, ny) == k {
                        let n = raw[ny * w + nx];
                        (lo, hi) = (lo.min(n), hi.max(n));
                        if lo <= v && v <= hi {
                            return 0;
                        }
                    }
                }
            }
            let near = if v > hi { hi } else { lo } as f32;
            let noise = self.noise(noise, j);
            if (v as f32 - near).abs() < 5. * noise.var(near - self.black[y % 6][x % 6]).sqrt() {
                0
            } else if v > hi {
                1
            } else {
                -1
            }
        };
        let hot: Vec<usize> = (0..h)
            .into_par_iter()
            .flat_map_iter(|y| {
                let side = &side;
                (0..w)
                    .filter(move |&x| {
                        // two of the first frames decide quickly for nearly all
                        // photosites
                        if side(0, x, y) == 0
                            && side(1, x, y) == 0
                            && (frames < 8 || side(2, x, y) == 0)
                        {
                            return false;
                        }
                        let all: Vec<i32> = (0..frames).map(|j| side(j, x, y)).collect();
                        [1, -1].iter().any(|s| {
                            let on: Vec<(f64, f64)> = all
                                .iter()
                                .zip(warps)
                                .filter(|(a, _)| *a == s)
                                .map(|(_, m)| m.at(x as f64, y as f64))
                                .collect();
                            let far = |f: &dyn Fn(&(f64, f64)) -> f64| {
                                on.iter().map(f).fold(f64::MIN, f64::max)
                                    - on.iter().map(f).fold(f64::MAX, f64::min)
                            };
                            on.len() >= 3
                                && 4 * on.len() >= 3 * frames
                                && far(&|d| d.0).max(far(&|d| d.1)) > 1.5
                        })
                    })
                    .map(move |x| y * w + x)
            })
            .collect();
        for raw in &mut self.raw {
            hot.iter().for_each(|&i| raw[i] = LEFT_OUT);
        }
        hot.len()
    }

    /// All photosites that looked near the place of one of frame i, from the
    /// nearest on: frame, way (x, y) to it, how far from the place (x, y) it
    /// looked.
    fn ways(shifts: &[(f64, f64)], i: usize) -> Vec<(usize, i32, i32, f64, f64)> {
        let mut ways = vec![];
        for (j, d) in shifts.iter().enumerate() {
            let (dx, dy) = (d.0 - shifts[i].0, d.1 - shifts[i].1);
            for oy in (dy - NEAR).ceil() as i32..=(dy + NEAR).floor() as i32 {
                for ox in (dx - NEAR).ceil() as i32..=(dx + NEAR).floor() as i32 {
                    let (ex, ey) = (ox as f64 - dx, oy as f64 - dy);
                    // never the photosite itself: it is as wrong in the other
                    // frames
                    if (ox, oy) != (0, 0) && ex.hypot(ey) < NEAR {
                        ways.push((j, ox, oy, ex, ey));
                    }
                }
            }
        }
        ways.sort_by(|a, b| a.3.hypot(a.4).total_cmp(&b.3.hypot(b.4)));
        ways
    }

    /// For a photosite at (x, y) in the pattern: `ways` of its color with their
    /// weights, `without` the one at this way. The weights are those of
    /// kriging: they suit a scene best whose values are alike over about a
    /// photosite. None: too few.
    fn others(
        &self,
        ways: &[(usize, i32, i32, f64, f64)],
        x: usize,
        y: usize,
        without: (i32, i32),
    ) -> Option<Others> {
        // how alike the scene is over a distance (Matern 3/2, 1.5 px), and a
        // photosite's noise against the scene's variance
        let alike = |d: f64| (1. + 3f64.sqrt() * d / 1.5) * (-3f64.sqrt() * d / 1.5).exp();
        let grain = 0.03;
        let at = |p: usize, o: i32| (p as i32 + o).rem_euclid(12) as usize;
        let counts = |w: &&(usize, i32, i32, f64, f64)| {
            let (x2, y2) = (at(x, w.1), at(y, w.2));
            self.cfa.color(x2, y2) == self.cfa.color(x, y)
                && !self.skip[y2][x2]
                && (w.1, w.2) != without
        };
        let w: Vec<_> = if self.skip[y % 12][x % 12] {
            vec![]
        } else {
            ways.iter().filter(counts).take(MOST).copied().collect()
        };
        let mut sites: Vec<_> = w.iter().map(|w| (w.1, w.2)).collect();
        sites.sort_unstable();
        sites.dedup();
        // one or two others could be faulty themselves
        if sites.len() < 3 {
            return None;
        }
        let n = w.len();
        let to: Vec<f64> = w.iter().map(|w| alike(w.3.hypot(w.4))).collect();
        let among: Vec<f64> = (0..n * n)
            .map(|q| alike((w[q / n].3 - w[q % n].3).hypot(w[q / n].4 - w[q % n].4)))
            .collect();
        let m: Vec<f64> = among
            .iter()
            .enumerate()
            .map(|(q, a)| if q / n == q % n { a + grain } else { *a })
            .collect();
        let (u, v) = (cholesky(n, &m, &to)?, cholesky(n, &m, &vec![1.; n])?);
        // the weights add up to 1
        let t = (1. - u.iter().sum::<f64>()) / v.iter().sum::<f64>();
        let c: Vec<f64> = u.iter().zip(&v).map(|(u, v)| u + t * v).collect();
        let scene = 1.
            + (0..n * n)
                .map(|q| c[q / n] * c[q % n] * among[q])
                .sum::<f64>()
            - 2. * c.iter().zip(&to).map(|(c, t)| c * t).sum::<f64>();
        Some(Others {
            from: w
                .iter()
                .zip(&c)
                .map(|(w, c)| (w.0, w.1, w.2, *c as f32))
                .collect(),
            scene: scene as f32,
            noise: c.iter().map(|c| c * c).sum::<f64>() as f32,
            shown: (among.iter().map(|a| 1. - a).sum::<f64>() / (n * (n - 1)) as f64) as f32,
        })
    }

    /// Where the frames look around photosite (x, y), rounded to a square of
    /// `CELL`.
    fn shifts(&self, warps: &[Warp], x: usize, y: usize) -> Vec<(f64, f64)> {
        let mid = |p: usize, n: usize| (p / CELL * CELL + CELL / 2).min(n) as f64;
        warps
            .iter()
            .map(|m| m.at(mid(x, self.w), mid(y, self.h)))
            .collect()
    }

    /// What photosite (x, y) of frame i should have read, and the variance of
    /// its difference from that. None: too few others saw the same place.
    fn should_be(
        &self,
        o: &Others,
        gains: &[[f32; 3]],
        noise: Noise,
        i: usize,
        x: usize,
        y: usize,
        look: (f64, f64),
    ) -> Option<(f32, f32)> {
        let k = self.cfa.color(x, y) as usize;
        let (mut sum, mut weight, mut n, mut s1, mut s2) = (0f32, 0f32, 0f32, 0f32, 0f32);
        for &(j, ox, oy, c) in &o.from {
            // (a negative one becomes huge)
            let (nx, ny) = ((x as i32 + ox) as usize, (y as i32 + oy) as usize);
            if nx >= self.w || ny >= self.h {
                continue;
            }
            let r = self.raw[j][ny * self.w + nx];
            if r as f32 >= self.clip {
                return None;
            }
            if r != LEFT_OUT {
                let v = (r as f32 - self.black[ny % 6][nx % 6]) * gains[i][k] / gains[j][k];
                (sum, weight, n, s1, s2) = (sum + c * v, weight + c, n + 1., s1 + v, s2 + v * v);
            }
        }
        if weight < 0.7 || n < 4. {
            return None;
        }
        let v = sum / weight;
        let mine = self.noise(noise, i);
        let own = mine.var(v);
        // the others' noise, if it differs from this one's
        let theirs = if self.changing.is_none() {
            o.noise
        } else {
            let part = |&(j, _, _, c): &(usize, i32, i32, f32)| {
                let g = gains[i][k] / gains[j][k];
                c * c * self.noise(noise, j).var(v / g) * g * g / own
            };
            o.from.iter().map(part).sum()
        };
        // a sharp scene is hard to foretell; and good photosites differ by
        // about 1 % too
        let scene = ((s2 - s1 * s1 / n) / (n - 1.) - own).max(0.) / o.shown;
        Some((
            v,
            own * (1. + theirs)
                + self.unsteady(k, look.0, look.1, gains[i][k])
                + scene * (o.scene + (1. - weight).abs())
                + (0.01 * v).powi(2),
        ))
    }

    /// Photosite (x, y) against all others that saw the same places. A fault is
    /// a wrong brightness factor and offset: that has to explain its errors, so
    /// scattered ones at fine detail don't count. None: too few frames can
    /// tell. (A plainly good one gets a `sure` of 0.)
    fn judge<'a>(
        &self,
        others: impl Fn(usize) -> &'a Option<Others>,
        shifts: &[(f64, f64)],
        gains: &[[f32; 3]],
        noise: Noise,
        x: usize,
        y: usize,
    ) -> Option<Odd> {
        let frames = self.raw.len();
        // (error, its variance, what it should be)
        let mut e: Vec<[f32; 3]> = Vec::new();
        let result = |z, sure, error, frames| {
            Some(Odd {
                x,
                y,
                color: self.cfa.color(x, y),
                z,
                sure,
                error,
                frames,
            })
        };
        for n in 0..frames {
            // not in the order they were taken: the first few should be far
            // apart
            let i = if frames.is_multiple_of(7) {
                n
            } else {
                n * 7 % frames
            };
            let r = self.raw[i][y * self.w + x];
            if r == LEFT_OUT {
                return None;
            }
            if let Some((p, var)) = others(i).as_ref().and_then(|o| {
                self.should_be(
                    o,
                    gains,
                    noise,
                    i,
                    x,
                    y,
                    (x as f64 - shifts[i].0, y as f64 - shifts[i].1),
                )
            }) {
                let v = r as f32 - self.black[y % 6][x % 6] - p;
                e.push([v, var, p]);
                // five frames decide for most photosites
                if e.len() == 5 && e.iter().map(|e| e[0] * e[0] / e[1]).sum::<f32>() < 7. {
                    return result(0., 0., 0., 5);
                }
            }
        }
        if e.len() < (3 * frames / 10).max(5) {
            return None;
        }
        // weighted least squares: error = off + gain * what it should be
        // (hardly held at 0, for the case that all are equally bright)
        let mut t = [1e-6f32, 0., 1., 0., 0., 0.];
        for [v, var, p] in &e {
            let w = 1. / var;
            t = [
                t[0] + w,
                t[1] + w * p,
                t[2] + w * p * p,
                t[3] + w * v,
                t[4] + w * v * p,
                t[5] + w * v * v,
            ];
        }
        let det = t[0] * t[2] - t[1] * t[1];
        let (off, gain) = (
            (t[2] * t[3] - t[1] * t[4]) / det,
            (t[0] * t[4] - t[1] * t[3]) / det,
        );
        let explained = (off * t[3] + gain * t[4]).clamp(0., t[5]);
        let sure = (explained / ((t[5] - explained) / (e.len() - 2) as f32).max(1.)).sqrt();
        let z = median(e.iter().map(|e| e[0].abs() / e[1].sqrt()));
        let error = median(e.iter().map(|e| e[0] / e[2].max(10.)));
        result(z, sure, error, e.len())
    }

    /// Leaves out photosites that read something else than others of their
    /// color which saw the same place in other frames: weak, squeezed or
    /// leaking ones that `drop_hot` can't tell from detail. Needs the finished
    /// registration.
    pub fn drop_odd(&mut self, warps: &[Warp], gains: &[[f32; 3]], noise: Noise) -> Vec<Odd> {
        let (w, h, frames) = (self.w, self.h, self.raw.len());
        let cells = w.div_ceil(CELL);
        let mut found: Vec<Odd> = (0..cells * h.div_ceil(CELL))
            .into_par_iter()
            .flat_map_iter(|c| {
                let (x0, y0) = (c % cells * CELL, c / cells * CELL);
                let shifts = self.shifts(warps, x0, y0);
                let ways: Vec<_> = (0..frames).map(|i| Self::ways(&shifts, i)).collect();
                // by the place in the pattern
                let others: Vec<Vec<_>> = (0..144)
                    .map(|p| {
                        ways.iter()
                            .map(|w| self.others(w, p % 12, p / 12, (0, 0)))
                            .collect()
                    })
                    .collect();
                let mut out = vec![];
                for y in y0..(y0 + CELL).min(h) {
                    for x in x0..(x0 + CELL).min(w) {
                        let o = &others[y % 12 * 12 + x % 12];
                        if let Some(odd) = self
                            .judge(|i| &o[i], &shifts, gains, noise, x, y)
                            .filter(|o| o.sure >= SURE && o.z * o.sure >= OFF)
                        {
                            // It may only look faulty because of one next to
                            // it, most likely one of the five that count most.
                            let mut say: Vec<((i32, i32), f32)> = vec![];
                            for f in o.iter().flatten().flat_map(|o| &o.from) {
                                match say.iter_mut().find(|s| s.0 == (f.1, f.2)) {
                                    Some(s) => s.1 += f.3.abs(),
                                    None => say.push(((f.1, f.2), f.3.abs())),
                                }
                            }
                            say.sort_by(|a, b| b.1.total_cmp(&a.1));
                            // (x, y) judged without the one at way d
                            let alone = |x: usize, y: usize, d: (i32, i32)| {
                                let o: Vec<_> =
                                    ways.iter().map(|w| self.others(w, x, y, d)).collect();
                                self.judge(|i| &o[i], &shifts, gains, noise, x, y)
                            };
                            // Fine without that one, while that one stays wrong
                            // without this one? Then that one is to blame (in 8
                            // of 10 cases other sets agree; with both fine it
                            // is this one).
                            let other = say.iter().take(5).filter_map(|&((dx, dy), _)| {
                                let left = alone(x, y, (dx, dy)).filter(|o| o.sure < SURE)?.sure;
                                let (x, y) = ((x as i32 + dx) as usize, (y as i32 + dy) as usize);
                                let o = if x < w && y < h {
                                    alone(x, y, (-dx, -dy))
                                } else {
                                    None
                                };
                                o.filter(|o| o.sure >= SURE / 2. && o.sure > 2. * left)
                                    .map(|o| (o.sure - left, o))
                            });
                            let other = other.max_by(|a, b| a.0.total_cmp(&b.0)).map(|o| o.1);
                            out.push(other.unwrap_or(odd));
                        }
                    }
                }
                out
            })
            .collect();
        // the same one can be to blame for several
        found.sort_by(|a, b| (a.y, a.x).cmp(&(b.y, b.x)).then(b.sure.total_cmp(&a.sure)));
        found.dedup_by_key(|o| (o.x, o.y));
        for raw in &mut self.raw {
            found.iter().for_each(|o| raw[o.y * w + o.x] = LEFT_OUT);
        }
        found
    }

    /// Columns (mod 12) of color k that count in row y.
    pub fn columns(&self, k: usize, y: usize) -> ([usize; 12], usize) {
        let (mut c, mut n) = ([0; 12], 0);
        for x in 0..12 {
            if self.cfa.color(x, y) as usize == k && !self.skip[y % 12][x] {
                c[n] = x;
                n += 1;
            }
        }
        (c, n)
    }

    /// Share of all photosites that are used for color k.
    pub fn density(&self, k: usize) -> f32 {
        (0..12).map(|y| self.columns(k, y).1).sum::<usize>() as f32 / 144.
    }
}

/// A smooth map over the frame, one value per 6 x 6 block of photosites.
#[derive(Clone)]
pub struct Map {
    pub w: usize,
    pub h: usize,
    pub v: Vec<f32>,
}

pub const BLOCK: usize = 6;

impl Map {
    /// Mean RAW value of each color per block (black taken off), blurred with a
    /// Gaussian of `sigma` photosites.
    pub fn means(s: &Stack, frame: usize, sigma: f64) -> [Map; 3] {
        let (w, h) = (s.w / BLOCK, s.h / BLOCK);
        let mut out = [0, 1, 2].map(|_| Map {
            w,
            h,
            v: vec![0.; w * h],
        });
        for by in 0..h {
            let mut sum = vec![[[0f32; 3]; 2]; w];
            for y in by * BLOCK..(by + 1) * BLOCK {
                let row = &s.raw[frame][y * s.w..][..w * BLOCK];
                for (x, &r) in row.iter().enumerate() {
                    if r != LEFT_OUT {
                        let k = s.cfa.color(x, y) as usize;
                        sum[x / BLOCK][0][k] += r as f32 - s.black[y % 6][x % 6];
                        sum[x / BLOCK][1][k] += 1.;
                    }
                }
            }
            for k in 0..3 {
                for (o, m) in out[k].v[by * w..][..w].iter_mut().zip(&sum) {
                    *o = m[0][k] / m[1][k].max(1.);
                }
            }
        }
        for m in &mut out {
            m.blur(sigma / BLOCK as f64);
        }
        out
    }

    /// Fine contrast around each place against the frame's average (1 = as
    /// usual): how much neighboring green photosites differ beyond their noise,
    /// over the brightness `green`, on a Gaussian of 24 photosites, mean of all
    /// frames. The noise is taken from the flattest percent of the frame; it
    /// comes back too (as a part of the signal; that of the first frame).
    pub fn fine(s: &Stack, warps: &[Warp], gains: &[[f32; 3]], green: &Map) -> (Map, f32) {
        let (w, h) = (s.w / BLOCK, s.h / BLOCK);
        // 2 x 2 squares of green photosites that count, by the place of their
        // first one (mod 12)
        let ok = |x: usize, y: usize| s.cfa.color(x, y) == 1 && !s.skip[y % 12][x % 12];
        let squares: Vec<(usize, usize)> = (0..144)
            .map(|i| (i % 12, i / 12))
            .filter(|&(x, y)| ok(x, y) && ok(x + 1, y) && ok(x, y + 1) && ok(x + 1, y + 1))
            .collect();
        // per frame: all differences, the diagonal one alone (little but
        // noise), how many
        let per: Vec<[Vec<f32>; 3]> = (0..s.raw.len())
            .into_par_iter()
            .map(|j| {
                let [mut sum, mut cross, mut count] = [0; 3].map(|_| vec![0f32; w * h]);
                // squares of values, at the brightness of the first frame
                let less = if s.changing.is_some() {
                    1. / gains[j][1].powi(2)
                } else {
                    1.
                };
                for by in (0..s.h.saturating_sub(12)).step_by(12) {
                    for bx in (0..s.w.saturating_sub(12)).step_by(12) {
                        for &(x, y) in &squares {
                            let (x, y) = (bx + x, by + y);
                            let raw = |x: usize, y: usize| s.raw[j][y * s.w + x] as f32;
                            let (a, b, c, d) =
                                (raw(x, y), raw(x + 1, y), raw(x, y + 1), raw(x + 1, y + 1));
                            if a.max(b).max(c).max(d) >= s.clip
                                || a.min(b).min(c).min(d) == LEFT_OUT as f32
                            {
                                continue;
                            }
                            // each of the three has the noise of one photosite
                            let q = less * (a + d - b - c).powi(2) / 4.;
                            let e = less * ((a + c - b - d).powi(2) + (a + b - c - d).powi(2))
                                / 12.
                                + q / 3.;
                            let (dx, dy) = warps[j].at(x as f64, y as f64);
                            let at = |p: usize, d: f64, n: usize| {
                                (((p as f64 - d) / BLOCK as f64).max(0.) as usize).min(n - 1)
                            };
                            let i = at(y, dy, h) * w + at(x, dx, w);
                            sum[i] += e;
                            cross[i] += q;
                            count[i] += 1.;
                        }
                    }
                }
                [sum, cross, count]
            })
            .collect();
        let [sum, cross, count] = [0, 1, 2].map(|i| {
            let mut t = vec![0f32; w * h];
            per.iter()
                .for_each(|p| t.iter_mut().zip(&p[i]).for_each(|(a, b)| *a += b));
            gaussian(&t, w, h, 24. / BLOCK as f64)
        });
        // against the signal; blown-out places have nothing of their own and
        // get the average
        let part = |s: &[f32]| -> Vec<f32> {
            s.iter()
                .zip(&count)
                .zip(&green.v)
                .map(|((s, n), g)| {
                    if *n > 0.02 {
                        s / n / g.max(10.)
                    } else {
                        f32::NAN
                    }
                })
                .collect()
        };
        let r = part(&sum);
        let mut flat: Vec<f32> = part(&cross).into_iter().filter(|r| !r.is_nan()).collect();
        flat.sort_by(f32::total_cmp);
        let noise = flat.get(flat.len() / 100).copied().unwrap_or(1.);
        // contrast^2
        let c: Vec<f32> = r
            .iter()
            .zip(&green.v)
            .map(|(r, g)| (r - noise) / g.max(10.))
            .collect();
        // the average in the logarithm, over places with some contrast
        let mut some: Vec<f32> = c.iter().copied().filter(|v| *v > 0.).collect();
        some.sort_by(f32::total_cmp);
        let mid = some.get(some.len() / 2).copied().unwrap_or(1.);
        let v = c
            .iter()
            .map(|v| {
                if v.is_nan() {
                    1.
                } else {
                    (v.max(0.) / mid).sqrt().clamp(0.1, 10.)
                }
            })
            .collect();
        // the frames' mean noise, back to that of the first
        let mean = (0..s.raw.len())
            .map(|j| s.coarser(j, gains[j][1]))
            .sum::<f32>()
            / s.raw.len() as f32;
        (Map { w, h, v }, noise / mean)
    }

    pub fn blur(&mut self, sigma: f64) {
        self.v = gaussian(&self.v, self.w, self.h, sigma);
    }

    pub fn mean(&self) -> f32 {
        (self.v.iter().map(|&v| v as f64).sum::<f64>() / self.v.len() as f64) as f32
    }

    /// Value at a place in photosites (bilinear, the border value outside).
    pub fn at(&self, x: f64, y: f64) -> f32 {
        let f = |p: f64, n: usize| {
            let p = ((p + 0.5) / BLOCK as f64 - 0.5).clamp(0., (n - 1) as f64);
            let i = (p as usize).min(n.saturating_sub(2));
            (i, (p - i as f64) as f32)
        };
        let ((i, a), (j, b)) = (f(x, self.w), f(y, self.h));
        let g = |i: usize, j: usize| self.v[j.min(self.h - 1) * self.w + i.min(self.w - 1)];
        (g(i, j) * (1. - a) + g(i + 1, j) * a) * (1. - b)
            + (g(i, j + 1) * (1. - a) + g(i + 1, j + 1) * a) * b
    }
}

/// Separable Gaussian, mirrored at the borders.
pub fn gaussian(v: &[f32], w: usize, h: usize, sigma: f64) -> Vec<f32> {
    if sigma <= 0. {
        return v.to_vec();
    }
    let r = (3. * sigma).ceil() as isize;
    let mut k: Vec<f32> = (-r..=r)
        .map(|i| (-0.5 * (i as f64 / sigma).powi(2)).exp() as f32)
        .collect();
    let s: f32 = k.iter().sum();
    k.iter_mut().for_each(|x| *x /= s);
    let mirror = |i: isize, n: usize| {
        let p = 2 * n as isize;
        let m = i.rem_euclid(p);
        (if m < n as isize { m } else { p - 1 - m }) as usize
    };
    let mut t = vec![0f32; v.len()];
    for y in 0..h {
        for x in 0..w {
            t[y * w + x] = k
                .iter()
                .enumerate()
                .map(|(i, c)| c * v[y * w + mirror(x as isize + i as isize - r, w)])
                .sum();
        }
    }
    let mut out = vec![0f32; v.len()];
    for y in 0..h {
        for (i, c) in k.iter().enumerate() {
            let src = &t[mirror(y as isize + i as isize - r, h) * w..][..w];
            for (o, s) in out[y * w..][..w].iter_mut().zip(src) {
                *o += c * s;
            }
        }
    }
    out
}
