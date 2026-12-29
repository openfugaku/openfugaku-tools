//! Made-up scenes: photosites of several shifted frames with photon and read
//! noise, whose truth is known.

use fujimod_multishot::merge::StripSink;
use fujimod_multishot::xtrans::XTrans;
use fujimod_pixel_shift::solve::frames::{Map, Noise, Stack};
use fujimod_pixel_shift::solve::merge::{Layout, Stats, merge};
use fujimod_pixel_shift::solve::samples::{Gather, Tile};
use fujimod_pixel_shift::solve::solver::{Optics, View};
use fujimod_pixel_shift::solve::tile::Setup;
use fujimod_pixel_shift::solve::warp::Warp;
use std::f64::consts::TAU;

pub const BLACK: f32 = 1024.;

pub const RANGE: f32 = 15359.;

pub const NOISE: Noise = Noise { a: 1.2, b: 4.4 };

pub const LENS: f64 = 0.4;

pub struct Random(pub u64);

impl Random {
    pub fn flat(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) as f64 / (1u64 << 31) as f64
    }
    pub fn normal(&mut self) -> f64 {
        (-2. * (1. - self.flat()).ln()).sqrt() * (TAU * self.flat()).cos()
    }
}

/// Waves in all directions, up to 0.8 periods per photosite, weaker the finer
/// they are as in real scenes, and round bright spots.
pub struct Scene {
    pub waves: Vec<[f64; 4]>,
    /// Place, sigma, height (RAW units).
    pub spots: Vec<[f64; 4]>,
    pub level: [f64; 3],
    /// Right of this x only an eighth of the light: a hard edge.
    pub edge: Option<f64>,
}

impl Scene {
    pub fn new(seed: u64, spots: Vec<[f64; 4]>) -> Self {
        let mut r = Random(seed);
        let waves = (0..60)
            .map(|i| {
                let (f, a) = (0.01 + 0.8 * (i as f64 / 60.), TAU * r.flat());
                [
                    f * a.cos(),
                    f * a.sin(),
                    TAU * r.flat(),
                    0.12 * (0.5 + r.flat()) / (1. + f / 0.08),
                ]
            })
            .collect();
        Self {
            waves,
            spots,
            level: [2500., 4000., 1800.],
            edge: None,
        }
    }
    /// Color k at a place in photosites, blurred by the pixel's aperture and
    /// the lens (`seen`) or as it is.
    pub fn at(&self, x: f64, y: f64, k: usize, seen: bool) -> f64 {
        let sinc = |v: f64| {
            if v == 0. {
                1.
            } else {
                (v * TAU / 2.).sin() / (v * TAU / 2.)
            }
        };
        let mut v = 1.;
        for [fx, fy, p, a] in &self.waves {
            let m = if seen {
                sinc(*fx)
                    * sinc(*fy)
                    * (-2. * (TAU / 2. * LENS).powi(2) * (fx * fx + fy * fy)).exp()
            } else {
                1.
            };
            v += a * m * (TAU * (fx * x + fy * y) + p + k as f64).sin();
        }
        v *= self.level[k];
        if let Some(e) = self.edge {
            // a step, for the camera about as blurred as by LENS and the pixel
            let t = (x - e) / if seen { 0.6 } else { 0.01 };
            v *= 0.5625 - 0.4375 * t.tanh();
        }
        for [sx, sy, sigma, height] in &self.spots {
            let (s0, s1) = (
                sigma * sigma,
                sigma * sigma + if seen { LENS * LENS + 1. / 12. } else { 0. },
            );
            v += height * s0 / s1 * (-((x - sx).powi(2) + (y - sy).powi(2)) / (2. * s1)).exp();
        }
        v
    }
    /// Frames shifted by `shifts` (photosite (x, y) of frame j looks at (x, y)
    /// - shift).
    pub fn photograph(&self, side: usize, shifts: &[(f64, f64)], noise: bool) -> Stack {
        let cfa = XTrans::standard();
        let mut r = Random(99);
        let raw = shifts
            .iter()
            .map(|&(dx, dy)| {
                (0..side * side)
                    .map(|i| {
                        let (x, y) = (i % side, i / side);
                        let v = self
                            .at(x as f64 - dx, y as f64 - dy, cfa.color(x, y) as usize, true)
                            .max(0.);
                        let v = v + if noise {
                            (NOISE.a as f64 * v + NOISE.b as f64).sqrt() * r.normal()
                        } else {
                            0.
                        };
                        (v + BLACK as f64).round().clamp(0., (RANGE + BLACK) as f64) as u16
                    })
                    .collect()
            })
            .collect::<Vec<_>>();
        let names = (0..raw.len()).map(|j| j.to_string()).collect();
        Stack {
            w: side,
            h: side,
            cfa,
            black: [[BLACK; 6]; 6],
            clip: RANGE + BLACK - 0.5,
            range: RANGE,
            skip: [[false; 12]; 12],
            names,
            raw,
            changing: None,
            unsteady: None,
        }
    }
}

pub const SHIFTS: [(f64, f64); 8] = [
    (0., 0.),
    (0.52, 1.31),
    (-1.24, 0.47),
    (1.78, -0.66),
    (2.45, 2.07),
    (-0.73, -1.55),
    (3.11, 0.88),
    (-2.36, 2.62),
];

/// Shifts as they were measured in a set of 20.
pub const TWENTY: [(f64, f64); 20] = [
    (0., 0.),
    (0.02, -0.46),
    (0.01, -0.99),
    (0.53, -0.99),
    (0.51, -0.45),
    (0.53, 0.06),
    (1.02, 0.03),
    (1.52, 0.07),
    (1.54, 0.54),
    (1.04, 0.53),
    (0.5, 0.53),
    (0.52, 1.03),
    (0.48, 1.5),
    (-0.03, 1.54),
    (-0.01, 1.07),
    (-0.03, 0.53),
    (-0.56, 0.51),
    (-1.1, 0.52),
    (-1.12, 0.01),
    (-0.6, 0.01),
];

pub fn warps(s: &Stack, shifts: &[(f64, f64)]) -> Vec<Warp> {
    shifts
        .iter()
        .map(|&(x, y)| {
            let mut w = Warp::zero(s.w, s.h, 1);
            (w.dx[0], w.dy[0]) = (x, y);
            w
        })
        .collect()
}

pub fn setup<'a>(
    s: &'a Stack,
    w: &'a [Warp],
    unit: &'a [Map; 3],
    gains: &'a [[f32; 3]],
) -> Setup<'a> {
    Setup {
        gather: Gather {
            stack: s,
            warps: w,
            gains,
            noise: NOISE,
            fringes: None,
        },
        unit,
        means: unit,
        lambda: [5., 12., 12.],
        steps: 400,
        eps: 0.05,
    }
}

/// Rms and largest error against the truth inside a border of m samples;
/// `keep`: which truths count.
pub fn error(
    p: &[f32],
    t: &Tile,
    scene: &Scene,
    k: usize,
    seen: bool,
    m: usize,
    keep: impl Fn(f64) -> bool,
) -> (f64, f64) {
    let (mut s, mut c, mut worst) = (0., 0., 0f64);
    for y in m..t.n - m {
        for x in m..t.n - m {
            let truth = scene.at(
                t.site((x as i64 + t.ox) as f64),
                t.site((y as i64 + t.oy) as f64),
                k,
                seen,
            );
            if keep(truth) {
                let e = p[y * t.n + x] as f64 - truth;
                (s, c, worst) = (s + e * e, c + 1., worst.max(e.abs()));
            }
        }
    }
    ((s / c).sqrt(), worst)
}

#[derive(Default)]
pub struct Memory(pub Vec<f32>);

impl StripSink for Memory {
    fn write_strip(&mut self, _: usize, _: usize, rgb: &[f32]) -> std::io::Result<()> {
        self.0.extend(rgb);
        Ok(())
    }
}

pub fn whole(
    s: &Stack,
    set: &Setup,
    n: usize,
    stride: usize,
    half: usize,
    view: View,
) -> (Vec<f32>, Stats) {
    let l = Layout::new(s, 2., n, stride, half);
    let mut out = Memory::default();
    let stats = merge(
        set,
        &Optics::new(n, 2., LENS),
        &l,
        [0, 0, 2 * s.w, 2 * s.h],
        view,
        NOISE,
        64,
        &mut out,
        &|_| (),
    )
    .unwrap();
    assert_eq!(out.0.len(), 12 * s.w * s.h);
    (out.0, stats)
}
