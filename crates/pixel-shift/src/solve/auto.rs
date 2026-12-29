//! Noise and smoothness from the frames themselves: about 5 % of the photosites
//! are left out of the solve and then predicted.

use crate::solve::frames::Noise;
use crate::solve::samples::{Gather, Pick, Samples, Tile};
use crate::solve::solver::{Optics, View};
use crate::solve::tile::{Setup, Worker};
use rayon::prelude::*;
use std::sync::Arc;

/// One left-out photosite: predicted value, squared error, squared slope of the
/// picture there (RAW units), `Stack::coarser` of its frame.
type Miss = [f32; 4];

fn var(noise: Noise, p: f32, coarser: f32) -> f32 {
    noise.amplified(coarser).var(p)
}

fn misses(g: &Gather, o: &Optics, t: &Tile, k: usize, seen: &[f32]) -> Vec<Miss> {
    let (mut s, mut c) = (Samples::default(), Samples::default());
    s.collect(g, t, k, Pick::Held, false, &mut c);
    // the outermost photosites lean on the tile's empty border
    let edge = |at: u32| {
        let (x, y) = (at as usize % t.n, at as usize / t.n);
        x.min(y) >= 24 && x.max(y) + 28 < t.n
    };
    (0..g.warps.len())
        .flat_map(|j| {
            (s.first[j]..s.first[j + 1]).map(move |i| (i, g.stack.coarser(j, g.gains[j][k])))
        })
        .filter(|&(i, _)| edge(s.at[i]))
        .map(|(i, c)| {
            let [p, gx, gy] = s.slope(&o.table, t.n, seen, i);
            [p, (p - s.v[i]).powi(2), gx * gx + gy * gy, c]
        })
        .collect()
}

/// Fits squared error = a * signal + b + c * slope^2 (c takes the errors of the
/// model and of the registration), twice reweighted.
fn fit_noise(m: &[Miss], first: Noise) -> Option<Noise> {
    let mut now = [first.a as f64, first.b as f64, 0.];
    for round in 0..6 {
        let (mut n, mut g, mut count) = ([0f64; 9], [0f64; 3], 0);
        for &[p, e, s, c] in m {
            let x = [(p.max(0.) * c) as f64, (c * c) as f64, s as f64];
            let v = (0..3).map(|i| now[i] * x[i]).sum::<f64>().max(5.);
            // leave out the wild ones (dust, reflections); 25 = five sigma
            if round > 0 && e as f64 > 25. * v {
                continue;
            }
            count += 1;
            let w = 1. / (v * v);
            for i in 0..3 {
                g[i] += w * x[i] * e as f64;
                for j in 0..3 {
                    n[3 * i + j] += w * x[i] * x[j];
                }
            }
        }
        if count < 500 {
            return None;
        }
        for i in 0..3 {
            n[4 * i] *= 1. + 1e-9;
        }
        let r = crate::solve::warp::cholesky(3, &n, &g)?;
        now = [r[0].max(0.01), r[1], r[2].max(0.)];
    }
    Some(Noise {
        a: now[0] as f32,
        b: now[1] as f32,
    })
}

#[derive(serde::Serialize)]
pub struct Choice {
    pub noise: Noise,
    pub lambda: [f32; 3],
    /// Tried values and mean squared error in units of the noise variance, per
    /// color.
    pub tried: Vec<(f32, [f64; 3])>,
}

pub const TRIED: [f32; 8] = [0.3, 1.25, 5., 10., 20., 40., 80., 320.];

/// Picks lambda per color on the given tiles. The unit maps must be the
/// brightness (Prior::Signal).
pub fn choose(s: &Setup, o: &Arc<Optics>, tiles: &[Tile]) -> Choice {
    let jobs: Vec<(usize, usize)> = (0..tiles.len())
        .flat_map(|t| (0..3).map(move |k| (t, k)))
        .collect();
    // per job and lambda: the misses
    let all: Vec<(usize, Vec<Vec<Miss>>)> = jobs
        .par_iter()
        .map_init(
            || Worker::new(o),
            |w, &(t, k)| {
                let mut seen = vec![0.; tiles[t].n * tiles[t].n];
                let per = TRIED
                    .iter()
                    .rev()
                    .enumerate()
                    .map(|(i, &l)| {
                        let s = Setup {
                            gather: Gather { ..s.gather },
                            unit: s.unit,
                            means: s.means,
                            lambda: [l; 3],
                            steps: s.steps,
                            eps: s.eps,
                        };
                        w.solve(&s, &tiles[t], k, Pick::Fit, i > 0);
                        w.view(View::Seen, &mut seen);
                        misses(&s.gather, o, &tiles[t], k, &seen)
                    })
                    .collect();
                (k, per)
            },
        )
        .collect();
    let mid: Vec<Miss> = all
        .iter()
        .flat_map(|(_, p)| p[TRIED.len() / 2].iter().copied())
        .collect();
    let noise = fit_noise(&mid, s.gather.noise).unwrap_or(s.gather.noise);
    let mut tried: Vec<(f32, [f64; 3])> = TRIED.iter().map(|&l| (l, [0.; 3])).collect();
    let mut lambda = [20f32; 3];
    for k in 0..3 {
        for (i, t) in tried.iter_mut().enumerate() {
            let (mut sum, mut n) = (0f64, 0f64);
            for (_, p) in all.iter().filter(|a| a.0 == k) {
                for &[p, e, _, c] in &p[TRIED.len() - 1 - i] {
                    // capped, so that a speck of dust does not decide
                    sum += (e / var(noise, p, c)).min(50.) as f64;
                    n += 1.;
                }
            }
            t.1[k] = if n > 0. { sum / n } else { 0. };
        }
        let best = (0..tried.len())
            .min_by(|&a, &b| tried[a].1[k].total_cmp(&tried[b].1[k]))
            .unwrap();
        let x: Vec<f64> = TRIED.iter().map(|l| (*l as f64).ln()).collect();
        lambda[k] = if best == 0 || best + 1 == x.len() {
            TRIED[best]
        } else {
            // lowest point of the parabola through the best value and its
            // neighbors
            let y: Vec<f64> = tried.iter().map(|t| t.1[k]).collect();
            let (a, b, c) = (best - 1, best, best + 1);
            let (p, q) = ((x[b] - x[a]) * (y[b] - y[c]), (x[b] - x[c]) * (y[b] - y[a]));
            let d = p - q;
            if d.abs() < 1e-30 {
                TRIED[best]
            } else {
                (x[b] - 0.5 * ((x[b] - x[a]) * p - (x[b] - x[c]) * q) / d).exp() as f32
            }
        };
    }
    Choice {
        noise,
        lambda,
        tried,
    }
}
