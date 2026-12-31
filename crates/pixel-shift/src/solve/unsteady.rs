//! Places where the photos of a set disagree: light that changed or something
//! that moved during the set. There the solve would take the differences
//! between the photos for fine detail (each photo looks at places of its own,
//! so they come out as dots). README, "Places that changed during the set".

use crate::solve::frames::{BLOCK, LEFT_OUT, Map, Noise, Stack};
use crate::solve::warp::Warp;
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};

/// Blocks per side of the squares that are worked on at a time (the warps count
/// as constant inside), and what they need around them.
const CELL: usize = 16;
const AROUND: usize = 1;
/// Reach (photosites) of the kernel for the mean of all photos, and its sigma.
const REACH: usize = 2;
const SIGMA: f64 = 0.7;
/// So much disagreement is normal: this many times what the scatter inside the
/// photos lets expect, plus this part of a photosite's noise variance.
const BY_CHANCE: f32 = 4.;
const HARMLESS: f32 = 1.;
/// The second for what is left after a round: once a place is known to have
/// changed, less is let pass.
const LEFT: f32 = 0.1;
/// What is left of the differences counts this many times as noise: they are
/// alike over many photosites, so they do more harm than noise of the same
/// size.
const COUNTS: f32 = 5.;
/// Positions for the kernel are rounded to 1 / STEPS photosite.
const STEPS: f64 = 64.;
/// `places` names those where the differences exceed the normal by at least
/// this many times a photosite's noise variance, in at least so many blocks.
const TOLD: f32 = 2.;
const LEAST: usize = 4;

/// So often the differences are taken out and measured again: a sharp border
/// between changed and steady light needs more than once.
const ROUNDS: usize = 3;

/// What `measure` finds.
struct Found {
    /// Per color and block: by how much the photos' differences exceed the
    /// normal (variance, RAW units of the first frame). 0 nearly everywhere.
    excess: [Map; 3],
    /// For the blocks where it isn't 0: how much more each photo saw than their
    /// mean, per frame and color.
    more: HashMap<usize, Vec<[f32; 3]>>,
}

/// Takes the differences out of the photos: all get the mean of their light,
/// from block to block without a step. What is left of them (`Stack::unsteady`)
/// counts as noise. Returns the places worth a look, the largest first.
/// `means`: brightness per block, not smoothed.
pub fn even_out(
    s: &mut Stack,
    warps: &[Warp],
    gains: &[[f32; 3]],
    noise: Noise,
    means: &[Map; 3],
) -> Vec<Place> {
    let mut found = measure(s, warps, gains, noise, None);
    let told = places(&found.excess, means, noise);
    let mut all: HashMap<usize, Vec<[f32; 3]>> = HashMap::new();
    for _ in 0..ROUNDS {
        if found.more.is_empty() {
            break;
        }
        take_out(s, warps, gains, &found.more);
        for (&b, more) in &found.more {
            let sum = all.entry(b).or_insert_with(|| vec![[0.; 3]; more.len()]);
            sum.iter_mut()
                .flatten()
                .zip(more.iter().flatten())
                .for_each(|(s, m)| *s += m);
        }
        found = measure(s, warps, gains, noise, Some(&found.more));
    }
    // A border between changed and steady light that is sharper than the blocks
    // leaves differences on both sides of it that cancel in a block's mean:
    // about half of the step from the block before to the one behind.
    let (w, h) = (means[0].w, means[0].h);
    for b in all
        .keys()
        .flat_map(|&b| around(b, w, h, 1))
        .collect::<HashSet<_>>()
    {
        let (x, y) = (b % w, b / w);
        let ends = [
            [y * w + x.saturating_sub(1), y * w + (x + 1).min(w - 1)],
            [y.saturating_sub(1) * w + x, (y + 1).min(h - 1) * w + x],
        ];
        for (k, m) in found.excess.iter_mut().enumerate() {
            let at = |b: usize, j: usize| all.get(&b).map_or(0., |o| o[j][k]);
            let steps = ends
                .iter()
                .flat_map(|e| (0..warps.len()).map(move |j| (at(e[1], j) - at(e[0], j)).powi(2)))
                .sum::<f32>();
            m.v[b] += steps / 4. / warps.len() as f32;
        }
    }
    for m in &mut found.excess {
        m.v.iter_mut().for_each(|v| *v *= COUNTS);
    }
    s.unsteady = Some(found.excess);
    told
}

fn take_out(
    s: &mut Stack,
    warps: &[Warp],
    gains: &[[f32; 3]],
    more: &HashMap<usize, Vec<[f32; 3]>>,
) {
    let (w, h) = (s.w / BLOCK, s.h / BLOCK);
    let mut blocks: Vec<usize> = more.keys().flat_map(|&b| around(b, w, h, 1)).collect();
    blocks.sort_unstable();
    blocks.dedup();
    let (cfa, clip, width, height) = (&s.cfa, s.clip, s.w, s.h);
    s.raw.par_iter_mut().enumerate().for_each(|(j, raw)| {
        for &b in &blocks {
            let (u0, v0) = ((b % w * BLOCK) as f64, (b / w * BLOCK) as f64);
            let (dx, dy) = warps[j].at(u0, v0);
            let range = |a: f64, len: usize| {
                (a.ceil().max(0.) as usize).min(len)
                    ..((a + BLOCK as f64).ceil().max(0.) as usize).min(len)
            };
            for y in range(v0 + dy, height) {
                for x in range(u0 + dx, width) {
                    let r = &mut raw[y * width + x];
                    if *r == LEFT_OUT || *r as f32 >= clip {
                        continue;
                    }
                    // straight lines between the middles of the blocks
                    let k = cfa.color(x, y) as usize;
                    let (px, py) = (
                        (x as f64 - dx + 0.5) / BLOCK as f64 - 0.5,
                        (y as f64 - dy + 0.5) / BLOCK as f64 - 0.5,
                    );
                    let (ix, iy) = (px.floor(), py.floor());
                    let (a, b) = ((px - ix) as f32, (py - iy) as f32);
                    let at = |i: f64, q: f64| {
                        if i < 0. || q < 0. || i >= w as f64 {
                            0.
                        } else {
                            more.get(&(q as usize * w + i as usize))
                                .map_or(0., |m| m[j][k])
                        }
                    };
                    let v = (at(ix, iy) * (1. - a) + at(ix + 1., iy) * a) * (1. - b)
                        + (at(ix, iy + 1.) * (1. - a) + at(ix + 1., iy + 1.) * a) * b;
                    *r = (*r as f32 - v * gains[j][k])
                        .round()
                        .clamp(1., clip.floor() - 1.) as u16;
                }
            }
        }
    });
}

/// The blocks up to `far` from b.
fn around(b: usize, w: usize, h: usize, far: usize) -> impl Iterator<Item = usize> {
    let (x, y) = (b % w, b / w);
    (y.saturating_sub(far)..(y + far + 1).min(h))
        .flat_map(move |y| (x.saturating_sub(far)..(x + far + 1).min(w)).map(move |x| y * w + x))
}

/// From the differences of the photos to their mean, whose own mean over 3 x 3
/// blocks should be the same in all photos. `only`: look only near these
/// blocks.
fn measure(
    s: &Stack,
    warps: &[Warp],
    gains: &[[f32; 3]],
    noise: Noise,
    only: Option<&HashMap<usize, Vec<[f32; 3]>>>,
) -> Found {
    let (w, h) = (s.w / BLOCK, s.h / BLOCK);
    let across = w.div_ceil(CELL);
    let mut cells: Vec<usize> = match only {
        None => (0..across * h.div_ceil(CELL)).collect(),
        Some(o) => o
            .keys()
            .flat_map(|&b| around(b, w, h, 2))
            .map(|b| b / w / CELL * across + b % w / CELL)
            .collect(),
    };
    cells.sort_unstable();
    cells.dedup();
    let all: Vec<_> = cells
        .par_iter()
        .map(|c| {
            cell(
                s,
                warps,
                gains,
                noise,
                if only.is_some() { LEFT } else { HARMLESS },
                c % across * CELL,
                c / across * CELL,
            )
        })
        .collect();
    let near: Option<HashSet<usize>> =
        only.map(|o| o.keys().flat_map(|&b| around(b, w, h, 2)).collect());
    let mut found = Found {
        excess: [0, 1, 2].map(|_| Map {
            w,
            h,
            v: vec![0.; w * h],
        }),
        more: HashMap::new(),
    };
    for (c, blocks) in cells.iter().zip(all) {
        for (i, (excess, more)) in blocks.into_iter().enumerate() {
            let (x, y) = (c % across * CELL + i % CELL, c / across * CELL + i / CELL);
            if x < w
                && y < h
                && excess != [0.; 3]
                && near.as_ref().is_none_or(|n| n.contains(&(y * w + x)))
            {
                (0..3).for_each(|k| found.excess[k].v[y * w + x] = excess[k]);
                found.more.insert(y * w + x, more);
            }
        }
    }
    found
}

/// Per block of a cell: excess, and what each photo saw more than the mean (if
/// there is an excess).
type Block = ([f32; 3], Vec<[f32; 3]>);

fn cell(
    s: &Stack,
    warps: &[Warp],
    gains: &[[f32; 3]],
    noise: Noise,
    harmless: f32,
    bx: usize,
    by: usize,
) -> Vec<Block> {
    let n = CELL + 2 * AROUND;
    // the cell and what is around it, in photosites of the reference frame; the
    // mean needs a border of its own
    let (side, edge) = (n * BLOCK, REACH + 1);
    let (x0, y0) = (
        (bx * BLOCK) as f64 - (AROUND * BLOCK) as f64,
        (by * BLOCK) as f64 - (AROUND * BLOCK) as f64,
    );
    let m = side + 2 * edge;
    let mid = (side / 2) as f64;
    // every photosite: color, frame, place, value, clipped?
    let each = |f: &mut dyn FnMut(usize, usize, f64, f64, f32, bool)| {
        for (j, (raw, warp)) in s.raw.iter().zip(warps).enumerate() {
            let (dx, dy) = warp.at(x0 + mid, y0 + mid);
            let range = |a: f64, len: usize| {
                (a.ceil().max(0.) as usize).min(len)
                    ..((a + side as f64).ceil().max(0.) as usize).min(len)
            };
            for y in range(y0 + dy, s.h) {
                for x in range(x0 + dx, s.w) {
                    let r = raw[y * s.w + x];
                    if r != LEFT_OUT && !s.skip[y % 12][x % 12] {
                        let k = s.cfa.color(x, y) as usize;
                        let clipped = r as f32 >= s.clip;
                        let v = if clipped {
                            s.range
                        } else {
                            r as f32 - s.black[y % 6][x % 6]
                        };
                        f(
                            k,
                            j,
                            x as f64 - dx - x0,
                            y as f64 - dy - y0,
                            v / gains[j][k],
                            clipped,
                        );
                    }
                }
            }
        }
    };
    // mean of all photos at each photosite
    let mut mean = vec![[[0f32; 2]; 3]; m * m];
    let table: Vec<[f32; 2 * REACH + 1]> = (0..=STEPS as usize)
        .map(|i| {
            std::array::from_fn(|q| {
                (-(q as f64 - REACH as f64 - (i as f64 / STEPS - 0.5)).powi(2)
                    / (2. * SIGMA * SIGMA))
                    .exp() as f32
            })
        })
        .collect();
    each(&mut |k, _, x, y, v, _| {
        let (px, py) = (x + edge as f64, y + edge as f64);
        let (ix, iy) = (px.round() as usize, py.round() as usize);
        let g = |i: usize, p: f64| &table[((p - i as f64 + 0.5) * STEPS).round() as usize];
        let (gx, gy) = (g(ix, px), g(iy, py));
        for (q, b) in gy.iter().enumerate() {
            for (p, a) in gx.iter().enumerate() {
                let o = &mut mean[(iy + q - REACH) * m + ix + p - REACH][k];
                (o[0], o[1]) = (o[0] + a * b, o[1] + a * b * v);
            }
        }
    });
    // per block, frame and color: how many, sum of the differences and of their
    // squares
    let frames = s.raw.len();
    let mut sums = vec![[0f32; 3]; n * n * frames * 3];
    let mut level = vec![[0f32; 2]; n * n * 3];
    each(&mut |k, j, x, y, v, clipped| {
        let (px, py) = (x + edge as f64, y + edge as f64);
        let (ix, iy) = (px as usize, py as usize);
        let (a, b) = ((px - ix as f64) as f32, (py - iy as f64) as f32);
        let at = |i: usize, w: f32| {
            let [n, v] = mean[i][k];
            [w * n, w * v]
        };
        let i = iy * m + ix;
        let near = [
            at(i, (1. - a) * (1. - b)),
            at(i + 1, a * (1. - b)),
            at(i + m, (1. - a) * b),
            at(i + m + 1, a * b),
        ];
        let (c, t) = near.iter().fold((0., 0.), |s, q| (s.0 + q[0], s.1 + q[1]));
        let t = t / c;
        // a clipped one saw at least its value
        let d = if clipped { (v - t).max(0.) } else { v - t };
        let block = (y as usize / BLOCK).min(n - 1) * n + (x as usize / BLOCK).min(n - 1);
        let o = &mut sums[(block * frames + j) * 3 + k];
        *o = [o[0] + 1., o[1] + d, o[2] + d * d];
        let l = &mut level[block * 3 + k];
        *l = [l[0] + 1., l[1] + t];
    });
    let mut out: Vec<Block> = vec![([0.; 3], vec![]); CELL * CELL];
    for (i, (excess, more)) in out.iter_mut().enumerate() {
        let at = (i / CELL + AROUND) * n + i % CELL + AROUND;
        for (k, excess) in excess.iter_mut().enumerate() {
            let mut own = vec![];
            let (mut scatter, mut count) = (0f32, 0f32);
            for j in 0..frames {
                let mut t = [0f32; 3];
                for (d, w) in [
                    (-1, -1, 1.),
                    (0, -1, 2.),
                    (1, -1, 1.),
                    (-1, 0, 2.),
                    (0, 0, 4.),
                    (1, 0, 2.),
                    (-1, 1, 1.),
                    (0, 1, 2.),
                    (1, 1, 1.),
                ]
                .map(|(x, y, w)| (y * n as i32 + x, w))
                {
                    let q = &sums[((at as i32 + d) as usize * frames + j) * 3 + k];
                    t.iter_mut().zip(q).for_each(|(t, q)| *t += w * q);
                }
                if t[0] > 16. {
                    own.push((j, t[1] / t[0]));
                    (scatter, count) = (scatter + t[2] - t[1] * t[1] / t[0], count + t[0]);
                }
            }
            if own.len() < 3 {
                continue;
            }
            let f = own.len() as f32;
            let mid = own.iter().map(|v| v.1).sum::<f32>() / f;
            let between = own.iter().map(|v| (v.1 - mid).powi(2)).sum::<f32>() / (f - 1.);
            // the nine blocks count as much as 16^2 / 36 equal ones; `count`
            // has each photosite with its weight
            let chance = scatter / count / (count / f * 16. / 36.);
            let [c, l] = level[at * 3 + k];
            let normal = BY_CHANCE * chance + harmless * noise.var(l / c.max(1.));
            if between > normal {
                *excess = between - normal;
                more.resize(frames, [0.; 3]);
                // little at the limit, all from twice the normal on
                let part = (between / normal - 1.).min(1.);
                own.iter().for_each(|&(j, v)| more[j][k] = part * (v - mid));
            }
        }
    }
    out
}

/// A place where the photos disagree, in photosites of the reference frame.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Place {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
    /// How many blocks of 6 x 6 photosites.
    pub blocks: usize,
    /// How much the photos differ there at most (standard deviation), in units
    /// of a photosite's noise.
    pub worst: f32,
}

/// Blocks up to two apart belong together.
fn places(excess: &[Map; 3], means: &[Map; 3], noise: Noise) -> Vec<Place> {
    let (w, h) = (excess[0].w, excess[0].h);
    let mut by: Vec<f32> = (0..w * h)
        .map(|i| {
            (0..3)
                .map(|k| excess[k].v[i] / noise.var(means[k].v[i]))
                .fold(0., f32::max)
        })
        .collect();
    let mut found = vec![];
    for i in 0..w * h {
        if by[i] < TOLD {
            continue;
        }
        let (mut todo, mut blocks, mut worst) = (vec![i], 0, 0f32);
        let mut ends = [w, h, 0, 0];
        worst = worst.max(std::mem::take(&mut by[i]));
        while let Some(i) = todo.pop() {
            let (x, y) = (i % w, i / w);
            blocks += 1;
            ends = [
                ends[0].min(x),
                ends[1].min(y),
                ends[2].max(x + 1),
                ends[3].max(y + 1),
            ];
            for y in y.saturating_sub(2)..(y + 3).min(h) {
                for x in x.saturating_sub(2)..(x + 3).min(w) {
                    if by[y * w + x] >= TOLD {
                        worst = worst.max(std::mem::take(&mut by[y * w + x]));
                        todo.push(y * w + x);
                    }
                }
            }
        }
        if blocks >= LEAST {
            let [x, y, x1, y1] = ends.map(|v| v * BLOCK);
            found.push(Place {
                x,
                y,
                w: x1 - x,
                h: y1 - y,
                blocks,
                worst: (worst + HARMLESS).sqrt(),
            });
        }
    }
    found.sort_by_key(|p| std::cmp::Reverse(p.blocks));
    found
}
