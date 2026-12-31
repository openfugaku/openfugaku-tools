//! One tile, one color: collect the photosites, solve, give the picture back in
//! RAW units.

use crate::solve::blur::Shape;
use crate::solve::frames::{Map, Noise, Stack};
use crate::solve::fringes::Fringes;
use crate::solve::samples::{GAP, Gather, Pick, Samples, Tile, map_on_tile};
use crate::solve::solver::{Optics, Solver, Stop, View};
use std::sync::Arc;

/// Everything a tile needs to know about the set.
pub struct Setup<'a> {
    pub gather: Gather<'a>,
    /// The size of detail to expect (RAW units) per color: the picture is
    /// solved in units of this map.
    pub unit: &'a [Map; 3],
    /// Local brightness of the reference frame per color (for the rim of the
    /// frame, see `Worker::rim`).
    pub means: &'a [Map; 3],
    /// Weight of the smoothness term per color in those units.
    pub lambda: [f32; 3],
    /// Conjugate gradient steps at most, and the largest change (in noise
    /// units, by ten steps) at which they stop.
    pub steps: usize,
    pub eps: f32,
}

/// How the size of detail follows from the brightness.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Prior {
    /// Detail grows with the brightness (contrast is what stays the same);
    /// lambda is chosen from the data.
    Signal,
    /// One `smooth` everywhere: relative to the weight of
    /// the photosites.
    Fixed(f32),
}

/// Unit maps from the reference frame's local means.
pub fn units(stack: &Stack, means: &[Map; 3], noise: Noise, scale: f64, prior: Prior) -> [Map; 3] {
    let mut out = means.clone();
    for (k, m) in out.iter_mut().enumerate() {
        let per_sample = stack.raw.len() as f32 * stack.density(k) / (scale * scale) as f32;
        for v in &mut m.v {
            *v = match prior {
                Prior::Signal => v.max(noise.var(0.).sqrt()),
                Prior::Fixed(_) => (noise.var(*v) / per_sample).sqrt(),
            };
        }
    }
    out
}

pub struct Worker {
    pub solver: Solver,
    pub samples: Samples,
    clipped: Samples,
    pub unit: Vec<f32>,
    sigma: Vec<f32>,
    white: Vec<f32>,
    /// The blur where the used part of the tile ends, if it isn't the same
    /// everywhere.
    corners: Option<[Shape; 4]>,
}

/// What one tile took.
#[derive(Clone, Copy, Debug, Default)]
pub struct Took {
    pub steps: usize,
    /// Largest change by the last ten steps, in noise units.
    pub change: f32,
    /// Remaining error of the normal equations.
    pub left: f64,
    pub clipped: usize,
}

/// The used part of a tile of n samples begins and ends here (as in
/// `Worker::solve`: nothing holds the picture outside).
fn ends(n: usize) -> [f64; 2] {
    [n as f64 / 16., n as f64 - 1. - n as f64 / 16.]
}

impl Worker {
    pub fn new(o: &Arc<Optics>) -> Self {
        let map = || vec![0.; o.plans.n * o.plans.n];
        Self {
            solver: Solver::new(o),
            samples: Samples::default(),
            clipped: Samples::default(),
            unit: map(),
            sigma: map(),
            white: map(),
            corners: None,
        }
    }

    /// Collects and solves; `warm`: go on from the picture of the last call
    /// (same tile and color).
    pub fn solve(&mut self, s: &Setup, t: &Tile, k: usize, pick: Pick, warm: bool) -> Took {
        let (n, o) = (self.solver.n, self.solver.o.clone());
        let shape = |u: f64, v: f64| {
            s.gather
                .fringes
                .and_then(|f| f.shape(k, t.site(t.ox as f64 + u), t.site(t.oy as f64 + v), o.lens))
        };
        let ([near, far], mid) = (ends(n), (n as f64 - 1.) / 2.);
        self.solver.through(shape(mid, mid));
        self.corners = match [
            shape(near, near),
            shape(far, near),
            shape(near, far),
            shape(far, far),
        ] {
            [Some(a), Some(b), Some(c), Some(d)] => Some([a, b, c, d]),
            _ => None,
        };
        self.samples
            .collect(&s.gather, t, k, pick, false, &mut self.clipped);
        if let Some(f) = s.gather.fringes {
            self.rim(s, t, k, f);
        }
        map_on_tile(&s.unit[k], t, &mut self.unit);
        self.samples.scale_by(&o.table, n, &self.unit);
        self.clipped.scale_by(&o.table, n, &self.unit);
        let st = s.gather.stack;
        for ((u, f), w) in self.unit.iter().zip(&mut self.sigma).zip(&mut self.white) {
            (*f, *w) = (u / s.gather.noise.var(u.min(st.range)).sqrt(), st.range / u);
        }
        // nothing holds the picture at the tile's border and outside the frame,
        // and nobody uses it there
        let used = |i: usize, o: i64, side: usize| {
            let p = t.site((o + i as i64) as f64);
            i >= n / 16 && i < n - n / 16 && p > -1. && p < side as f64
        };
        for (i, f) in self.sigma.iter_mut().enumerate() {
            if !used(i % n, t.ox, st.w) || !used(i / n, t.oy, st.h) {
                *f = 0.;
            }
        }
        if !warm {
            self.solver.kernel(&self.samples, &self.clipped, 1.);
        }
        let by = if self.samples.is_empty() {
            &self.clipped
        } else {
            &self.samples
        };
        let mean = by.w.iter().map(|&w| w as f64).sum::<f64>() / by.len().max(1) as f64;
        let density =
            mean as f32 * st.raw.len() as f32 * st.density(k) / (t.scale * t.scale) as f32;
        let stop = Stop {
            steps: s.steps,
            eps: s.eps,
            sigma: &self.sigma,
            white: &self.white,
        };
        let (steps, change, left) =
            self.solver
                .run(&self.samples, &self.clipped, s.lambda[k], density, &stop);
        Took {
            steps,
            change,
            left,
            clipped: self.clipped.len(),
        }
    }

    /// Blue lands further out than green, so the outermost strip of the picture
    /// (up to 3 px in the corner) has no blue photosites: what belongs there
    /// fell beside the sensor. There the color follows green, at the ratio of
    /// the surroundings. Otherwise nothing would hold it.
    fn rim(&mut self, s: &Setup, t: &Tile, k: usize, f: &Fringes) {
        let (n, st) = (t.n, s.gather.stack);
        let outside = |v: f64, side: usize| !(-0.5..=side as f64 - 0.5).contains(&v);
        let mut strip = vec![];
        for i in 0..n * n {
            let (ix, iy) = (i % n, i / n);
            let (x, y) = (
                t.site((t.ox + ix as i64) as f64),
                t.site((t.oy + iy as i64) as f64),
            );
            let near = |v: f64, side: usize| v < 16. || v > side as f64 - 17.;
            if ix.min(iy) < GAP + 1
                || ix.max(iy) >= n - GAP - 3
                || outside(x, st.w)
                || outside(y, st.h)
                || !(near(x, st.w) || near(y, st.h))
            {
                continue;
            }
            let (sx, sy) = f.shift(k, x, y);
            if outside(x + sx, st.w) || outside(y + sy, st.h) {
                strip.push((i, x, y));
            }
        }
        if strip.is_empty() {
            return;
        }
        // green as a plain kernel merge is good enough here
        let o = self.solver.o.clone();
        let (mut green, mut clipped, mut p) =
            (Samples::default(), Samples::default(), vec![0.; n * n]);
        green.collect(&s.gather, t, 1, Pick::All, false, &mut clipped);
        map_on_tile(&s.means[1], t, &mut self.unit);
        self.unit.iter_mut().for_each(|u| *u = u.max(1.));
        green.scale_by(&o.table, n, &self.unit);
        clipped.scale_by(&o.table, n, &self.unit);
        self.solver.kernel(&green, &clipped, 1.);
        self.solver.view(View::Seen, &mut p);
        for (i, x, y) in strip {
            // green over its local brightness, times that of the color
            let v = (p[i] * s.means[k].at(x, y)).clamp(0., st.range);
            self.samples
                .push((i - n - 1) as u32, [0, 0], 1. / s.gather.noise.var(v), v);
        }
    }

    /// The picture in RAW units (of the reference frame).
    pub fn view(&mut self, v: View, out: &mut [f32]) {
        match &self.corners {
            Some(c) => self
                .solver
                .view_between(v, c, ends(self.solver.n).map(|e| e as f32), out),
            None => self.solver.view(v, out),
        }
        for (o, u) in out.iter_mut().zip(&self.unit) {
            *o *= u;
        }
    }
}
