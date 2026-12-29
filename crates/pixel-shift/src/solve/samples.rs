//! Photosites of one color that fall into one tile, and the two operators built
//! on them: reading the picture at their places (cubic convolution, 16
//! neighbors) and the transpose.

use crate::solve::frames::{LEFT_OUT, Map, Noise, Stack};
use crate::solve::fringes::Fringes;
use crate::solve::warp::{Warp, cubic};

/// Positions inside a picture sample are rounded to 1 / STEPS.
const STEPS: usize = 1024;

/// Cubic convolution weights (a = -0.5) and their derivatives for a position
/// with fraction t.
fn keys(t: f64) -> ([f32; 4], [f32; 4]) {
    let (t2, t3) = (t * t, t * t * t);
    (
        [
            -0.5 * t3 + t2 - 0.5 * t,
            1.5 * t3 - 2.5 * t2 + 1.,
            -1.5 * t3 + 2. * t2 + 0.5 * t,
            0.5 * t3 - 0.5 * t2,
        ]
        .map(|v| v as f32),
        [
            -1.5 * t2 + 2. * t - 0.5,
            4.5 * t2 - 5. * t,
            -4.5 * t2 + 4. * t + 0.5,
            1.5 * t2 - t,
        ]
        .map(|v| v as f32),
    )
}

pub struct Table {
    w: Vec<[f32; 4]>,
    d: Vec<[f32; 4]>,
}

impl Default for Table {
    fn default() -> Self {
        let (w, d) = (0..=STEPS).map(|i| keys(i as f64 / STEPS as f64)).unzip();
        Self { w, d }
    }
}

impl Table {
    /// Value and slopes (per sample) of an n x n picture at (x, y), in samples;
    /// None near its border.
    pub fn slope(&self, p: &[f32], n: usize, x: f64, y: f64) -> Option<[f32; 3]> {
        if !(x >= 1. && y >= 1. && x < (n - 3) as f64 && y < (n - 3) as f64) || p.len() < n * n {
            return None;
        }
        let (ix, iy) = (x as usize, y as usize);
        let (fx, fy) = (
            ((x - ix as f64) * STEPS as f64).round() as usize,
            ((y - iy as f64) * STEPS as f64).round() as usize,
        );
        // SAFETY: the 16 neighbors start at (ix - 1, iy - 1) and end at (ix +
        // 2, iy + 2), inside the picture as checked above
        unsafe {
            let q = p.as_ptr().add((iy - 1) * n + ix - 1);
            Some([
                gather(q, n, &self.w[fx], &self.w[fy]),
                gather(q, n, &self.d[fx], &self.w[fy]),
                gather(q, n, &self.w[fx], &self.d[fy]),
            ])
        }
    }
}

/// Which photosites to take: about 5 % of them (fixed by place and frame) can
/// be held back to test the picture.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    All,
    Fit,
    Held,
}

/// True for the photosites that are held back.
pub fn held(x: usize, y: usize, frame: usize) -> bool {
    let mut h = (x as u64) | (y as u64) << 16 | (frame as u64) << 32;
    h = (h ^ (h >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    (h ^ (h >> 31)).is_multiple_of(20)
}

/// A tile: n x n picture samples whose first one is sample (ox, oy) of the
/// whole picture.
#[derive(Clone, Copy, Debug)]
pub struct Tile {
    pub n: usize,
    pub ox: i64,
    pub oy: i64,
    pub scale: f64,
}

impl Tile {
    /// Place of picture sample i (whole picture) in photosites of the reference
    /// frame.
    pub fn site(&self, i: f64) -> f64 {
        (i + 0.5) / self.scale - 0.5
    }
}

/// Samples left empty at the border of a tile, so that nothing reaches around
/// the periodic edge.
pub const GAP: usize = 6;

#[derive(Default, Clone)]
pub struct Samples {
    /// Index of the upper left of the 16 neighbors.
    pub at: Vec<u32>,
    pub frac: Vec<[u16; 2]>,
    /// Weight and value; see `scale_by`.
    pub w: Vec<f32>,
    pub v: Vec<f32>,
    /// Photosite and frame (only filled on request).
    pub site: Vec<[u16; 3]>,
    /// Where each frame's samples start.
    pub first: Vec<usize>,
    /// Clipped photosites of a set with a changing exposure: true if the
    /// picture above their value is no more than a clipped one of the first
    /// frame would allow, so they may hold it there (`solve::share`). Empty:
    /// all of them.
    pub hold: Vec<bool>,
}

pub struct Gather<'a> {
    pub stack: &'a Stack,
    pub warps: &'a [Warp],
    /// Per frame and color.
    pub gains: &'a [[f32; 3]],
    /// That of the first frame's RAW values.
    pub noise: Noise,
    /// Color fringes of the lens to take out; None: red and blue look where
    /// green looks.
    pub fringes: Option<&'a Fringes>,
}

impl Samples {
    pub fn len(&self) -> usize {
        self.at.len()
    }
    pub fn is_empty(&self) -> bool {
        self.at.is_empty()
    }
    pub(crate) fn push(&mut self, at: u32, frac: [u16; 2], w: f32, v: f32) {
        self.at.push(at);
        self.frac.push(frac);
        self.w.push(w);
        self.v.push(v);
    }
    pub fn append(&mut self, o: &Samples) {
        self.at.extend(&o.at);
        self.frac.extend(&o.frac);
        self.w.extend(&o.w);
        self.v.extend(&o.v);
    }
    pub fn clear(&mut self) {
        self.at.clear();
        self.frac.clear();
        self.w.clear();
        self.v.clear();
        self.site.clear();
        self.first.clear();
        self.hold.clear();
    }

    /// Collects color k's photosites: value = RAW value / gain, weight = gain^2
    /// / noise variance. Clipped ones go to `clipped` (their value is the white
    /// level): what they saw was at least that bright.
    #[allow(clippy::too_many_arguments)]
    pub fn collect(
        &mut self,
        g: &Gather,
        t: &Tile,
        k: usize,
        pick: Pick,
        sites: bool,
        clipped: &mut Samples,
    ) {
        let s = g.stack;
        self.clear();
        clipped.clear();
        let (lo, hi) = (GAP as f64 + 1., (t.n - GAP - 3) as f64);
        let (x0, x1) = (t.site(t.ox as f64), t.site((t.ox + t.n as i64) as f64));
        let (y0, y1) = (t.site(t.oy as f64), t.site((t.oy + t.n as i64) as f64));
        for (j, (raw, warp)) in s.raw.iter().zip(g.warps).enumerate() {
            self.first.push(self.len());
            let gain = g.gains[j][k];
            let noise = s.noise(g.noise, j);
            let law = g.fringes.filter(|f| !f.law[k].is_zero());
            let (mx, my) = ((x0 + x1) / 2., (y0 + y1) / 2.);
            let (dx, dy) = warp.at(mx, my);
            let (sx, sy) = law.map_or((0., 0.), |f| f.shift(k, mx, my));
            let (dx, dy) = (dx + sx, dy + sy);
            let range = |a: f64, b: f64, d: f64, n: usize| {
                (
                    (a + d - 3.).max(0.) as usize,
                    ((b + d + 3.).max(0.) as usize).min(n),
                )
            };
            let ((xa, xb), (ya, yb)) = (range(x0, x1, dx, s.w), range(y0, y1, dy, s.h));
            for y in ya..yb {
                let (cols, n) = s.columns(k, y);
                let row = warp.row(y as f64);
                let black = &s.black[y % 6];
                for base in (xa / 12 * 12..xb).step_by(12) {
                    for &c in &cols[..n] {
                        let x = base + c;
                        if x < xa || x >= xb {
                            continue;
                        }
                        // where green would have recorded what this photosite
                        // saw, then where that lies in the reference frame
                        let (ux, uy) = match law {
                            None => {
                                let a = (x as f64 - warp.cx) / warp.half;
                                (x as f64 - cubic(&row[0], a), y as f64 - cubic(&row[1], a))
                            }
                            Some(f) => {
                                let (sx, sy) = f.shift(k, x as f64, y as f64);
                                let (qx, qy) = (x as f64 - sx, y as f64 - sy);
                                let (dx, dy) = warp.at(qx, qy);
                                (qx - dx, qy - dy)
                            }
                        };
                        let px = (ux + 0.5) * t.scale - 0.5 - t.ox as f64;
                        let py = (uy + 0.5) * t.scale - 0.5 - t.oy as f64;
                        if !(px >= lo && px < hi && py >= lo && py < hi)
                            || (pick != Pick::All && held(x, y, j) != (pick == Pick::Held))
                        {
                            continue;
                        }
                        let (ix, iy) = (px as usize, py as usize);
                        let at = ((iy - 1) * t.n + ix - 1) as u32;
                        let frac = [
                            ((px - ix as f64) * STEPS as f64).round() as u16,
                            ((py - iy as f64) * STEPS as f64).round() as u16,
                        ];
                        let r = raw[y * s.w + x];
                        if r == LEFT_OUT {
                            continue;
                        }
                        let r = r as f32;
                        // clipped: at least the white level
                        let v = if r >= s.clip {
                            s.range
                        } else {
                            r - black[x % 6]
                        };
                        let to = if r >= s.clip {
                            &mut *clipped
                        } else {
                            &mut *self
                        };
                        // The weight comes from the photosite's own noisy
                        // value, so those that came out dark by chance count
                        // more, and the picture would end up too dark by var *
                        // |weight'| / weight = noise.a. Added to the value,
                        // that cancels.
                        let (var, more) = (noise.var(v), s.unsteady(k, ux, uy, gain));
                        let up = if r < s.clip && var > noise.floor() {
                            noise.a * var / (var + more)
                        } else {
                            0.
                        };
                        to.push(at, frac, gain * gain / (var + more), (v + up) / gain);
                        if s.changing.is_some() && r >= s.clip {
                            clipped.hold.push(gain < 1.02);
                        }
                        if sites && r < s.clip {
                            self.site.push([x as u16, y as u16, j as u16]);
                        }
                    }
                }
            }
        }
        self.first.push(self.len());
    }

    /// Changes to a picture that is solved in units of the map `m` (one value
    /// per picture sample): value / m, weight * m^2.
    pub fn scale_by(&mut self, tab: &Table, n: usize, m: &[f32]) {
        let mut u = vec![0.; self.len()];
        self.read(tab, n, m, &mut u);
        for ((w, v), u) in self.w.iter_mut().zip(&mut self.v).zip(&u) {
            *w *= u * u;
            *v /= u;
        }
    }

    /// The picture's values at the photosites.
    pub fn read(&self, tab: &Table, n: usize, p: &[f32], out: &mut [f32]) {
        self.check(n, p);
        for ((o, &at), f) in out.iter_mut().zip(&self.at).zip(&self.frac) {
            // SAFETY: `check` made sure that all 16 neighbors lie inside p
            *o = unsafe {
                gather(
                    p.as_ptr().add(at as usize),
                    n,
                    &tab.w[f[0] as usize],
                    &tab.w[f[1] as usize],
                )
            };
        }
    }

    /// Values and slopes (per picture sample) at sample i.
    #[inline]
    pub fn slope(&self, tab: &Table, n: usize, p: &[f32], i: usize) -> [f32; 3] {
        let (at, [fx, fy]) = (self.at[i] as usize, self.frac[i]);
        assert!(at + 3 * n + 4 <= p.len());
        let (fx, fy) = (fx as usize, fy as usize);
        // SAFETY: checked just above
        unsafe {
            let q = p.as_ptr().add(at);
            [
                gather(q, n, &tab.w[fx], &tab.w[fy]),
                gather(q, n, &tab.d[fx], &tab.w[fy]),
                gather(q, n, &tab.w[fx], &tab.d[fy]),
            ]
        }
    }

    /// Adds the transpose applied to `u` to `out`.
    pub fn spread(&self, tab: &Table, n: usize, u: &[f32], out: &mut [f32]) {
        self.check(n, out);
        for ((&u, &at), f) in u.iter().zip(&self.at).zip(&self.frac) {
            // SAFETY: as in `read`
            unsafe {
                scatter(
                    out.as_mut_ptr().add(at as usize),
                    n,
                    &tab.w[f[0] as usize],
                    &tab.w[f[1] as usize],
                    u,
                )
            };
        }
    }

    /// out = transpose(w * read(p)).
    pub fn normal(&self, tab: &Table, n: usize, p: &[f32], out: &mut [f32]) {
        out.fill(0.);
        self.check(n, p);
        self.check(n, out);
        assert!(self.w.len() == self.at.len() && self.frac.len() == self.at.len());
        for ((&w, &at), f) in self.w.iter().zip(&self.at).zip(&self.frac) {
            let (wx, wy) = (&tab.w[f[0] as usize], &tab.w[f[1] as usize]);
            // SAFETY: as in `read`
            unsafe {
                let t = gather(p.as_ptr().add(at as usize), n, wx, wy);
                scatter(out.as_mut_ptr().add(at as usize), n, wx, wy, t * w);
            }
        }
    }

    fn check(&self, n: usize, p: &[f32]) {
        let max = self.at.iter().copied().max().unwrap_or(0) as usize;
        assert!(p.len() == n * n && (self.is_empty() || max + 3 * n + 4 <= p.len()));
    }
}

/// Smooth map `m` at every picture sample of a tile.
pub fn map_on_tile(m: &Map, t: &Tile, out: &mut [f32]) {
    // every 4th sample exactly, straight lines between them (the map itself
    // changes over dozens of photosites)
    const S: usize = 4;
    let c = t.n / S + 2;
    let at = |i: usize, o: i64| t.site((o + (i * S) as i64) as f64);
    let coarse: Vec<f32> = (0..c * c)
        .map(|i| m.at(at(i % c, t.ox), at(i / c, t.oy)))
        .collect();
    for (y, row) in out.chunks_exact_mut(t.n).enumerate() {
        let (j, b) = (y / S, (y % S) as f32 / S as f32);
        for (x, o) in row.iter_mut().enumerate() {
            let (i, a) = (x / S, (x % S) as f32 / S as f32);
            let g = |i: usize, j: usize| coarse[j * c + i];
            *o = (g(i, j) * (1. - a) + g(i + 1, j) * a) * (1. - b)
                + (g(i, j + 1) * (1. - a) + g(i + 1, j + 1) * a) * b;
        }
    }
}

#[cfg(target_arch = "aarch64")]
#[inline(always)]
unsafe fn gather(p: *const f32, n: usize, wx: &[f32; 4], wy: &[f32; 4]) -> f32 {
    use std::arch::aarch64::*;
    // SAFETY: the caller promises 4 readable values at p, p + n, p + 2 n and p
    // + 3 n
    unsafe {
        let y = vld1q_f32(wy.as_ptr());
        let c = vmulq_laneq_f32::<0>(vld1q_f32(p), y);
        let c = vfmaq_laneq_f32::<1>(c, vld1q_f32(p.add(n)), y);
        let c = vfmaq_laneq_f32::<2>(c, vld1q_f32(p.add(2 * n)), y);
        let c = vfmaq_laneq_f32::<3>(c, vld1q_f32(p.add(3 * n)), y);
        vaddvq_f32(vmulq_f32(c, vld1q_f32(wx.as_ptr())))
    }
}

#[cfg(target_arch = "aarch64")]
#[inline(always)]
unsafe fn scatter(p: *mut f32, n: usize, wx: &[f32; 4], wy: &[f32; 4], u: f32) {
    use std::arch::aarch64::*;
    // SAFETY: the caller promises 4 writable values at p, p + n, p + 2 n and p
    // + 3 n
    unsafe {
        let y = vld1q_f32(wy.as_ptr());
        let x = vmulq_n_f32(vld1q_f32(wx.as_ptr()), u);
        vst1q_f32(p, vfmaq_laneq_f32::<0>(vld1q_f32(p), x, y));
        vst1q_f32(p.add(n), vfmaq_laneq_f32::<1>(vld1q_f32(p.add(n)), x, y));
        vst1q_f32(
            p.add(2 * n),
            vfmaq_laneq_f32::<2>(vld1q_f32(p.add(2 * n)), x, y),
        );
        vst1q_f32(
            p.add(3 * n),
            vfmaq_laneq_f32::<3>(vld1q_f32(p.add(3 * n)), x, y),
        );
    }
}

#[cfg(not(target_arch = "aarch64"))]
#[inline(always)]
unsafe fn gather(p: *const f32, n: usize, wx: &[f32; 4], wy: &[f32; 4]) -> f32 {
    let mut s = 0.;
    for (r, wy) in wy.iter().enumerate() {
        for (c, wx) in wx.iter().enumerate() {
            // SAFETY: the caller promises 4 readable values at p, p + n, p + 2
            // n and p + 3 n
            s += wy * wx * unsafe { *p.add(r * n + c) };
        }
    }
    s
}

#[cfg(not(target_arch = "aarch64"))]
#[inline(always)]
unsafe fn scatter(p: *mut f32, n: usize, wx: &[f32; 4], wy: &[f32; 4], u: f32) {
    for (r, wy) in wy.iter().enumerate() {
        for (c, wx) in wx.iter().enumerate() {
            // SAFETY: the caller promises 4 writable values at p, p + n, p + 2
            // n and p + 3 n
            unsafe { *p.add(r * n + c) += u * wy * wx };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weights_and_slopes() {
        for t in [0., 0.13, 0.5, 0.99] {
            let far = |d: f64| ((-0.5 * d + 2.5) * d - 4.) * d + 2.;
            let near = |d: f64| (1.5 * d - 2.5) * d * d + 1.;
            let (w, d) = keys(t);
            let want = [far(1. + t), near(t), near(1. - t), far(2. - t)];
            assert!(
                w.iter()
                    .zip(want)
                    .all(|(a, b)| (*a as f64 - b).abs() < 1e-6),
                "{w:?} {want:?}"
            );
            assert!(
                (w.iter().sum::<f32>() - 1.).abs() < 1e-6 && d.iter().sum::<f32>().abs() < 1e-6
            );
            let (p, m) = (keys(t + 1e-4).0, keys(t - 1e-4).0);
            assert!(
                d.iter()
                    .zip(p.iter().zip(&m))
                    .all(|(d, (p, m))| (d - (p - m) / 2e-4).abs() < 1e-2)
            );
        }
    }
}
