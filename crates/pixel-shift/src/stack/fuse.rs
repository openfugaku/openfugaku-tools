//! Putting together: a Laplacian pyramid. At each level and place the pictures
//! count by their detail there, by the depth map and by what the next finer
//! level chose.

use crate::stack::judge::Weights;
use crate::stack::noise::Noise;
use crate::stack::plane::{Plane, blur, down, each_row, up_into};
use rayon::prelude::*;

pub const LEVELS: usize = 4;
/// Variance of the noise at every level, per color, for noise of variance 1 in
/// the picture.
const LEVEL_GAIN: [[f32; 3]; LEVELS] = [
    [0.428_416_04, 0.428_416_04, 0.195_360_88],
    [0.243_075_85, 0.243_075_85, 0.285_081_68],
    [0.080_152_93, 0.080_152_93, 0.151_816_37],
    [0.021_335_315, 0.021_335_315, 0.047_640_27],
];
/// Blur of the energy at every level.
const VOTE: f64 = 1.2;
/// Weight = (energy / noise + FLOOR) ^ POWER x depth map.
const FLOOR: f32 = 3.;
const POWER: i32 = 5;
/// What a level leaves to pictures the finer one next to it didn't choose.
const LOOSE: f32 = 0.05;
/// What the depth map leaves to the pictures it doesn't name (it gives 1 to the
/// one it does); beside white and where light spills nearly nothing: there it
/// alone chooses, for all levels alike.
const FREE: f32 = 1.;
const FREE_ZONE: f32 = 1e-4;
/// After the blurs a zone of 1 is 1 or a little less; energies of millions
/// would count then.
const ROUNDING: f32 = 1e-5;
/// No pixel leaves the range of the lined up pictures by more than so many
/// times the noise.
const RANGE_NOISE: f32 = 1.5;

/// The differences of a picture to itself at half size, LEVELS times, and what
/// is left.
fn laplacian(a: Plane) -> Vec<Plane> {
    let mut out = vec![a];
    for l in 0..LEVELS {
        let next = down(&out[l]);
        up_into(&next, &mut out[l], |v, u| v - u);
        out.push(next);
    }
    out
}

/// Detail of the evened picture at every level, over the noise's.
fn energies(x: &[Plane; 3], noise: &[Noise; 3]) -> Vec<Plane> {
    let mut out: Vec<Plane> = vec![];
    for (k, (x, n)) in x.iter().zip(noise).enumerate() {
        let even = Plane {
            w: x.w,
            h: x.h,
            v: x.v.iter().map(|v| n.even(*v)).collect(),
        };
        let levels = laplacian(even);
        for (l, e) in levels.into_iter().take(LEVELS).enumerate() {
            let part = 1. / (3. * LEVEL_GAIN[l][k]);
            if k == 0 {
                out.push(e.map(|v| v * v * part));
            } else {
                out[l]
                    .v
                    .iter_mut()
                    .zip(&e.v)
                    .for_each(|(o, v)| *o += v * v * part);
            }
        }
    }
    out.iter().map(|e| blur(e, VOTE)).collect()
}

/// 1 where it is meant to be.
fn cleaned(zone: Plane) -> Plane {
    zone.map(|z| if z > 1. - ROUNDING { 1. } else { z })
}

/// How much a picture counts before its detail is looked at; `named`: how much
/// the depth map means it.
#[inline(always)]
fn before(named: f32, light: f32, zone: f32) -> f32 {
    light * named + light * (FREE * (1. - zone) + FREE_ZONE * zone)
}

/// How much its detail adds to that.
#[inline(always)]
fn by_detail(energy: f32, light: f32, zone: f32) -> f32 {
    ((energy * light * (1. - zone) + FLOOR) * 1e-4).powi(POWER)
}

struct One {
    /// Differences, per color and level.
    parts: [Vec<Plane>; 3],
    energy: Vec<Plane>,
    /// How much it counts before its detail is looked at.
    prior: Plane,
    light: Plane,
    /// What it counts, of 1: at the level before; at first, for the finest one,
    /// not yet divided by the sum.
    chosen: Plane,
}

/// The lined up pictures as one, three colors.
pub fn fuse(
    pictures: Vec<[Plane; 3]>,
    noise: &[Noise; 3],
    depth: &Plane,
    weights: Weights,
) -> [Plane; 3] {
    let Weights {
        light,
        zone,
        finest,
    } = weights;
    let mut zone = cleaned(zone);
    let (w, h) = (depth.w, depth.h);
    // the range of the pictures, with room for the noise
    let mut range: Vec<[Plane; 2]> = (0..3)
        .map(|_| {
            [
                Plane::of(w, h, f32::INFINITY),
                Plane::of(w, h, f32::NEG_INFINITY),
            ]
        })
        .collect();
    range.par_iter_mut().enumerate().for_each(|(k, [lo, hi])| {
        for y in 0..h {
            let (lo, hi) = (lo.row_mut(y), hi.row_mut(y));
            for x in &pictures {
                for ((l, g), v) in lo.iter_mut().zip(hi.iter_mut()).zip(x[k].row(y)) {
                    (*l, *g) = (if *v < *l { *v } else { *l }, if *v > *g { *v } else { *g });
                }
            }
            lo.iter_mut()
                .for_each(|v| *v -= RANGE_NOISE * (noise[k].a + noise[k].b * *v).sqrt());
            hi.iter_mut()
                .for_each(|v| *v += RANGE_NOISE * (noise[k].a + noise[k].b * *v).sqrt());
        }
    });

    let mut all: Vec<One> = pictures
        .into_par_iter()
        .zip(light)
        .zip(finest)
        .enumerate()
        .map(|(i, ((x, light), [own_light, own_zone]))| {
            let mut energy = energies(&x, noise);
            let named = |d: f32| (1. - (d - i as f32).abs()).max(0.);
            // the finest level has a light and a zone of its own
            let own_zone = cleaned(own_zone);
            let mut chosen = std::mem::take(&mut energy[0]);
            for (((c, l), d), z) in chosen
                .v
                .iter_mut()
                .zip(&own_light.v)
                .zip(&depth.v)
                .zip(&own_zone.v)
            {
                *c = (before(named(*d), *l, *z) + 1e-12) * by_detail(*c, *l, *z);
            }
            drop((own_light, own_zone));
            let mut prior = Plane::new(w, h);
            for (((p, l), d), z) in prior.v.iter_mut().zip(&light.v).zip(&depth.v).zip(&zone.v) {
                *p = before(named(*d), *l, *z);
            }
            One {
                parts: x.map(laplacian),
                energy,
                prior,
                light,
                chosen,
            }
        })
        .collect();

    let mut levels: Vec<[Plane; 3]> = vec![];
    for l in 0..=LEVELS {
        if l > 0 {
            zone = cleaned(down(&zone));
        }
        all.par_iter_mut().filter(|_| l > 0).for_each(|o| {
            (o.prior, o.light) = (down(&o.prior), down(&o.light));
            let mut weight = Plane {
                w: zone.w,
                h: zone.h,
                v: o.prior.v.iter().map(|p| p + 1e-12).collect(),
            };
            if l < LEVELS {
                let energy = std::mem::take(&mut o.energy[l]);
                for (((p, e), g), z) in weight
                    .v
                    .iter_mut()
                    .zip(&energy.v)
                    .zip(&o.light.v)
                    .zip(&zone.v)
                {
                    *p *= by_detail(*e, *g, *z);
                }
            }
            // what the finer level chose here counts as well
            let finer = down(&o.chosen);
            weight
                .v
                .iter_mut()
                .zip(&finer.v)
                .for_each(|(p, f)| *p *= f + LOOSE);
            o.chosen = weight;
        });
        let mut sum = Plane::new(zone.w, zone.h);
        each_row(true, &mut sum.v, zone.w, |y, out| {
            all.iter().for_each(|o| {
                out.iter_mut()
                    .zip(o.chosen.row(y))
                    .for_each(|(s, v)| *s += v)
            });
            out.iter_mut().for_each(|s| *s = 1. / *s);
        });
        all.par_iter_mut()
            .for_each(|o| o.chosen.v.iter_mut().zip(&sum.v).for_each(|(c, s)| *c *= s));
        let mut out: Vec<Plane> = (0..3).map(|_| Plane::new(zone.w, zone.h)).collect();
        out.par_iter_mut().enumerate().for_each(|(k, out)| {
            for y in 0..out.h {
                let to = out.row_mut(y);
                all.iter().for_each(|o| {
                    to.iter_mut()
                        .zip(o.parts[k][l].row(y).iter().zip(o.chosen.row(y)))
                        .for_each(|(t, (v, c))| *t += v * c)
                });
            }
        });
        all.iter_mut()
            .for_each(|o| o.parts.iter_mut().for_each(|p| p[l] = Plane::default()));
        levels.push(out.try_into().unwrap());
    }
    drop(all);

    let mut done = levels.pop().unwrap();
    while let Some(mut finer) = levels.pop() {
        finer
            .par_iter_mut()
            .zip(&done)
            .for_each(|(f, d)| up_into(d, f, |v, u| v + u));
        done = finer;
    }
    done.par_iter_mut().zip(&range).for_each(|(d, [lo, hi])| {
        d.v.iter_mut()
            .zip(lo.v.iter().zip(&hi.v))
            .for_each(|(v, (l, h))| *v = v.max(*l).min(*h))
    });
    done
}
