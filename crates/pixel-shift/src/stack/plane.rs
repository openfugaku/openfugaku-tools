//! One color or map of a piece of a picture, and the filters.

use rayon::prelude::*;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plane {
    pub w: usize,
    pub h: usize,
    pub v: Vec<f32>,
}

/// ... c b a | a b c ... c b a | a b c
pub fn reflect(i: i64, n: usize) -> usize {
    let n = n as i64;
    let i = i.rem_euclid(2 * n);
    (if i < n { i } else { 2 * n - 1 - i }) as usize
}

/// ... c b | a b c ... c b a | b c
pub fn reflect101(i: i64, n: usize) -> usize {
    if n == 1 {
        return 0;
    }
    let n = n as i64;
    let i = i.rem_euclid(2 * n - 2);
    (if i < n { i } else { 2 * n - 2 - i }) as usize
}

/// Calls f for every row (its number and the row), on all threads of the pool
/// if `par`. Work on many pictures at once does without: a thread that waits
/// for rows would begin with the next picture, and its memory comes on top.
pub fn each_row<T: Send>(par: bool, v: &mut [T], w: usize, f: impl Fn(usize, &mut [T]) + Sync) {
    if par {
        v.par_chunks_mut(w)
            .enumerate()
            .with_min_len(8)
            .for_each(|(y, r)| f(y, r));
    } else {
        v.chunks_mut(w).enumerate().for_each(|(y, r)| f(y, r));
    }
}

impl Plane {
    pub fn new(w: usize, h: usize) -> Self {
        Self::of(w, h, 0.)
    }
    pub fn of(w: usize, h: usize, v: f32) -> Self {
        Self {
            w,
            h,
            v: vec![v; w * h],
        }
    }
    pub fn row(&self, y: usize) -> &[f32] {
        &self.v[y * self.w..][..self.w]
    }
    pub fn row_mut(&mut self, y: usize) -> &mut [f32] {
        &mut self.v[y * self.w..][..self.w]
    }
    pub fn map(mut self, f: impl Fn(f32) -> f32) -> Self {
        self.v.iter_mut().for_each(|v| *v = f(*v));
        self
    }
    /// self = f(self, other)
    pub fn with(mut self, o: &Plane, f: impl Fn(f32, f32) -> f32) -> Self {
        assert_eq!((self.w, self.h), (o.w, o.h));
        self.v
            .iter_mut()
            .zip(&o.v)
            .for_each(|(a, b)| *a = f(*a, *b));
        self
    }
}

// ---- gaussian

/// The middle of the kernel and one side, out to about four sigma: what is left
/// out there is less than a ten-thousandth.
fn gaussian(s: f64) -> Vec<f32> {
    let r = (4. * s + 0.75).floor() as usize;
    let k: Vec<f64> = (0..=r)
        .map(|i| (-((i * i) as f64) / (2. * s * s)).exp())
        .collect();
    let sum = k[0] + 2. * k[1..].iter().sum::<f64>();
    k.iter().map(|v| (v / sum) as f32).collect()
}

/// out += sum of k[j] * (a[j] + b[j])
fn add_pairs(out: &mut [f32], k: &[f32], a: &[&[f32]], b: &[&[f32]]) {
    let n = out.len();
    let mut j = 0;
    while j + 4 <= k.len() {
        let (k0, k1, k2, k3) = (k[j], k[j + 1], k[j + 2], k[j + 3]);
        let (a0, a1, a2, a3) = (&a[j][..n], &a[j + 1][..n], &a[j + 2][..n], &a[j + 3][..n]);
        let (b0, b1, b2, b3) = (&b[j][..n], &b[j + 1][..n], &b[j + 2][..n], &b[j + 3][..n]);
        for x in 0..n {
            out[x] += k0 * (a0[x] + b0[x])
                + k1 * (a1[x] + b1[x])
                + (k2 * (a2[x] + b2[x]) + k3 * (a3[x] + b3[x]));
        }
        j += 4;
    }
    for j in j..k.len() {
        let (a, b) = (&a[j][..n], &b[j][..n]);
        for x in 0..n {
            out[x] += k[j] * (a[x] + b[x]);
        }
    }
}

/// Gaussian blur, border `reflect`.
pub fn blur(a: &Plane, s: f64) -> Plane {
    blur_on(false, a, s)
}

pub fn blur_on(par: bool, a: &Plane, s: f64) -> Plane {
    let (w, h, k) = (a.w, a.h, gaussian(s));
    let r = k.len() - 1;
    let mut side = Plane::new(w, h);
    each_row(par, &mut side.v, w, |y, out| {
        let row = a.row(y);
        let mut wide = Vec::with_capacity(w + 2 * r);
        wide.extend((0..r).map(|i| row[reflect(i as i64 - r as i64, w)]));
        wide.extend_from_slice(row);
        wide.extend((0..r).map(|i| row[reflect((w + i) as i64, w)]));
        out.iter_mut().zip(row).for_each(|(o, v)| *o = k[0] * v);
        let (l, g): (Vec<&[f32]>, Vec<&[f32]>) =
            (1..=r).map(|j| (&wide[r - j..], &wide[r + j..])).unzip();
        add_pairs(out, &k[1..], &l, &g);
    });
    let mut done = Plane::new(w, h);
    each_row(par, &mut done.v, w, |y, out| {
        out.iter_mut()
            .zip(side.row(y))
            .for_each(|(o, v)| *o = k[0] * v);
        let (l, g): (Vec<&[f32]>, Vec<&[f32]>) = (1..=r as i64)
            .map(|j| {
                (
                    side.row(reflect(y as i64 - j, h)),
                    side.row(reflect(y as i64 + j, h)),
                )
            })
            .unzip();
        add_pairs(out, &k[1..], &l, &g);
    });
    done
}

// ---- half and double size, for Laplacian pyramids (Burt and Adelson 1983)
//
// The filter is binomial, 1 4 6 4 1. Every second sample of the large picture
// lies on one of the small one: half size keeps those, double size fills in the
// others, for which 1 6 1 and 4 4 are the parts of the same filter.

pub fn down(a: &Plane) -> Plane {
    down_on(false, a)
}

pub fn down_on(par: bool, a: &Plane) -> Plane {
    let (w, h) = (a.w.div_ceil(2), a.h.div_ceil(2));
    let mut out = Plane::new(w, h);
    each_row(par, &mut out.v, w, |y, out| {
        let r: [&[f32]; 5] =
            std::array::from_fn(|j| a.row(reflect101(2 * y as i64 + j as i64 - 2, a.h)));
        // the column first, then the row
        let mut wide = vec![0f32; a.w + 4];
        let mid = &mut wide[2..a.w + 2];
        let [r0, r1, r2, r3, r4] = r;
        for x in 0..mid.len() {
            mid[x] = r2[x] * 6. + (r1[x] + r3[x]) * 4. + r0[x] + r4[x];
        }
        for i in [0, 1, a.w + 2, a.w + 3] {
            wide[i] = wide[2 + reflect101(i as i64 - 2, a.w)];
        }
        for (x, o) in out.iter_mut().enumerate() {
            let q = &wide[2 * x..2 * x + 5];
            *o = (q[2] * 6. + (q[1] + q[3]) * 4. + q[0] + q[4]) * (1. / 256.);
        }
    });
    out
}

/// Twice the size: w x h is that or one less. f(old value, enlarged) is put
/// into `to`.
pub fn up_into(a: &Plane, to: &mut Plane, f: impl Fn(f32, f32) -> f32) {
    let (w, h, n) = (to.w, to.h, a.w);
    assert!(w.div_ceil(2) == n && h.div_ceil(2) == a.h);
    // with one sample more at each end
    let mut line = vec![0f32; n + 2];
    let mut wide = vec![0f32; 2 * n];
    for y in 0..h {
        let i = y / 2;
        let next = a.row((i + 1).min(a.h - 1));
        if y % 2 == 0 {
            let before = a.row(if i == 0 { 1.min(a.h - 1) } else { i - 1 });
            for ((o, b), (c, d)) in line[1..]
                .iter_mut()
                .zip(before)
                .zip(a.row(i).iter().zip(next))
            {
                *o = b + c * 6. + d;
            }
        } else {
            line[1..]
                .iter_mut()
                .zip(a.row(i).iter().zip(next))
                .for_each(|(o, (c, d))| *o = (c + d) * 4.);
        }
        // mirrored before the first sample, the last one again behind it
        line[0] = line[2.min(n)];
        line[n + 1] = line[n];
        let pairs = wide.as_chunks_mut::<2>().0;
        for (o, q) in pairs.iter_mut().zip(line.windows(3)) {
            (o[0], o[1]) = (q[0] + q[1] * 6. + q[2], (q[1] + q[2]) * 4.);
        }
        to.row_mut(y)
            .iter_mut()
            .zip(&wide)
            .for_each(|(o, v)| *o = f(*o, v * (1. / 64.)));
    }
}

// ---- other sizes

/// k times smaller, the mean of every k x k; the last column and row go on
/// beyond the picture.
pub fn shrink(a: &Plane, k: usize) -> Plane {
    let mut out = Plane::new(a.w.div_ceil(k), a.h.div_ceil(k));
    let (w, part) = (out.w, 1. / (k * k) as f32);
    for y in 0..out.h {
        let mut sum = vec![0f32; w];
        for j in 0..k {
            let row = a.row((y * k + j).min(a.h - 1));
            let whole = a.w / k;
            for (s, q) in sum.iter_mut().zip(row.chunks_exact(k)) {
                *s += q.iter().sum::<f32>();
            }
            if whole < w {
                sum[whole] += (0..k)
                    .map(|i| row[(whole * k + i).min(a.w - 1)])
                    .sum::<f32>();
            }
        }
        out.row_mut(y)
            .iter_mut()
            .zip(&sum)
            .for_each(|(o, s)| *o = s * part);
    }
    out
}

/// Where a sample of the enlarged axis lies: the first of its two neighbors,
/// and the share of the second.
fn between(i: usize, scale: f64, n: usize) -> (usize, f32) {
    let f = ((i as f64 + 0.5) * scale - 0.5) as f32;
    let s = f.floor();
    if s < 0. {
        (0, 0.)
    } else if s as usize >= n - 1 {
        (n - 1, 0.)
    } else {
        (s as usize, f - s)
    }
}

fn linear(a: &Plane, scale: [f64; 2], [x0, y0, w, h]: [usize; 4]) -> Plane {
    let mut out = Plane::new(w, h);
    let at: Vec<(usize, f32)> = (x0..x0 + w).map(|x| between(x, scale[0], a.w)).collect();
    for y in 0..h {
        let (i, q) = between(y + y0, scale[1], a.h);
        let (r, s) = (a.row(i), a.row((i + 1).min(a.h - 1)));
        for (o, &(j, p)) in out.row_mut(y).iter_mut().zip(&at) {
            let k = (j + 1).min(a.w - 1);
            let (u, v) = (r[j] * (1. - p) + r[k] * p, s[j] * (1. - p) + s[k] * p);
            *o = u * (1. - q) + v * q;
        }
    }
    out
}

/// The part `area` (x, y, w, h) of the picture k times the size of `a`.
pub fn grow(a: &Plane, k: usize, area: [usize; 4]) -> Plane {
    linear(a, [1. / k as f64; 2], area)
}

/// Another size, linear between the middles of the pixels: the edges of the
/// picture stay where they are.
pub fn resize(a: &Plane, w: usize, h: usize) -> Plane {
    linear(
        a,
        [a.w as f64 / w as f64, a.h as f64 / h as f64],
        [0, 0, w, h],
    )
}

// ---- largest value around

pub trait Value: Copy + Send + Sync + PartialOrd {
    const LEAST: Self;
}
impl Value for f32 {
    const LEAST: f32 = f32::NEG_INFINITY;
}
impl Value for u8 {
    const LEAST: u8 = 0;
}

#[inline(always)]
fn larger<T: Value>(a: T, b: T) -> T {
    if a > b { a } else { b }
}

/// Half the width of a disk of radius r at every distance 0..=r from its middle
/// row.
fn disk(r: usize) -> Vec<usize> {
    (0..=r)
        .map(|d| ((r * r - d * d) as f64).sqrt().round() as usize)
        .collect()
}

/// Largest value within a disk of radius r; what is outside of the picture
/// doesn't count.
pub fn dilate<T: Value>(a: &[T], w: usize, r: usize) -> Vec<T> {
    let (h, half) = (a.len() / w, disk(r));
    // the widths that occur, and which of them every row of the disk has
    let mut widths = half.clone();
    widths.sort_unstable();
    widths.dedup();
    let which: Vec<usize> = half
        .iter()
        .map(|v| widths.binary_search(v).unwrap())
        .collect();
    let (m, deep) = (widths.len(), 2 * r + 1);
    // the last `deep` rows, each with the largest value within every width
    let mut ring = vec![T::LEAST; deep * m * w];
    let (mut now, mut next) = (vec![T::LEAST; w + 2 * r + 2], vec![T::LEAST; w + 2 * r + 2]);
    let mut out = vec![T::LEAST; a.len()];
    for y in 0..h + r {
        if y < h {
            now.fill(T::LEAST);
            now[r + 1..][..w].copy_from_slice(&a[y * w..][..w]);
            let rows = &mut ring[(y % deep) * m * w..][..m * w];
            let mut k = 0;
            for half in 0..=r {
                if half > 0 {
                    let n = now.len();
                    for (o, q) in next[1..n - 1].iter_mut().zip(now.windows(3)) {
                        *o = larger(larger(q[0], q[2]), q[1]);
                    }
                    std::mem::swap(&mut now, &mut next);
                }
                if k < m && widths[k] == half {
                    rows[k * w..][..w].copy_from_slice(&now[r + 1..][..w]);
                    k += 1;
                }
            }
        }
        if y < r {
            continue;
        }
        let to = y - r;
        if to >= h {
            break;
        }
        let line = |i: usize| {
            let d = i.abs_diff(to);
            &ring[((i % deep) * m + which[d]) * w..][..w]
        };
        let rows: Vec<&[T]> = (to.saturating_sub(r)..(to + r + 1).min(h))
            .map(line)
            .collect();
        let o = &mut out[to * w..][..w];
        for q in rows.chunks(4) {
            if let [a, b, c, d] = q {
                for x in 0..w {
                    o[x] = larger(o[x], larger(larger(a[x], b[x]), larger(c[x], d[x])));
                }
            } else {
                for a in q {
                    o.iter_mut().zip(*a).for_each(|(o, v)| *o = larger(*o, *v));
                }
            }
        }
    }
    out
}

/// The same for the smallest value, of 0 and 1.
pub fn erode(a: &[u8], w: usize, r: usize) -> Vec<u8> {
    let not: Vec<u8> = a.iter().map(|v| 1 - v).collect();
    dilate(&not, w, r).into_iter().map(|v| 1 - v).collect()
}

/// Largest less smallest value of 3 x 3.
pub fn gradient(a: &Plane) -> Plane {
    let (w, h) = (a.w, a.h);
    let mut out = Plane::new(w, h);
    let (mut lo, mut hi) = (vec![f32::INFINITY; w + 2], vec![f32::NEG_INFINITY; w + 2]);
    for y in 0..h {
        let (r, s, t) = (
            a.row(y.saturating_sub(1)),
            a.row(y),
            a.row((y + 1).min(h - 1)),
        );
        for x in 0..w {
            hi[x + 1] = larger(larger(r[x], s[x]), t[x]);
        }
        for x in 0..w {
            let least = if r[x] < s[x] { r[x] } else { s[x] };
            lo[x + 1] = if least < t[x] { least } else { t[x] };
        }
        for ((o, l), g) in out
            .row_mut(y)
            .iter_mut()
            .zip(lo.windows(3))
            .zip(hi.windows(3))
        {
            let most = larger(larger(g[0], g[2]), g[1]);
            let least = if l[0] < l[2] { l[0] } else { l[2] };
            *o = most - if least < l[1] { least } else { l[1] };
        }
    }
    out
}
