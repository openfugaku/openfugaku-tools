//! The whole picture from overlapping tiles, written strip by strip.

use crate::solve::frames::{Noise, Stack};
use crate::solve::samples::{Pick, Tile};
use crate::solve::solver::{Optics, View};
use crate::solve::tile::{Setup, Took, Worker};
use fujimod_multishot::merge::StripSink;
use rayon::prelude::*;
use std::io;
use std::sync::Arc;

#[derive(Clone, Copy, Debug)]
pub struct Layout {
    /// Transform size and distance of the tiles, in picture samples.
    pub n: usize,
    pub stride: usize,
    /// Neighboring tiles fade into each other over 2 * half samples around
    /// their border.
    pub half: usize,
    /// Size of the whole picture (tiles are placed on it, whatever region is
    /// written).
    pub width: usize,
    pub height: usize,
    pub scale: f64,
}

impl Layout {
    pub fn new(s: &Stack, scale: f64, n: usize, stride: usize, half: usize) -> Self {
        assert!(stride + 2 * half + 24 <= n, "tiles must overlap");
        Self {
            n,
            stride,
            half,
            width: (s.w as f64 * scale).round() as usize,
            height: (s.h as f64 * scale).round() as usize,
            scale,
        }
    }
    fn tile(&self, i: usize, j: usize) -> Tile {
        let m = ((self.n - self.stride) / 2) as i64;
        Tile {
            n: self.n,
            ox: (i * self.stride) as i64 - m,
            oy: (j * self.stride) as i64 - m,
            scale: self.scale,
        }
    }
    /// Tiles that touch [a, b) of an axis of `len` samples.
    fn range(&self, a: usize, b: usize, len: usize) -> std::ops::Range<usize> {
        let last = len.div_ceil(self.stride) - 1;
        (a.saturating_sub(self.half) / self.stride).min(last)
            ..((b - 1 + self.half) / self.stride).min(last) + 1
    }
    /// Weight of tile i at sample p of an axis of `len` samples (neighbors add
    /// up to 1).
    fn weight(&self, i: usize, p: usize, len: usize) -> f32 {
        let last = len.div_ceil(self.stride) - 1;
        let rise = |d: i64| {
            if d >= self.half as i64 {
                1.
            } else if d < -(self.half as i64) {
                0.
            } else {
                (0.5 + 0.5
                    * ((d as f64 + 0.5) / self.half as f64 * std::f64::consts::FRAC_PI_2).sin())
                    as f32
            }
        };
        let (a, b) = (
            p as i64 - (i * self.stride) as i64,
            ((i + 1) * self.stride) as i64 - 1 - p as i64,
        );
        (if i == 0 { 1. } else { rise(a) }).min(if i == last { 1. } else { rise(b) })
    }
}

/// Neighboring tiles compared where they overlap, as they are written (cut off
/// at black and white).
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct Seams {
    /// Largest difference, in units of one photosite's noise at that
    /// brightness.
    pub worst: f32,
    /// Where (picture sample) and in which color.
    pub at: [usize; 3],
    pub rms: f64,
    count: f64,
    /// How many differ by more than 1/4, 1/2, 1 and 2 noise units.
    pub over: [u64; 4],
}

impl Seams {
    fn add(&mut self, a: f32, b: f32, range: f32, noise: Noise, [x, y, k]: [usize; 3]) {
        let (a, b) = (a.clamp(0., range), b.clamp(0., range));
        let d = (a - b).abs() / noise.var((a + b) / 2.).sqrt();
        if d > self.worst {
            (self.worst, self.at) = (d, [x, y, k]);
        }
        self.rms += (d * d) as f64;
        self.count += 1.;
        for (o, l) in self.over.iter_mut().zip([0.25, 0.5, 1., 2.]) {
            *o += (d > l) as u64;
        }
    }
}

#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct Stats {
    pub tiles: usize,
    pub seams: Seams,
    /// Largest remaining error of the normal equations.
    pub left: f64,
    pub mean_steps: f64,
    pub most_steps: usize,
    /// The tile (column, row) and color that took them.
    pub slowest: [usize; 3],
    /// Largest change by the last ten steps of any tile, in noise units.
    pub change: f32,
    pub clipped_sites: usize,
}

/// Solves the region (x, y, w, h in picture samples) and hands it to the sink,
/// 1.0 = white level.
#[allow(clippy::too_many_arguments)]
pub fn merge(
    s: &Setup,
    o: &Arc<Optics>,
    l: &Layout,
    region: [usize; 4],
    view: View,
    noise: Noise,
    strip: usize,
    sink: &mut dyn StripSink,
    say: &dyn Fn(String),
) -> io::Result<Stats> {
    let [x0, y0, w, h] = region;
    let (cols, rows) = (l.range(x0, x0 + w, l.width), l.range(y0, y0 + h, l.height));
    let mut stats = Stats::default();
    let range = s.gather.stack.range;
    // rows of the picture not yet written: strips have a fixed height
    let (mut ready, mut written) = (Vec::<f32>::new(), 0);
    let mut carry: Vec<f32> = vec![];
    for j in rows.clone() {
        let jobs: Vec<(usize, usize)> = cols
            .clone()
            .flat_map(|i| (0..3).map(move |k| (i, k)))
            .collect();
        // this row of tiles covers these picture rows
        let top = if j == rows.start {
            y0
        } else {
            (j * l.stride - l.half).max(y0)
        };
        let end = if j + 1 == rows.end {
            y0 + h
        } else {
            ((j + 1) * l.stride + l.half).min(y0 + h)
        };
        let b = l.stride + 2 * l.half;
        let solved: Vec<(Vec<f32>, Took)> = jobs
            .par_iter()
            .map_init(
                || (Worker::new(o), vec![0f32; l.n * l.n]),
                |(wk, out), &(i, k)| {
                    let took = wk.solve(s, &l.tile(i, j), k, Pick::All, false);
                    wk.view(view, out);
                    let m = (l.n - l.stride) / 2 - l.half;
                    (
                        (m..m + b)
                            .flat_map(|y| out[y * l.n + m..][..b].iter().copied())
                            .collect(),
                        took,
                    )
                },
            )
            .collect();
        stats.tiles += cols.len();
        for ((_, t), &(i, k)) in solved.iter().zip(&jobs) {
            if t.steps > stats.most_steps {
                stats.slowest = [i, j, k];
            }
            stats.mean_steps += t.steps as f64;
            stats.most_steps = stats.most_steps.max(t.steps);
            stats.change = stats.change.max(t.change);
            stats.left = stats.left.max(t.left);
            stats.clipped_sites += t.clipped;
        }
        // side by side
        let mut band = vec![0f32; w * (end - top) * 3];
        let lines: Vec<Seams> = band
            .par_chunks_mut(w * 3)
            .enumerate()
            .map(|(r, line)| {
                let y = top + r;
                // the first row of tiles has no border above the picture
                let ty = (y + l.half).wrapping_sub(j * l.stride);
                let mut seams = Seams::default();
                for (c, i) in cols.clone().enumerate() {
                    let from = (i * l.stride).saturating_sub(l.half).max(x0);
                    let to = ((i + 1) * l.stride + l.half).min(x0 + w);
                    for x in from..to {
                        let a = l.weight(i, x, l.width);
                        let tx = x + l.half - i * l.stride;
                        for k in 0..3 {
                            let v = solved[3 * c + k].0[ty * b + tx];
                            line[3 * (x - x0) + k] += a * v;
                            if a > 0.
                                && a < 1.
                                && c + 1 < cols.len()
                                && x + l.half >= (i + 1) * l.stride
                            {
                                let q = solved[3 * (c + 1) + k].0[ty * b + tx - l.stride];
                                seams.add(v, q, range, noise, [x, y, k]);
                            }
                        }
                    }
                }
                seams
            })
            .collect();
        for q in lines {
            merge_seams(&mut stats.seams, q);
        }
        // onto the row above
        if j > rows.start {
            for (r, (line, above)) in band
                .chunks_exact_mut(w * 3)
                .zip(carry.chunks_exact(w * 3))
                .enumerate()
            {
                let a = l.weight(j, top + r, l.height);
                for (i, (v, u)) in line.iter_mut().zip(above).enumerate() {
                    stats
                        .seams
                        .add(*v, *u, range, noise, [x0 + i / 3, top + r, i % 3]);
                    *v = *v * a + u * (1. - a);
                }
            }
        }
        let keep = if j + 1 == rows.end {
            end
        } else {
            ((j + 1) * l.stride).saturating_sub(l.half).max(top)
        };
        carry = band.split_off((keep - top) * w * 3);
        ready.extend(band.iter().map(|v| v / range));
        while ready.len() >= strip * w * 3 || (j + 1 == rows.end && !ready.is_empty()) {
            let n = (ready.len() / (w * 3)).min(strip);
            sink.write_strip(written, n, &ready[..n * w * 3])?;
            written += n;
            ready.drain(..n * w * 3);
        }
        say(format!(
            "{} of {} rows of tiles",
            j + 1 - rows.start,
            rows.len()
        ));
    }
    stats.mean_steps /= (3 * stats.tiles) as f64;
    stats.seams.rms = (stats.seams.rms / stats.seams.count.max(1.)).sqrt();
    Ok(stats)
}

fn merge_seams(a: &mut Seams, b: Seams) {
    if b.worst > a.worst {
        (a.worst, a.at) = (b.worst, b.at);
    }
    a.rms += b.rms;
    a.count += b.count;
    a.over.iter_mut().zip(b.over).for_each(|(a, b)| *a += b);
}
