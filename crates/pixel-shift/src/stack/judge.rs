//! Which picture is sharp where: detail, the depth map, and the places beside
//! light that is far brighter, where detail misleads. All pictures here are
//! lined up; a "part" is a piece of the whole with a margin.

use crate::stack::noise::{MIX, Noise, WHITE};
use crate::stack::plane::{
    Plane, blur, dilate, down, each_row, erode, gradient, grow, resize, shrink,
};
use rayon::prelude::*;

/// Depth map: detail between these two blurs, and the energy of the noise in
/// it.
const BANDS: [(f64, f64, f32); 2] = [(0.7, 1.8, 0.090_708_59), (1.8, 4., 0.037_998_35)];
/// Its energy over areas of this blur, with this weight.
const AREAS: [(f64, f32); 2] = [(3., 1.), (9., 0.15)];
/// Energy this many times the noise's own above the least sharp picture counts
/// as half sure.
const SURE: f32 = 1.35;
pub const FILL_SCALE: usize = 8;
/// Bright points up to this radius (px).
const POINT: usize = 14;
const LIGHT_POWER: i32 = 20;
/// Light spills this far (px); its mean over this blur.
const SPILL: usize = 40;
const SPILL_AREA: f64 = 5.;
const SPILL_POWER: i32 = 6;
/// Darker than this share of the brightest around: can have spilled light on
/// it.
const DARK: f32 = 0.4;
/// A picture so much farther than the bright side of a dark place (in pictures)
/// begins to see past it, one picture more does.
const PAST: f32 = 0.5;
const LITTLE: f32 = WHITE * 0.002;

/// Energy of the fine detail of an evened gray picture, less the noise's, over
/// the spread the noise alone would give it.
pub fn detail(gray: &Plane) -> Plane {
    // the energies of the bands are added first: the areas are the same for all
    let mut soft = blur(gray, BANDS[0].0);
    let mut energy = Plane::new(gray.w, gray.h);
    for (_, wide, own) in BANDS {
        let softer = blur(gray, wide);
        for ((e, a), b) in energy.v.iter_mut().zip(&soft.v).zip(&softer.v) {
            *e += (a - b) * (a - b) / own;
        }
        soft = softer;
    }
    let less: f32 = AREAS.iter().map(|a| a.1 * BANDS.len() as f32).sum();
    let [near, far] = AREAS.map(|(s, _)| blur(&energy, s));
    near.with(&far, |a, b| AREAS[0].1 * a + AREAS[1].1 * b - less)
}

/// Depth in pictures (0 ..= n - 1) and how sure (0 ..= 1).
pub fn depth_map(energy: &[Plane]) -> (Plane, Plane) {
    let (w, h, n) = (energy[0].w, energy[0].h, energy.len());
    let (mut depth, mut sure) = (Plane::new(w, h), Plane::new(w, h));
    depth
        .v
        .par_chunks_mut(w)
        .zip(sure.v.par_chunks_mut(w))
        .enumerate()
        .for_each(|(y, (depth, sure))| {
            let e: Vec<&[f32]> = energy.iter().map(|e| e.row(y)).collect();
            let (mut best, mut most, mut least) = (vec![0u32; w], e[0].to_vec(), e[0].to_vec());
            for (i, e) in e.iter().enumerate().skip(1) {
                for x in 0..w {
                    let v = e[x];
                    best[x] = if v > most[x] { i as u32 } else { best[x] };
                    most[x] = if v > most[x] { v } else { most[x] };
                    least[x] = if v < least[x] { v } else { least[x] };
                }
            }
            for x in 0..w {
                let b = best[x] as usize;
                let mut at = b as f32;
                if n > 2 {
                    // at the ends of the stack the curve through the last three
                    // pictures; two pictures have none
                    let c = b.clamp(1, n - 2);
                    let [l, m, r] = [c - 1, c, c + 1].map(|i| (e[i][x].max(0.) + 1.).ln());
                    let bend = l - 2. * m + r;
                    if bend < -1e-6 {
                        at = (c as f32 + (l - r) / (2. * bend))
                            .clamp(at - 0.5, at + 0.5)
                            .clamp(0., (n - 1) as f32);
                    }
                }
                depth[x] = at;
                let above = (most[x] - least[x].max(0.)).max(0.);
                sure[x] = above * above / (above * above + SURE * SURE);
            }
        });
    (depth, sure)
}

/// depth x sure and sure, FILL_SCALE times smaller -> depth around every place.
/// Coarse to fine; the only step that needs the whole picture.
pub fn fill_small(depth: Plane, sure: Plane) -> Plane {
    let mut steps = vec![(depth, sure)];
    while steps.last().is_some_and(|s| s.0.w.min(s.0.h) > 3) {
        let (d, c) = steps.last().unwrap();
        steps.push((down(d), down(c)));
    }
    let (d, c) = steps.last().unwrap();
    let mut around = Plane::of(
        d.w,
        d.h,
        d.v.iter().sum::<f32>() / (c.v.iter().sum::<f32>() + 1e-9),
    );
    for (d, c) in steps.iter().rev() {
        around = resize(&around, d.w, d.h);
        around
            .v
            .iter_mut()
            .zip(d.v.iter().zip(&c.v))
            .for_each(|(a, (d, c))| *a = (d + 0.03 * *a) / (c + 0.03));
    }
    around
}

/// Unsure places get the depth of sure ones around. area: where this part is in
/// the whole.
pub fn filled(mut depth: Plane, sure: &Plane, around: &Plane, area: [usize; 4]) -> Plane {
    let around = grow(around, FILL_SCALE, area);
    depth
        .v
        .iter_mut()
        .zip(&sure.v)
        .zip(&around.v)
        .for_each(|((d, s), a)| *d = s * *d + (1. - s) * a);
    depth
}

/// What `weights` needs of one picture.
pub struct Look {
    gray: Plane,
    steep: Plane,
    light: Plane,
}

impl Look {
    pub fn new(x: &[Plane; 3]) -> Self {
        let mut gray = Plane::new(x[0].w, x[0].h);
        for (((g, a), b), c) in gray.v.iter_mut().zip(&x[0].v).zip(&x[1].v).zip(&x[2].v) {
            *g = (a + b + c) * (1. / 3.);
        }
        let edges = gradient(&gray);
        let steep = Plane {
            w: gray.w,
            h: gray.h,
            v: dilate(&edges.v, gray.w, POINT),
        };
        drop(edges);
        Self {
            steep: blur(&steep, 3.),
            light: blur(&gray, POINT as f64 / 2.).map(|v| v + LITTLE),
            gray,
        }
    }
}

pub fn evened_gray(x: &[Plane; 3], noise: &[Noise; 3]) -> Plane {
    let mut out = Plane::new(x[0].w, x[0].h);
    for ((x, n), m) in x.iter().zip(noise).zip(MIX) {
        out.v
            .iter_mut()
            .zip(&x.v)
            .for_each(|(o, v)| *o += m * n.even(*v));
    }
    out
}

/// Pixels that are cut off at white in at least one picture and color.
pub fn clipped(pictures: &[&[Plane; 3]]) -> Vec<u8> {
    let w = pictures[0][0].w;
    let mut out = vec![0u8; pictures[0][0].v.len()];
    each_row(true, &mut out, w, |y, out| {
        for p in pictures.iter().flat_map(|x| x.iter()) {
            out.iter_mut()
                .zip(p.row(y))
                .for_each(|(o, v)| *o |= (*v > WHITE * 0.97) as u8);
        }
    });
    out
}

fn wide(a: &[u8], w: usize, r: usize, soft: f64) -> Plane {
    blur(
        &Plane {
            w,
            h: a.len() / w,
            v: dilate(a, w, r).into_iter().map(|v| v as f32).collect(),
        },
        soft,
    )
}

/// What `weights` finds.
pub struct Weights {
    /// How much each picture may count, 0..1, 1 nearly everywhere.
    pub light: Vec<Plane>,
    /// Where the depth map alone chooses.
    pub zone: Plane,
    /// The same two for the finest detail, per picture; empty without a depth
    /// map.
    pub finest: Vec<[Plane; 2]>,
}

/// How much each picture may count, and where the depth map alone chooses. A
/// little out of focus a point cut off at white is bigger, as steep, and has
/// more detail than the sharp one, so it would win and glow. There the picture
/// counts in which the point is steep and takes the least room. Beside
/// something far brighter its light spills over the darker place in the
/// pictures that are out of focus, and the slope of it looks like detail. There
/// the picture counts that is darkest as a whole: defocus alone keeps the mean
/// light of a place, spilled light adds to it. depth: None while the depth map
/// is made. With it the finest detail gets rules of its own (`finest`).
pub fn weights(mut looks: Vec<Look>, clipped: &[u8], depth: Option<&Plane>) -> Weights {
    let (w, h) = (looks[0].gray.w, looks[0].gray.h);
    // steepness: 1 in the steepest picture and those near it
    let mut most = Plane::new(w, h);
    each_row(true, &mut most.v, w, |y, out| {
        looks.iter().for_each(|l| {
            out.iter_mut()
                .zip(l.steep.row(y))
                .for_each(|(o, v)| *o = o.max(*v))
        })
    });
    looks.par_iter_mut().for_each(|l| {
        for (s, m) in l.steep.v.iter_mut().zip(&most.v) {
            // evenly white or black in all pictures: nothing to choose
            *s = if *m > 0. {
                ((*s / m - 0.4) / 0.2).clamp(1e-6, 1.)
            } else {
                1.
            };
        }
    });
    drop(most);

    let any = clipped.contains(&1);
    let near = any.then(|| {
        let large = dilate(&dilate(&erode(clipped, w, POINT), w, POINT), w, POINT / 2);
        let points: Vec<u8> = clipped
            .iter()
            .zip(&large)
            .map(|(c, l)| c & (1 - l))
            .collect();
        wide(&points, w, POINT, 3.)
    });
    let mut out: Vec<Plane> = match &near {
        Some(near) if near.v.iter().any(|v| *v > 0.) => {
            let mut least = Plane::of(w, h, f32::INFINITY);
            each_row(true, &mut least.v, w, |y, out| {
                for l in &looks {
                    out.iter_mut()
                        .zip(l.light.row(y).iter().zip(l.steep.row(y)))
                        .for_each(|(o, (l, s))| *o = o.min(l / s));
                }
            });
            let one = |l: &Look| {
                let mut out = Plane::of(w, h, 1.);
                for (i, o) in out.v.iter_mut().enumerate() {
                    let n = near.v[i];
                    if n > 0. {
                        *o = 1.
                            - n * (1.
                                - l.steep.v[i]
                                    * (least.v[i] / l.light.v[i]).min(1.).powi(LIGHT_POWER));
                    }
                }
                out
            };
            looks.par_iter().map(one).collect()
        }
        _ => looks.iter().map(|_| Plane::of(w, h, 1.)).collect(),
    };
    looks.iter_mut().for_each(|l| l.light = Plane::default());

    let bright = depth.map(|d| (d, bright_side(&looks, d), out.clone()));
    let mut zone = spill(&looks, &mut out, depth.is_none());
    drop(looks);
    let white = near.map(|near| near.with(&wide(clipped, w, SPILL / 2, 4.), f32::max));
    let finest = bright.map_or(vec![], |(depth, bright, before)| {
        finest(depth, &bright, before, &out, &zone, white.as_ref())
    });
    if let Some(white) = &white {
        zone = zone.with(white, f32::max);
    }
    out.par_iter_mut()
        .for_each(|o| o.v.iter_mut().for_each(|v| *v = v.clamp(1e-9, 1.)));
    Weights {
        light: out,
        zone,
        finest,
    }
}

/// Dark places beside something bright, finest detail only. If the bright thing
/// is the nearer one (yarn above felt), the pictures farther than it show the
/// dark ground, under an even veil of its light: their finest detail is right,
/// only their brightness isn't. If the bright thing is the farther one (a wire
/// before a light wall), they show it through the dark thing. So a picture
/// counts there as without spilled light if it is farther than everything
/// bright around, or named by the depth map; the others as in `spill`. before,
/// after: how much the pictures count without and with `spill`.
fn finest(
    depth: &Plane,
    bright: &Plane,
    mut before: Vec<Plane>,
    after: &[Plane],
    beside: &Plane,
    white: Option<&Plane>,
) -> Vec<[Plane; 2]> {
    before
        .par_drain(..)
        .zip(after)
        .enumerate()
        .map(|(i, (mut light, after))| {
            let mut zone = Plane::new(depth.w, depth.h);
            for x in 0..zone.v.len() {
                let named = 1. - (depth.v[x] - i as f32).abs();
                let past = (i as f32 - bright.v[x] - PAST).max(named).clamp(0., 1.);
                light.v[x] = (past * light.v[x] + (1. - past) * after.v[x]).clamp(1e-9, 1.);
                zone.v[x] = (beside.v[x] * (1. - past)).max(white.map_or(0., |w| w.v[x]));
            }
            [light, zone]
        })
        .collect()
}

/// The largest of all pictures, four times smaller, and that as far as light
/// spills.
fn brightest(looks: &[Look]) -> (Plane, Plane) {
    let small: Vec<Plane> = looks.par_iter().map(|l| shrink(&l.gray, 4)).collect();
    let small = small
        .into_iter()
        .reduce(|a, b| a.with(&b, f32::max))
        .unwrap();
    let around = Plane {
        w: small.w,
        h: small.h,
        v: dilate(&small.v, small.w, SPILL / 4),
    };
    (small, around)
}

/// The farthest depth of what is bright, as far around as light spills. (Not a
/// mean: around thin dark things the depth map is theirs for some pixels more.)
fn bright_side(looks: &[Look], depth: &Plane) -> Plane {
    let (small, around) = brightest(looks);
    let mut far = shrink(depth, 4);
    far.v
        .iter_mut()
        .zip(small.v.iter().zip(&around.v))
        .for_each(|(d, (s, a))| *d = if *s > DARK * a { *d } else { 0. });
    let far = Plane {
        v: dilate(&far.v, far.w, SPILL / 4),
        ..far
    };
    grow(&blur(&far, 2.), 4, [0, 0, depth.w, depth.h])
}

/// Multiplies `out` by how much the pictures count in dark places beside bright
/// ones; returns where that is. strict: also at the rim of those places, where
/// they are only partly dark. The edge of a defocused light has thousands of
/// times the energy of any detail there, so a part of its weight would still be
/// enough to win the depth map.
fn spill(looks: &[Look], out: &mut [Plane], strict: bool) -> Plane {
    let (w, h) = (looks[0].gray.w, looks[0].gray.h);
    let around = grow(&blur(&brightest(looks).1, 3.), 4, [0, 0, w, h]);
    // the dark side: dark in at least one of the pictures whose edges are steep
    // (a white edge moves outwards when it is out of focus)
    let mut dark = Plane::new(w, h);
    each_row(true, &mut dark.v, w, |y, out| {
        for l in looks {
            for ((o, s), (g, a)) in out
                .iter_mut()
                .zip(l.steep.row(y))
                .zip(l.gray.row(y).iter().zip(around.row(y)))
            {
                *o = if *s > 0.9 && *g < DARK * a { 1. } else { *o };
            }
        }
    });
    if !dark.v.iter().any(|v| *v > 0.) {
        return dark;
    }
    let share = blur(&dark, SPILL_AREA);
    let light: Vec<Plane> = looks
        .par_iter()
        .map(|l| {
            let lit = Plane {
                w,
                h,
                v: l.gray.v.iter().zip(&dark.v).map(|(g, d)| g * d).collect(),
            };
            blur(&lit, SPILL_AREA).with(&share, |l, s| l / (s + 1e-3) + LITTLE)
        })
        .collect();
    let mut least = Plane::of(w, h, f32::INFINITY);
    each_row(true, &mut least.v, w, |y, out| {
        light.iter().for_each(|l| {
            out.iter_mut()
                .zip(l.row(y))
                .for_each(|(o, v)| *o = o.min(*v))
        })
    });
    let mut beside = blur(&dark, 0.7);
    beside
        .v
        .iter_mut()
        .zip(least.v.iter().zip(&around.v))
        .for_each(|(b, (l, a))| {
            *b *= if *a > 0. {
                (1.5 - l / a * 5.).clamp(0., 1.)
            } else {
                0.
            }
        });
    out.par_iter_mut().zip(&light).for_each(|(o, light)| {
        for (i, o) in o.v.iter_mut().enumerate() {
            let b = beside.v[i];
            if b > 0. {
                let less = least.v[i] / light.v[i];
                *o *= if strict {
                    less.powf(SPILL_POWER as f32 * b)
                } else {
                    1. - b * (1. - less.powi(SPILL_POWER))
                };
            }
        }
    });
    beside
}
