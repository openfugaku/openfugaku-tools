//! The size of the picture changes with the focus, so some positions don't
//! reach the edge of the one in the middle. Drawn stacks with a known answer:
//! near things at all four edges, sharp in the first position only, which sees
//! the least there.

use crate::common::*;
use fujimod_pixel_shift::stack::Options;
use fujimod_pixel_shift::stack::plane::{Plane, blur};
use fujimod_pixel_shift::stack::warp::{Map, moved};

const W: usize = 900;
const H: usize = 640;
/// What is drawn goes on so far beyond the frame.
const M: usize = 60;
/// The size changes so much from position to position.
const STEP: f64 = 0.002;
/// So wide are the near things at the edges, as far as the frame goes.
const NEAR: f32 = 90.;
/// So far inside of its edge a position has to be used (px).
const CLEAR: f64 = 8.;

struct Drawn {
    pictures: Vec<Vec<u16>>,
    /// Point of the middle picture -> point of every picture.
    maps: Vec<Map>,
    /// Everything sharp, one color.
    truth: Plane,
}

/// `each`: how much one position more blurs (px); `spots`: strong small things
/// all over, not only texture.
fn draw(n: usize, each: f64, step: f64, spots: bool) -> Drawn {
    let (w, h) = (W + 2 * M, H + 2 * M);
    let mut d = Dice(4711);
    let mut noise = |s: f64| {
        let mut p = Plane::new(w, h);
        p.v.iter_mut().for_each(|v| *v = d.roll() - 0.5);
        let p = blur(&p, s);
        let sd = (p.v.iter().map(|v| v * v).sum::<f32>() / p.v.len() as f32).sqrt();
        p.map(|v| v / sd)
    };
    let (fine, rough, coarse) = (noise(1.1), noise(3.), noise(14.));
    let mut sharp = Plane::new(w, h);
    for (i, v) in sharp.v.iter_mut().enumerate() {
        *v = 14000. * (1. + 0.12 * fine.v[i] + 0.12 * rough.v[i] + 0.12 * coarse.v[i]).max(0.1);
    }
    if spots {
        for _ in 0..900 {
            let (x, y, r, v) = (
                d.roll() * w as f32,
                d.roll() * h as f32,
                1.5 + d.roll() * 3.,
                if d.roll() < 0.5 { 2500. } else { 42000. },
            );
            for q in (y - r) as usize..((y + r) as usize + 2).min(h) {
                for p in (x - r) as usize..((x + r) as usize + 2).min(w) {
                    let on = (r + 0.5 - (p as f32 - x).hypot(q as f32 - y)).clamp(0., 1.);
                    let o = &mut sharp.v[q * w + p];
                    *o = on * v + (1. - on) * *o;
                }
            }
        }
        sharp = blur(&sharp, 0.6);
    }
    let soft: Vec<Plane> = (0..n)
        .map(|k| {
            if k == 0 {
                sharp.clone()
            } else {
                blur(&sharp, k as f64 * each)
            }
        })
        .collect();
    // 0 at the edges, the farthest in the middle of the picture
    let depth = |x: usize, y: usize| {
        let edge = |i: usize, n: usize| (i as f32 - M as f32).min((n - 1 - i) as f32 - M as f32);
        ((edge(x, w).min(edge(y, h)) - NEAR) / (H as f32 / 2. - NEAR)).clamp(0., 1.)
            * (n - 1) as f32
    };
    let center = [(W as f64 - 1.) / 2., (H as f64 - 1.) / 2.];
    let mut maps = vec![];
    let pictures = (0..n)
        .map(|i| {
            let far = (n / 2) as f64 - i as f64;
            // the first position shows everything largest, so its frame ends
            // before the one of the middle; a little turn and shift
            let (size, turn, shift) =
                ((1. + step).powf(far), 1e-5 * far, [0.25 * far, -0.15 * far]);
            let (c, s) = (size * turn.cos(), size * turn.sin());
            let at = |r: usize, a: f64, b: f64| {
                [a, b, center[r] + shift[r] - a * center[0] - b * center[1]]
            };
            maps.push([at(0, c, -s), at(1, s, c)]);
            // from its pixels to what is drawn
            let det = c * c + s * s;
            let back = |r: usize, a: f64, b: f64| {
                [
                    a,
                    b,
                    center[r] + M as f64 - a * (center[0] + shift[0]) - b * (center[1] + shift[1]),
                ]
            };
            let to = [back(0, c / det, s / det), back(1, -s / det, c / det)];
            let mut seen = Vec::with_capacity(w * h * 3);
            for y in 0..h {
                for x in 0..w {
                    let off = (depth(x, y) - i as f32).abs().min((n - 1) as f32 - 0.001);
                    let (k, f) = (off as usize, off.fract());
                    let v = soft[k].v[y * w + x] * (1. - f) + soft[k + 1].v[y * w + x] * f;
                    seen.extend([v as u16; 3]);
                }
            }
            let read = |a: [usize; 4]| {
                Ok((a[1]..a[1] + a[3])
                    .flat_map(|y| seen[(y * w + a[0]) * 3..][..a[2] * 3].iter().copied())
                    .collect())
            };
            let [p, _, _] = moved(read, [w, h], &to, [0, 0, W, H]).unwrap();
            p.v.iter()
                .flat_map(|v| [0.6, 1., 0.35].map(|c| v * c))
                .map(|v| {
                    (v + (d.roll() + d.roll() - 1.) * 2.4 * (250. + 0.5 * v).sqrt())
                        .clamp(0., 65535.) as u16
                })
                .collect()
        })
        .collect();
    let mut truth = Plane::new(W, H);
    (0..H).for_each(|y| {
        truth
            .row_mut(y)
            .copy_from_slice(&sharp.row(y + M)[M..M + W])
    });
    Drawn {
        pictures,
        maps,
        truth,
    }
}

/// How far from the edge of picture m a place of the middle one is; negative:
/// outside.
fn inside(m: &Map, x: usize, y: usize) -> f64 {
    let at = |r: usize| m[r][0] * x as f64 + m[r][1] * y as f64 + m[r][2];
    let (x, y) = (at(0), at(1));
    x.min((W - 1) as f64 - x).min(y).min((H - 1) as f64 - y)
}

/// Mean error of the green, in counts of the level of what is there, on the
/// square root (0..255).
fn error(px: &[u16], truth: &Plane, on: impl Fn(usize, usize) -> bool) -> f64 {
    let (mut sum, mut n) = (0f64, 0);
    for y in 0..H {
        for x in (0..W).filter(|x| on(*x, y)) {
            let eye = |v: f32| (v.max(0.) / 65535.).sqrt() * 255.;
            sum += ((eye(px[(y * W + x) * 3 + 1] as f32) - eye(truth.v[y * W + x])) as f64).powi(2);
            n += 1;
        }
    }
    (sum / n as f64).sqrt()
}

/// Where a position has no pixels, its mirrored ones must not be seen: the
/// result there has to be as good as the sharpest picture that has some, less
/// the soft transition.
#[test]
#[cfg_attr(debug_assertions, ignore = "slow without optimization")]
fn nothing_mirrored_at_the_edges() {
    let mut bad = vec![];
    // the last one misses as many pixels as a fifth of a full stack at full
    // size
    for (n, each, step) in [
        (8, 0.5, STEP),
        (15, 0.3, STEP),
        (30, 0.2, STEP),
        (30, 0.2, 0.006),
    ] {
        let s = draw(n, each, step, true);
        let refs: Vec<&[u16]> = s.pictures.iter().map(|p| &p[..]).collect();
        let out = run(
            &refs,
            [W, H],
            &Options {
                line_up_whole: true,
                ..options()
            },
        )
        .unwrap();
        // for every place the first picture whose edge is at least CLEAR away,
        // lined up with the true maps
        let mut best = vec![0u16; W * H * 3];
        for (i, (p, m)) in s.pictures.iter().zip(&s.maps).enumerate().rev() {
            let least = if i == n / 2 { 0. } else { CLEAR };
            let read = |a: [usize; 4]| {
                Ok((a[1]..a[1] + a[3])
                    .flat_map(|y| p[(y * W + a[0]) * 3..][..a[2] * 3].iter().copied())
                    .collect())
            };
            let x = moved(read, [W, H], m, [0, 0, W, H]).unwrap();
            for (i, b) in best
                .as_chunks_mut::<3>()
                .0
                .iter_mut()
                .enumerate()
                .filter(|(i, _)| inside(m, i % W, i / W) >= least)
            {
                (0..3).for_each(|k| b[k] = x[k].v[i] as u16);
            }
        }
        // outside of the first picture; just inside of its edge; the near
        // things farther in
        let first = |x: usize, y: usize| inside(&s.maps[0], x, y);
        let zones: [(&str, &dyn Fn(usize, usize) -> bool); 3] = [
            ("outside", &|x, y| first(x, y) < 0.),
            ("rim", &|x, y| (0. ..40.).contains(&first(x, y))),
            ("near", &|x, y| (40. ..60.).contains(&first(x, y))),
        ];
        let mut line = format!(
            "{n} positions, {:.1} px missing at the sides:",
            -first(0, H / 2)
        );
        for (name, on) in zones {
            let on = |x: usize, y: usize| on(x, y);
            let (got, can) = (error(&out.px, &s.truth, on), error(&best, &s.truth, on));
            line += &format!("  {name} {got:.2} (sharpest real one {can:.2})");
            if got > can * 1.05 + 0.1 {
                bad.push(format!(
                    "{n} positions, {name}: {got:.2}, possible {can:.2}"
                ));
            }
        }
        // the depth map doesn't name a position that sees nothing
        let blind = (0..W * H)
            .filter(|i| {
                s.maps
                    .get(out.depth[*i].round() as usize)
                    .is_some_and(|m| inside(m, i % W, i / W) < -1.)
            })
            .count();
        println!("{line}  depth names a blind one at {blind} places");
        if blind > 0 {
            bad.push(format!(
                "{n} positions: the depth map names one without pixels at {blind} places"
            ));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// Parts and threads, where positions end.
#[test]
#[cfg_attr(debug_assertions, ignore = "slow without optimization")]
fn parts_and_threads_at_the_edges() {
    let s = draw(8, 0.5, 0.01, true);
    let refs: Vec<&[u16]> = s.pictures.iter().map(|p| &p[..]).collect();
    let o = |tile, threads| Options {
        line_up_whole: true,
        tile: Some(tile),
        threads,
        ..options()
    };
    let whole = run(&refs, [W, H], &o(1024, 3)).unwrap();
    for (tile, threads) in [(1024, 1), (128, 3), (256, 2)] {
        let other = run(&refs, [W, H], &o(tile, threads)).unwrap();
        let off = most(&whole.px, &other.px);
        println!("parts of {tile}, {threads} threads: {off} of 65535 off at most");
        assert!(off <= if tile == 1024 { 0 } else { 2 });
        assert!(
            whole
                .depth
                .iter()
                .zip(&other.depth)
                .all(|(a, b)| (a - b).abs() < 1e-3)
        );
    }
}

/// Sizes multiply. Added up, the corners of the outermost of 30 positions are
/// 0.25 px off in this small picture, 3.4 px in one of 12480 x 8320.
#[test]
#[cfg_attr(debug_assertions, ignore = "slow without optimization")]
fn sizes_multiply() {
    let mut bad = vec![];
    for (n, each, most) in [(8, 0.5, 0.03), (15, 0.3, 0.06), (30, 0.2, 0.15)] {
        let s = draw(n, each, STEP, false);
        let refs: Vec<&[u16]> = s.pictures.iter().map(|p| &p[..]).collect();
        let out = run(
            &refs,
            [W, H],
            &Options {
                line_up_whole: true,
                ..options()
            },
        )
        .unwrap();
        let corner = |a: &Map, b: &Map| {
            [
                (0., 0.),
                (W as f64, 0.),
                (0., H as f64),
                (W as f64, H as f64),
            ]
            .map(|(x, y)| {
                let off = |r: usize| {
                    (a[r][0] - b[r][0]) * x + (a[r][1] - b[r][1]) * y + a[r][2] - b[r][2]
                };
                off(0).hypot(off(1))
            })
            .into_iter()
            .fold(0., f64::max)
        };
        let off: Vec<f64> = out
            .found
            .maps
            .iter()
            .zip(&s.maps)
            .map(|(a, b)| corner(a, b))
            .collect();
        let worst = off.iter().copied().fold(0., f64::max);
        println!(
            "{n} positions: corners off by {worst:.3} px at most; first {:.3}, last {:.3}",
            off[0],
            off[n - 1]
        );
        if worst > most {
            bad.push(format!("{n} positions: {worst:.3} px"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// Evenly gray, every position 1 % brighter than the one before: the places
/// where they end don't show.
#[test]
fn no_line_where_a_position_ends() {
    let s = draw(5, 0.5, 0.01, false);
    let mut d = Dice(9);
    let pictures: Vec<Vec<u16>> = s
        .pictures
        .iter()
        .enumerate()
        .map(|(i, p)| {
            // texture at the right for lining up, the rest is even
            let level = 14000. * (1. + 0.01 * i as f32);
            p.iter()
                .enumerate()
                .map(|(at, v)| {
                    if at / 3 % W < W / 2 {
                        (level + (d.roll() - 0.5) * 60.) as u16
                    } else {
                        *v
                    }
                })
                .collect()
        })
        .collect();
    let refs: Vec<&[u16]> = pictures.iter().map(|p| &p[..]).collect();
    let out = run(
        &refs,
        [W, H],
        &Options {
            line_up_whole: true,
            ..options()
        },
    )
    .unwrap();
    let mean: Vec<f64> = (0..W / 2 - 60)
        .map(|x| {
            (100..H - 100)
                .map(|y| out.px[(y * W + x) * 3 + 1] as f64)
                .sum::<f64>()
                / (H - 200) as f64
        })
        .collect();
    let step = mean
        .windows(2)
        .map(|m| (m[1] / m[0] - 1.).abs() * 100.)
        .fold(0., f64::max);
    // with a hard edge it is 0.43 %
    println!("largest step from column to column: {step:.3} %");
    assert!(step < 0.2, "{step}");
}
