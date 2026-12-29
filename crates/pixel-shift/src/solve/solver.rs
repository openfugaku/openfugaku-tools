//! Solves one tile and one color: min sum w (read(blur(p)) - v)^2 + lambda
//! |second differences of p|^2, plus, for clipped photosites (they saw at least
//! the white level), sum w (white - read(blur(p)))^2 where the picture is below
//! white, and a hundredth of that where it is above. Conjugate gradients on the
//! picture's spectrum, so blur and smoothness are plain products and each step
//! costs two transforms. With clipped photosites the problem is still convex
//! but no longer quadratic: the step length is then found exactly (the misfit
//! along a line is a sum of parabolas, some of them with two halves), and when
//! photosites start or stop to count, the gradient is corrected with one more
//! transform.

use crate::solve::blur::Shape;
use crate::solve::fft2::{C32, Fft2, Plans, freq};
use crate::solve::samples::{Samples, Table};
use std::f64::consts::PI;
use std::sync::Arc;

/// What does not depend on the photosites, on the (transposed) half spectrum.
pub struct Optics {
    pub plans: Plans,
    /// Pixel aperture (1 px square) times a round Gaussian of `lens` px: the
    /// blur of everything whose own was not measured.
    pub blur: Vec<f32>,
    pub lens: f64,
    /// Picture samples per photosite.
    pub scale: f64,
    /// Squared second differences.
    pub bend: Vec<f32>,
    /// Gaussian against ringing in the sharp picture.
    pub finish: Vec<f32>,
    pub table: Table,
}

/// Sigma (picture samples) of the kernel that gives the first picture.
const KERNEL: f64 = 1.;

/// Sigma (picture samples at 2x) of the Gaussian on the sharp picture.
pub const FINISH: f64 = 0.55;

impl Optics {
    pub fn new(n: usize, scale: f64, lens: f64) -> Arc<Self> {
        let plans = Plans::new(n);
        let sinc = |x: f64| {
            if x == 0. {
                1.
            } else {
                (PI * x).sin() / (PI * x)
            }
        };
        let mut o = Self {
            blur: vec![],
            lens,
            scale,
            bend: vec![],
            finish: vec![],
            table: Table::default(),
            plans,
        };
        for i in 0..o.plans.nf {
            let fx = i as f64 / n as f64;
            for j in 0..n {
                let fy = freq(j, n);
                let f2 = fx * fx + fy * fy;
                o.blur.push(
                    (sinc(fx * scale)
                        * sinc(fy * scale)
                        * (-2. * (PI * lens * scale).powi(2) * f2).exp())
                        as f32,
                );
                o.bend.push(
                    ((2. - 2. * (2. * PI * fx).cos()) + (2. - 2. * (2. * PI * fy).cos())).powi(2)
                        as f32,
                );
                o.finish
                    .push((-2. * (PI * FINISH * scale / 2.).powi(2) * f2).exp() as f32);
            }
        }
        Arc::new(o)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    /// As the camera saw it (predicts RAW values).
    Seen,
    /// The blur taken out.
    Scene,
    /// The blur taken out, a small Gaussian against ringing.
    Sharp,
}

/// When to stop: `BLOCK` steps together change the seen picture nowhere by more
/// than `eps` of a photosite's noise. (Not one step alone: in a gap between the
/// photosites the picture creeps towards its place in many small steps of the
/// same sign.)
pub struct Stop<'a> {
    pub steps: usize,
    pub eps: f32,
    /// What turns a change of the picture into noise units, per picture sample.
    pub sigma: &'a [f32],
    /// The white level in the picture's units, per picture sample: changes
    /// above it do not count.
    pub white: &'a [f32],
}

/// Above white, a clipped photosite keeps this part of its weight. Without it
/// nothing holds the picture inside a blown-out patch, and the solve needs
/// thousands of steps to settle there and at the rim. The rim comes out the
/// same with 0 to 0.03 (tests/synthetic.rs, clipped photosites).
const ABOVE: f32 = 0.01;

/// The same for one of a frame that is brighter than the first: there the
/// others still see the picture between its white level and theirs, and must
/// not be pulled down.
const ABOVE_BRIGHTER: f32 = 1e-4;

/// Part of its weight with which clipped photosite i of `c` pulls the picture
/// towards white.
#[inline(always)]
fn share(c: &Samples, i: usize, below: bool) -> f32 {
    if below {
        1.
    } else if c.hold.get(i).copied().unwrap_or(true) {
        ABOVE
    } else {
        ABOVE_BRIGHTER
    }
}

const BLOCK: usize = 10;

pub struct Solver {
    pub n: usize,
    pub o: Arc<Optics>,
    fft: Fft2,
    /// The blur of the color and tile at hand, and what it was made from (None:
    /// `Optics::blur`).
    h: Vec<C32>,
    shape: Option<Shape>,
    /// Weight per picture sample and lambda of the last solve.
    held: (f32, f32),
    a: Vec<f32>,
    b: Vec<f32>,
    t: Vec<C32>,
    pub x: Vec<C32>,
    r: Vec<C32>,
    z: Vec<C32>,
    d: Vec<C32>,
    q: Vec<C32>,
    /// The gradient of the step before (only with clipped photosites).
    old: Vec<C32>,
    /// The seen picture so far, and as it was up to `BLOCK` steps ago.
    now: Vec<f32>,
    before: Vec<f32>,
}

/// Inner product of two pictures from their half spectra (times n^2).
fn dot(n: usize, a: &[C32], b: &[C32]) -> f64 {
    let rows = a.len() / n;
    let mut s = 0f64;
    for (i, (a, b)) in a.chunks_exact(n).zip(b.chunks_exact(n)).enumerate() {
        let mut lanes = [0f32; 8];
        let ((ca, a), (cb, b)) = (a.as_chunks::<4>(), b.as_chunks::<4>());
        let rest: f32 = a
            .iter()
            .zip(b)
            .map(|(p, q)| p.re * q.re + p.im * q.im)
            .sum();
        for (p, q) in ca.iter().zip(cb) {
            for l in 0..4 {
                lanes[2 * l] += p[l].re * q[l].re;
                lanes[2 * l + 1] += p[l].im * q[l].im;
            }
        }
        s += (lanes.iter().sum::<f32>() + rest) as f64
            * if i == 0 || i == rows - 1 { 1. } else { 2. };
    }
    s
}

impl Solver {
    pub fn new(o: &Arc<Optics>) -> Self {
        let (n, m) = (o.plans.n, o.plans.n * o.plans.nf);
        let c = || vec![C32::new(0., 0.); m];
        let h = o.blur.iter().map(|&m| C32::new(m, 0.)).collect();
        Self {
            n,
            o: o.clone(),
            fft: Fft2::new(&o.plans),
            h,
            shape: None,
            held: (1., 0.),
            a: vec![0.; n * n],
            b: vec![0.; n * n],
            t: c(),
            x: c(),
            r: c(),
            z: c(),
            d: c(),
            q: c(),
            old: vec![],
            now: vec![0.; n * n],
            before: vec![0.; n * n],
        }
    }

    /// The blur that the next solve assumes.
    pub fn through(&mut self, shape: Option<Shape>) {
        if shape != self.shape {
            match shape {
                None => self
                    .h
                    .iter_mut()
                    .zip(&self.o.blur)
                    .for_each(|(h, &m)| *h = C32::new(m, 0.)),
                Some(s) => s.fill(self.n, self.o.scale, &mut self.h),
            }
            self.shape = shape;
        }
    }

    /// a = seen picture of the spectrum `x` (or of the direction `d`).
    fn seen(&mut self, of_x: bool) {
        let k = 1. / (self.n * self.n) as f32;
        let src = if of_x { &self.x } else { &self.d };
        for ((t, p), m) in self.t.iter_mut().zip(src).zip(&self.h) {
            *t = p * (m * k);
        }
        self.fft.inverse(&mut self.t, &mut self.a);
    }

    /// q = blur' b + lambda bend applied to `x` or `d`.
    fn back(&mut self, lambda: f32, of_x: bool) {
        self.fft.forward(&mut self.b, &mut self.q);
        let src = if of_x { &self.x } else { &self.d };
        for (((q, p), m), e) in self.q.iter_mut().zip(src).zip(&self.h).zip(&self.o.bend) {
            *q = *q * m.conj() + p * (lambda * e);
        }
    }

    /// q = (blur' A' W A blur + lambda bend) applied to d (or to x).
    #[cfg(test)]
    fn normal(&mut self, s: &Samples, lambda: f32, of_x: bool) {
        self.seen(of_x);
        s.normal(&self.o.table, self.n, &self.a, &mut self.b);
        self.back(lambda, of_x);
    }

    /// Starts from a flat picture of the given value.
    #[cfg(test)]
    pub fn flat(&mut self, value: f32) {
        self.x.fill(C32::new(0., 0.));
        self.x[0].re = value * (self.n * self.n) as f32;
    }

    /// Starts from a plain kernel merge: the mean of the photosites around each
    /// picture sample (Gaussian), `else_` where there are none. It gets the
    /// coarse parts right everywhere, also where the photosites weigh little
    /// and the steps below would take long to move them.
    pub fn kernel(&mut self, s: &Samples, c: &Samples, else_: f32) {
        let (n, o) = (self.n, self.o.clone());
        let k = 1. / (n * n) as f32;
        let blurred = |me: &mut Self, one: bool| {
            me.b.fill(0.);
            for s in [s, c] {
                if one {
                    s.spread(&o.table, n, &vec![1.; s.len()], &mut me.b)
                } else {
                    s.spread(&o.table, n, &s.v, &mut me.b)
                }
            }
            me.fft.forward(&mut me.b, &mut me.t);
            for (i, t) in me.t.iter_mut().enumerate() {
                let (fx, fy) = ((i / n) as f64 / n as f64, freq(i % n, n));
                *t *= k * (-2. * (PI * KERNEL).powi(2) * (fx * fx + fy * fy)).exp() as f32;
            }
            me.fft.inverse(&mut me.t, &mut me.a);
        };
        blurred(self, true);
        let count = self.a.clone();
        blurred(self, false);
        for ((b, v), n) in self.b.iter_mut().zip(&self.a).zip(&count) {
            *b = if *n > 1e-3 { v / n } else { else_ };
        }
        self.fft.forward(&mut self.b, &mut self.x);
        // most of the blur taken out
        self.x
            .iter_mut()
            .zip(&self.h)
            .for_each(|(x, m)| *x *= m.conj() * (1.1 / (m.norm_sqr() + 0.1)));
    }

    /// Improves `x`; `c`: the clipped photosites (value = white level). Returns
    /// (steps, change by the last `BLOCK` steps in noise units, size of the
    /// remaining error of the normal equations relative to their right side).
    /// `density` = weight per picture sample if the photosites were spread
    /// evenly (steers the speed, and `view_between` uses it).
    pub fn run(
        &mut self,
        s: &Samples,
        c: &Samples,
        lambda: f32,
        density: f32,
        stop: &Stop,
    ) -> (usize, f32, f64) {
        let (n, o) = (self.n, self.o.clone());
        self.held = (density, lambda);
        if s.is_empty() && c.is_empty() {
            return (0, 0., 0.);
        }
        self.seen(true);
        self.now.copy_from_slice(&self.a);
        // minus the gradient at x: r = blur' (A' W (v - A x) + clipped part) -
        // lambda bend x
        let mut u = vec![0.; s.len()];
        s.read(&o.table, n, &self.now, &mut u);
        u.iter_mut()
            .zip(s.w.iter().zip(&s.v))
            .for_each(|(u, (w, v))| *u = w * (*u - v));
        self.b.fill(0.);
        s.spread(&o.table, n, &u, &mut self.b);
        // clipped: how far below white, where a step goes, and whether they
        // count now
        let mut under = vec![0f32; c.len()];
        let mut along = vec![0f32; c.len()];
        let mut push = vec![0f32; c.len()];
        c.read(&o.table, n, &self.now, &mut under);
        under.iter_mut().zip(&c.v).for_each(|(u, v)| *u = v - *u);
        let mut counts: Vec<bool> = under.iter().map(|&u| u > 0.).collect();
        for (i, ((p, w), u)) in push.iter_mut().zip(&c.w).zip(&under).enumerate() {
            *p = -w * u * share(c, i, *u > 0.);
        }
        c.spread(&o.table, n, &push, &mut self.b);
        self.back(lambda, true);
        self.r.iter_mut().zip(&self.q).for_each(|(r, q)| *r = -q);
        let size = {
            let wv: Vec<f32> = s.w.iter().zip(&s.v).map(|(w, v)| w * v).collect();
            self.b.fill(0.);
            s.spread(&o.table, n, &wv, &mut self.b);
            self.b
                .iter()
                .map(|b| (b * b) as f64)
                .sum::<f64>()
                .max(1e-30)
                * (n * n) as f64
        };
        let pre: Vec<f32> = self
            .h
            .iter()
            .zip(&o.bend)
            .map(|(m, e)| 1. / (m.norm_sqr() * density + lambda * e + 1e-4 * density))
            .collect();
        if !c.is_empty() {
            self.old.resize(self.r.len(), C32::new(0., 0.));
        }
        self.before.copy_from_slice(&self.now);
        let (mut rz, mut done, mut change) = (0., 0, f32::MAX);
        while done < stop.steps && change > stop.eps {
            for ((z, r), p) in self.z.iter_mut().zip(&self.r).zip(&pre) {
                *z = r * p;
            }
            let new = dot(n, &self.r, &self.z);
            if new <= 0. {
                change = 0.;
                break;
            }
            // Polak-Ribiere: the same as the usual formula as long as no
            // clipped photosite changes sides, and a fresh start if many do
            let beta = match done {
                0 => 0.,
                _ if c.is_empty() => new / rz,
                _ => ((new - dot(n, &self.old, &self.z)) / rz).max(0.),
            } as f32;
            rz = new;
            for (d, z) in self.d.iter_mut().zip(&self.z) {
                *d = z + *d * beta;
            }
            if !c.is_empty() {
                self.old.copy_from_slice(&self.r);
            }
            self.seen(false);
            s.normal(&o.table, n, &self.a, &mut self.b);
            c.read(&o.table, n, &self.a, &mut along);
            for (i, (((p, w), l), on)) in push
                .iter_mut()
                .zip(&c.w)
                .zip(&along)
                .zip(&counts)
                .enumerate()
            {
                *p = w * l * share(c, i, *on);
            }
            c.spread(&o.table, n, &push, &mut self.b);
            self.back(lambda, false);
            let (slope, bend) = (dot(n, &self.r, &self.d), dot(n, &self.d, &self.q));
            if slope <= 0. || bend <= 0. {
                break;
            }
            let alpha = self.length(slope, bend, c, &under, &along, &counts) as f32;
            for ((x, d), (r, q)) in self
                .x
                .iter_mut()
                .zip(&self.d)
                .zip(self.r.iter_mut().zip(&self.q))
            {
                *x += d * alpha;
                *r -= q * alpha;
            }
            // clipped photosites that changed sides: r still has their old
            // weight
            let mut turned = false;
            for i in 0..c.len() {
                under[i] -= alpha * along[i];
                let on = under[i] > 0.;
                push[i] = c.w[i] * under[i] * (share(c, i, on) - share(c, i, counts[i]));
                turned |= on != counts[i];
                counts[i] = on;
            }
            if turned {
                self.b.fill(0.);
                c.spread(&o.table, n, &push, &mut self.b);
                self.fft.forward(&mut self.b, &mut self.q);
                for ((r, q), m) in self.r.iter_mut().zip(&self.q).zip(&self.h) {
                    *r += q * m.conj();
                }
            }
            self.now
                .iter_mut()
                .zip(&self.a)
                .for_each(|(now, a)| *now += alpha * a);
            if (done + 1) % BLOCK == 0 {
                change = 0.;
                for (((now, before), f), white) in self
                    .now
                    .iter()
                    .zip(&mut self.before)
                    .zip(stop.sigma)
                    .zip(stop.white)
                {
                    change = change.max((now.min(*white) - before.min(*white)).abs() * f);
                    *before = *now;
                }
            }
            done += 1;
        }
        (done, change, (dot(n, &self.r, &self.r) / size).sqrt())
    }

    /// The step length with the lowest misfit along d. Without clipped
    /// photosites (or if none changes sides) that is slope / bend.
    fn length(
        &self,
        slope: f64,
        bend: f64,
        c: &Samples,
        under: &[f32],
        along: &[f32],
        counts: &[bool],
    ) -> f64 {
        let all = (self.n * self.n) as f64;
        // derivative of the misfit along d and its slope at step length t; it
        // never falls
        let at = |t: f64| {
            let (mut g, mut h) = (0f64, 0f64);
            for i in 0..c.len() {
                let l = along[i] as f64;
                let u = under[i] as f64 - t * l;
                if (u > 0.) != counts[i] {
                    let q =
                        c.w[i] as f64 * l * (share(c, i, u > 0.) - share(c, i, counts[i])) as f64;
                    g -= q * u;
                    h += q * l;
                }
            }
            (t * bend - slope + all * g, bend + all * h)
        };
        let (mut lo, mut hi, mut t) = (0f64, f64::INFINITY, slope / bend);
        if c.is_empty() {
            return t;
        }
        for _ in 0..60 {
            let (g, h) = at(t);
            if g.abs() <= 1e-6 * slope {
                break;
            }
            if g > 0. {
                hi = t
            } else {
                lo = t
            }
            let next = t - g / h;
            t = if h > 0. && next > lo && next < hi {
                next
            } else if hi.is_finite() {
                (lo + hi) / 2.
            } else {
                2. * t
            };
        }
        t
    }

    /// Writes the picture to `out` (n x n).
    pub fn view(&mut self, v: View, out: &mut [f32]) {
        let k = 1. / (self.n * self.n) as f32;
        let hold = self
            .shape
            .filter(|_| v != View::Seen)
            .map(|s| s.hold(self.n, self.o.scale, self.o.lens));
        for (i, (t, x)) in self.t.iter_mut().zip(&self.x).enumerate() {
            let k = k * hold.as_ref().map_or(1., |h| h[i]);
            *t = match v {
                View::Seen => x * (self.h[i] * k),
                View::Scene => x * k,
                View::Sharp => x * (k * self.o.finish[i]),
            };
        }
        self.fft.inverse(&mut self.t, out);
    }

    /// As `view`, but where the blur changes over the tile. It was solved with
    /// one blur, that of its middle, so towards its border it is a little too
    /// sharp or too soft, and the neighbor errs the other way. `at`: the blur
    /// at the four places (`near` or `far` end in x, then in y; samples); the
    /// picture is what the solve would have given with each of them, as far as
    /// the photosites are spread evenly, blended by the distance.
    pub fn view_between(
        &mut self,
        v: View,
        at: &[Shape; 4],
        [near, far]: [f32; 2],
        out: &mut [f32],
    ) {
        let Some(mid) = self.shape.filter(|_| v != View::Seen) else {
            return self.view(v, out);
        };
        let (n, o) = (self.n, self.o.clone());
        let (k, (density, lambda)) = (1. / (n * n) as f32, self.held);
        let part = |i: usize| ((i as f32 - near) / (far - near)).clamp(0., 1.);
        out.fill(0.);
        for (c, s) in at.iter().enumerate() {
            let (more, hold) = (s.beyond(&mid, n, o.scale), s.hold(n, o.scale, o.lens));
            for (i, ((t, x), g)) in self.t.iter_mut().zip(&self.x).zip(more).enumerate() {
                let (seen, rest) = (
                    self.h[i].norm_sqr() * density,
                    lambda * o.bend[i] + 1e-4 * density,
                );
                let finish = if v == View::Sharp { o.finish[i] } else { 1. };
                *t = x
                    * g.conj()
                    * (k * hold[i] * finish * (seen + rest) / (seen * g.norm_sqr() + rest));
            }
            self.fft.inverse(&mut self.t, &mut self.a);
            for (y, (out, a)) in out
                .chunks_exact_mut(n)
                .zip(self.a.chunks_exact(n))
                .enumerate()
            {
                let q = if c < 2 { 1. - part(y) } else { part(y) };
                for (x, (o, a)) in out.iter_mut().zip(a).enumerate() {
                    *o += q * a * if c % 2 == 0 { 1. - part(x) } else { part(x) };
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(n: usize, seed: u64) -> Vec<f32> {
        let mut s = seed;
        (0..n)
            .map(|_| {
                s = s
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (s >> 40) as f32 / (1u64 << 24) as f32 - 0.5
            })
            .collect()
    }

    fn some(n: usize, count: usize) -> Samples {
        let r = noise(4 * count, 5);
        let mut s = Samples::default();
        for c in r.as_chunks::<4>().0 {
            let (x, y) = (
                ((c[0] + 0.5) * (n - 4) as f32) as u32,
                ((c[1] + 0.5) * (n - 4) as f32) as u32,
            );
            s.at.push(y * n as u32 + x);
            s.frac
                .push([((c[2] + 0.5) * 1024.) as u16, ((c[3] + 0.5) * 1024.) as u16]);
            s.w.push(1. + c[0]);
            s.v.push(1. + c[1]);
        }
        s
    }

    #[test]
    fn operator_and_transpose_agree() {
        let (n, t) = (64, Table::default());
        let s = some(n, 5000);
        let (p, u) = (noise(n * n, 1), noise(s.len(), 2));
        let (mut ap, mut atu) = (vec![0.; s.len()], vec![0.; n * n]);
        s.read(&t, n, &p, &mut ap);
        s.spread(&t, n, &u, &mut atu);
        let dot = |a: &[f32], b: &[f32]| {
            a.iter()
                .zip(b)
                .map(|(a, b)| *a as f64 * *b as f64)
                .sum::<f64>()
        };
        let (l, r) = (dot(&ap, &u), dot(&p, &atu));
        assert!(
            (l - r).abs() < 1e-4 * dot(&ap, &ap).sqrt() * dot(&u, &u).sqrt(),
            "{l} {r}"
        );
        let mut q = vec![0.; n * n];
        s.normal(&t, n, &p, &mut q);
        let w: Vec<f32> = ap.iter().zip(&s.w).map(|(a, w)| a * w).collect();
        let mut q2 = vec![0.; n * n];
        s.spread(&t, n, &w, &mut q2);
        assert!(q.iter().zip(&q2).all(|(a, b)| (a - b).abs() < 1e-4));
    }

    #[test]
    fn whole_operator_is_symmetric_and_solves() {
        let n = 64;
        let mut v = Solver::new(&Optics::new(n, 2., 0.4));
        let s = some(n, 6000);
        let spec = |v: &mut Solver, seed| {
            let mut p = noise(n * n, seed);
            let mut o = vec![C32::new(0., 0.); n * (n / 2 + 1)];
            v.fft.forward(&mut p, &mut o);
            o
        };
        let (a, b) = (spec(&mut v, 7), spec(&mut v, 8));
        v.d = a.clone();
        v.normal(&s, 0.02, false);
        let l = dot(n, &v.q, &b);
        v.d = b;
        v.normal(&s, 0.02, false);
        let r = dot(n, &v.q, &a);
        assert!((l - r).abs() < 1e-4 * l.abs().max(1e3), "{l} {r}");
        v.flat(1.);
        let (sigma, white) = (vec![1.; n * n], vec![f32::MAX; n * n]);
        let (steps, _, left) = v.run(
            &s,
            &Samples::default(),
            0.02,
            1.5,
            &Stop {
                steps: 200,
                eps: 1e-5,
                sigma: &sigma,
                white: &white,
            },
        );
        assert!(left < 2e-5, "{steps} steps, {left}");
    }
}
