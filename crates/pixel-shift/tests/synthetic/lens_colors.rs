//! Color fringes and the blur of red and blue, found and taken out.

use crate::scene::{BLACK, LENS, NOISE, RANGE, Random, SHIFTS, Scene, error, setup, warps, whole};
use fujimod_multishot::xtrans::XTrans;
use fujimod_pixel_shift::solve::blur::Shape;
use fujimod_pixel_shift::solve::frames::{Map, Stack};
use fujimod_pixel_shift::solve::fringes::{AT, Fringes, Law};
use fujimod_pixel_shift::solve::samples::{Gather, Pick, Tile};
use fujimod_pixel_shift::solve::solver::{Optics, View};
use fujimod_pixel_shift::solve::tile::{Prior, Setup, Worker, units};
use fujimod_pixel_shift::solve::{blur, fringes};
use rayon::prelude::*;
use std::f64::consts::TAU;

/// A gray scene (all colors show the same detail) through a lens with fringes,
/// w x h photosites.
fn through_the_lens(scene: &Scene, w: usize, h: usize, lens: &Fringes) -> Stack {
    let cfa = XTrans::standard();
    let raw = SHIFTS
        .iter()
        .enumerate()
        .map(|(j, &(dx, dy))| {
            (0..h)
                .into_par_iter()
                .flat_map_iter(|y| {
                    let mut r = Random((j * h + y) as u64 * 7919 + 1);
                    (0..40).for_each(|_| _ = r.flat());
                    (0..w)
                        .map(|x| {
                            let k = cfa.color(x, y) as usize;
                            let (sx, sy) = lens.shift(k, x as f64, y as f64);
                            // the detail of green, at the brightness of color k
                            let v = scene
                                .at(x as f64 - sx - dx, y as f64 - sy - dy, 1, true)
                                .max(0.)
                                * scene.level[k]
                                / scene.level[1];
                            ((v + (NOISE.a as f64 * v + NOISE.b as f64).sqrt() * r.normal()
                                + BLACK as f64)
                                .round())
                            .clamp(0., (RANGE + BLACK) as f64) as u16
                        })
                        .collect::<Vec<_>>()
                })
                .collect()
        })
        .collect::<Vec<Vec<u16>>>();
    let names = (0..raw.len()).map(|j| j.to_string()).collect();
    Stack {
        w,
        h,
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

/// Law from its shifts (px outwards) at half way to the corner, three quarters
/// and the corner.
fn law(f: &Fringes, at: [f64; 3], k: [f64; 2]) -> Law {
    let (r, mut m) = ([0.5f64, 0.75, 1.], vec![0.; 9]);
    let mut g = vec![0.; 3];
    for (r, want) in r.iter().zip(at) {
        let x = [*r, r.powi(3), r.powi(5)];
        for i in 0..3 {
            g[i] += x[i] * want;
            (0..3).for_each(|j| m[3 * i + j] += x[i] * x[j]);
        }
    }
    let c = fujimod_pixel_shift::solve::warp::cholesky(3, &m, &g).unwrap();
    Law {
        c: [0, 1, 2].map(|i| c[i] / f.corner),
        k,
        q: [0.; 2],
    }
}

/// The camera's values for a lens, as a RAF holds them.
const FROM_FILE: [f64; 29] = [
    416.6, 0.3535, 0.5, 0.6127, 0.707, 0.7908, 0.8662, 0.9352, 1., 1.0606, 3.66e-4, 4.58e-4,
    3.97e-4, 3.97e-4, 4.27e-4, 3.97e-4, 3.66e-4, 2.75e-4, 2.75e-4, -4.88e-4, -4.27e-4, -3.97e-4,
    -3.66e-4, -3.66e-4, -3.97e-4, -4.88e-4, -4.88e-4, -4.88e-4, 416.6,
];

fn find(s: &Stack, prior: &Fringes) -> (Fringes, [Option<fringes::Found>; 3]) {
    let (w, gains) = (warps(s, &SHIFTS), vec![[1.; 3]; 8]);
    let unit = units(s, &Map::means(s, 0, 16.), NOISE, 2., Prior::Signal);
    let (n, scale) = (320, 2.);
    let tiles = fringes::tiles(s, &Map::means(s, 0, 0.)[1], n, scale);
    let (law, found, _) = fringes::measure(
        &setup(s, &w, &unit, &gains),
        &Optics::new(n, scale, LENS),
        &tiles,
        prior,
        false,
        &|m| println!("{m}"),
    );
    (law, found)
}

#[test]
#[cfg_attr(debug_assertions, ignore = "slow without optimization")]
fn finds_the_color_fringes_and_takes_them_out() {
    let (w, h) = (900, 600);
    let scene = Scene::new(23, vec![]);
    let none = Fringes::none(w, h);
    let mut lens = none;
    // about as in a real lens, and not what the file says
    (lens.law[0], lens.law[2]) = (
        law(&none, [-0.05, -0.4, -2.], [0.05, -0.08]),
        law(&none, [0.6, 1.7, 3.8], [-0.1, 0.05]),
    );
    let s = through_the_lens(&scene, w, h, &lens);
    let (got, found) = find(&s, &Fringes::from_file(&FROM_FILE, w, h).unwrap());
    for k in [0, 2] {
        let f = found[k].as_ref().unwrap();
        for (i, r) in AT.into_iter().enumerate() {
            let (a, b) = (got.outward(k, r), lens.outward(k, r));
            assert!(
                (a - b).abs() < 0.05,
                "color {k} at {r}: {a:.3} instead of {b:.3}"
            );
            assert!(
                (a - b).abs() < 4. * f.sigma[i] + 0.01 && f.sigma[i] < 0.3,
                "color {k} at {r}: {a:.3} instead of {b:.3}, uncertainty {:.3}",
                f.sigma[i]
            );
        }
        assert!((0..2).all(|i| (got.law[k].k[i] - lens.law[k].k[i]).abs() < 0.05));
    }
    // the picture in the upper left corner, against the scene as green would
    // show it, with the fringes left in and taken out; and a lens without any
    let plain = through_the_lens(&scene, w, h, &none);
    let t = Tile {
        n: 256,
        ox: -8,
        oy: -8,
        scale: 2.,
    };
    let mut p = vec![0.; t.n * t.n];
    let mut worker = Worker::new(&Optics::new(t.n, 2., LENS));
    let mut miss = |s: &Stack, k: usize, f: Option<&Fringes>| {
        let (w, gains) = (warps(s, &SHIFTS), vec![[1.; 3]; 8]);
        let unit = units(s, &Map::means(s, 0, 16.), NOISE, 2., Prior::Signal);
        let set = setup(s, &w, &unit, &gains);
        let set = Setup {
            gather: Gather {
                fringes: f,
                ..set.gather
            },
            ..set
        };
        worker.solve(&set, &t, k, Pick::All, false);
        worker.view(View::Seen, &mut p);
        // [inside, the outermost 3 px of the frame]
        let (mut sum, mut count) = ([0.; 2], [0.; 2]);
        for y in 8..t.n - 30 {
            for x in 8..t.n - 30 {
                let truth = scene.at(
                    t.site((x as i64 + t.ox) as f64),
                    t.site((y as i64 + t.oy) as f64),
                    1,
                    true,
                ) * scene.level[k]
                    / scene.level[1];
                let i = if x.min(y) >= 30 {
                    0
                } else if x.min(y) < 14 {
                    1
                } else {
                    continue;
                };
                sum[i] += (p[y * t.n + x] as f64 - truth).powi(2);
                count[i] += 1.;
            }
        }
        [f64::sqrt(sum[0] / count[0]), f64::sqrt(sum[1] / count[1])]
    };
    for k in [0, 2] {
        let (left, out, best) = (
            miss(&s, k, None),
            miss(&s, k, Some(&got)),
            miss(&plain, k, None),
        );
        println!(
            "color {k}: rms error in the corner {:.1} with fringes, {:.1} without, {:.1} with a \
             lens that has none; at the frame's edge {:.1}, {:.1}, {:.1}",
            left[0], out[0], best[0], left[1], out[1], best[1]
        );
        assert!(
            out[0] < 1.05 * best[0] && left[0] > 3. * best[0],
            "color {k}: {left:?} {out:?} {best:?}"
        );
        // there blue has no photosites and follows green
        assert!(
            out[1] < 0.06 * scene.level[k] && out[1] < 0.6 * left[1],
            "color {k}, edge of the frame: {left:?} {out:?} {best:?}"
        );
    }
}

#[test]
fn a_picture_without_detail_gets_the_cameras_values() {
    let (w, h) = (600, 400);
    let mut scene = Scene::new(29, vec![]);
    scene.waves.clear();
    let mut lens = Fringes::none(w, h);
    lens.law[2] = law(&lens, [0.6, 1.7, 3.8], [0.; 2]);
    let s = through_the_lens(&scene, w, h, &lens);
    let file = Fringes::from_file(&FROM_FILE, w, h).unwrap();
    let (got, found) = find(&s, &file);
    for k in [0, 2] {
        for r in AT {
            assert!(
                (got.outward(k, r) - file.outward(k, r)).abs() < 0.05,
                "color {k} at {r}: {} instead of {}",
                got.outward(k, r),
                file.outward(k, r)
            );
        }
        // and it says that it doesn't know
        assert!(found[k].as_ref().unwrap().sigma.iter().all(|s| *s > 0.2));
    }
}

/// As `through_the_lens`, but red and blue have their own blur as well.
fn through_the_blur(scene: &Scene, w: usize, h: usize, lens: &Fringes) -> Stack {
    let cfa = XTrans::standard();
    let sinc = |v: f64| {
        if v == 0. {
            1.
        } else {
            (v * TAU / 2.).sin() / (v * TAU / 2.)
        }
    };
    let round = Shape {
        dir: [1., 0.],
        along: LENS * LENS,
        across: LENS * LENS,
        third: 0.,
    };
    let raw = SHIFTS
        .iter()
        .enumerate()
        .map(|(j, &(dx, dy))| {
            (0..h)
                .into_par_iter()
                .flat_map_iter(|y| {
                    let mut r = Random((j * h + y) as u64 * 7919 + 1);
                    (0..40).for_each(|_| _ = r.flat());
                    (0..w)
                        .map(|x| {
                            let k = cfa.color(x, y) as usize;
                            let (sx, sy) = lens.shift(k, x as f64, y as f64);
                            let (px, py) = (x as f64 - sx - dx, y as f64 - sy - dy);
                            let b = lens.shape(k, x as f64, y as f64, LENS).unwrap_or(round);
                            let wave = |[fx, fy, p, a]: &[f64; 4]| {
                                let (m, q) = b.at(*fx, *fy);
                                a * m
                                    * sinc(*fx)
                                    * sinc(*fy)
                                    * (TAU * (fx * px + fy * py) + p + q).sin()
                            };
                            let v = ((1. + scene.waves.iter().map(wave).sum::<f64>())
                                * scene.level[k])
                                .max(0.);
                            (v + (NOISE.a as f64 * v + NOISE.b as f64).sqrt() * r.normal()
                                + BLACK as f64)
                                .round()
                                .clamp(0., (RANGE + BLACK) as f64)
                                as u16
                        })
                        .collect::<Vec<_>>()
                })
                .collect()
        })
        .collect::<Vec<Vec<u16>>>();
    let names = (0..raw.len()).map(|j| j.to_string()).collect();
    Stack {
        w,
        h,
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

/// A lens about as a real one, blurs included: the laws come out, the fringes too
/// although a lopsided blur looks like a shift, and red and blue as sharp as
/// green.
#[test]
#[cfg_attr(debug_assertions, ignore = "slow without optimization")]
fn finds_the_blur_of_red_and_blue_and_evens_it_out() {
    let (w, h) = (1500, 1000);
    let scene = Scene::new(23, vec![]);
    let none = Fringes::none(w, h);
    let mut lens = none;
    (lens.law[0], lens.law[2]) = (
        law(&none, [-0.05, -0.4, -2.], [0.05, -0.08]),
        law(&none, [0.6, 1.7, 3.8], [-0.1, 0.05]),
    );
    lens.blur[0].c = [0.3, 0.05, 0.1, -1.4, 1.5, 0., 0., -1.2, 1.3, 0., 0.];
    lens.blur[2].c = [0.04, 0., 0., 2., 0.2, 0.2, -0.2, 0.1, -0.05, 0., 0.];
    lens.blur[2].third = [-1., -8.];
    let s = through_the_blur(&scene, w, h, &lens);
    let (ws, gains) = (warps(&s, &SHIFTS), vec![[1.; 3]; 8]);
    let unit = units(&s, &Map::means(&s, 0, 16.), NOISE, 2., Prior::Signal);
    let (n, scale) = (320, 2.);
    let o = Optics::new(n, scale, LENS);
    let tiles = fringes::tiles(&s, &Map::means(&s, 0, 0.)[1], n, scale);
    let set = setup(&s, &ws, &unit, &gains);
    let find = |blurs| fringes::measure(&set, &o, &tiles, &none, blurs, &|m| println!("{m}")).0;
    let (plain, got) = (find(false), find(true));
    for k in [0, 2] {
        for r in [0., 0.25, 0.5, 0.75, 0.9] {
            let at = |f: &Fringes| {
                f.blur[k].at(r * w as f64 / 2. / f.corner, r * h as f64 / 2. / f.corner)
            };
            let ((a, c, t), (a0, c0, t0)) = (at(&got), at(&lens));
            let shift = [&plain, &got, &lens].map(|f| f.outward(k, r));
            println!(
                "color {k} at {r}: along {a:.2} / {a0:.2}, across {c:.2} / {c0:.2}, third {t:.2} \
                 / {t0:.2} (found / true); shift without the blur, with it, true: {shift:.2?}"
            );
            assert!(
                (a - a0).abs() < 0.06
                    && (c - c0).abs() < 0.04
                    && (t - t0).abs() < 0.1 + 0.1 * t0.abs(),
                "color {k} at {r}"
            );
            assert!((shift[1] - shift[2]).abs() < 0.04, "color {k} at {r}");
        }
        // the constant shift too, all over the frame
        for (x, y) in [
            (0., 0.),
            (750., 500.),
            (1499., 0.),
            (300., 999.),
            (1200., 700.),
        ] {
            let ((a, b), (c, d)) = (got.shift(k, x, y), lens.shift(k, x, y));
            println!("color {k} at {x},{y}: shift {a:+.3} {b:+.3}, true {c:+.3} {d:+.3}");
            assert!(
                (a - c).hypot(b - d) < if x == 0. || y == 0. { 0.1 } else { 0.04 },
                "color {k} at {x},{y}"
            );
        }
    }
    // blue against green on a tile near the corner, both as sharp as the merge
    // makes them: every wave has the same height and place
    let t = tiles
        .iter()
        .max_by(|a, b| (a.ox + a.oy).cmp(&(b.ox + b.oy)))
        .unwrap();
    let miss = [&plain, &got].map(|f| {
        let set = Setup {
            gather: Gather {
                fringes: Some(f),
                ..set.gather
            },
            ..setup(&s, &ws, &unit, &gains)
        };
        let mut worker = Worker::new(&o);
        let [g, b] = [1, 2].map(|k| {
            worker.solve(&set, t, k, Pick::All, false);
            let mut p = vec![0.; n * n];
            worker.view(View::Sharp, &mut p);
            p.iter()
                .map(|v| *v as f64 / scene.level[k])
                .collect::<Vec<f64>>()
        });
        let inside = |i: &usize| {
            (n / 4..3 * n / 4).contains(&(i % n)) && (n / 4..3 * n / 4).contains(&(i / n))
        };
        ((0..n * n)
            .filter(inside)
            .map(|i| (g[i] - b[i]).powi(2))
            .sum::<f64>()
            / (n * n / 4) as f64)
            .sqrt()
    });
    println!(
        "blue - green near the corner, rms, part of the level: {miss:.4?} (blur left in, evened \
         out)"
    );
    assert!(miss[1] < 0.75 * miss[0]);
}

/// What a few tiles say about the blur is used as far as they agree.
#[test]
fn a_blur_that_is_hardly_known_is_hardly_used() {
    let none = Fringes::none(6240, 4160);
    let truth = blur::Law {
        c: [0.04, 0., 0., 2., 0.2, 0., 0., 0.1, -0.05, 0., 0.],
        third: [-1., -8.],
    };
    let mut r = Random(41);
    let mut found = |count: usize, noise: f64, only_near: bool, truth: blur::Law| {
        let mut spots: Vec<blur::Spot> = (0..count)
            .map(|i| {
                let (x, y) = if only_near {
                    (2000. + 1500. * r.flat(), 1500. + 1000. * r.flat())
                } else {
                    (6240. * r.flat(), 4160. * r.flat())
                };
                let (a, c, t) = truth.at((x - none.cx) / none.corner, (y - none.cy) / none.corner);
                let v = [a, c, 0., t, 0.1 * t, 0.].map(|v| v + noise * r.normal());
                blur::Spot {
                    tile: i,
                    x,
                    y,
                    v,
                    sigma: [noise.max(0.02); 6],
                    windows: 9,
                    weight: 1.,
                }
            })
            .collect();
        blur::fit(&mut spots, &none, 1.).unwrap()
    };
    let size = |f: &blur::Found| {
        f.at.iter()
            .zip(&f.used)
            .map(|(a, u)| (a[0].hypot(a[1]), u[0].hypot(u[1])))
            .fold((0f64, 0f64), |s, v| (s.0.max(v.0), s.1.max(v.1)))
    };
    // well measured: used as it is
    let f = found(20, 0.03, false, truth);
    for (a, u) in f.at.iter().zip(&f.used) {
        assert!(
            (a[0] - u[0]).abs() < 0.05
                && (a[1] - u[1]).abs() < 0.05
                && (a[2] - u[2]).abs() < 0.05 + 0.05 * a[2].abs(),
            "{a:?} {u:?}"
        );
    }
    // tiles that contradict each other about a lens without any
    let mut sums = (0., 0.);
    for _ in 0..20 {
        let (measured, used) = size(&found(10, 0.6, false, blur::Law::default()));
        sums = (sums.0 + measured, sums.1 + used);
    }
    println!(
        "nothing there, ten tiles that miss by 0.6 px^2: {:.2} measured, {:.2} used",
        sums.0 / 20.,
        sums.1 / 20.
    );
    assert!(sums.1 < 0.25 * sums.0);
    // seven tiles near the middle don't know the corner: the values there stay
    // small
    let f = found(7, 0.05, true, truth);
    println!(
        "seven tiles near the middle: {:.2?} measured, {:.2?} used",
        f.at, f.used
    );
    assert!(f.at[4][3] > 0.5 && f.used[4][0].abs() < 0.8 * f.at[4][0].abs() + 0.01);
}

/// The blur changes over a tile. Neighbors that each took one for the whole
/// tile would disagree at their border.
#[test]
#[cfg_attr(debug_assertions, ignore = "slow without optimization")]
fn neighbors_agree_where_the_blur_changes() {
    let (w, h) = (700, 460);
    let none = Fringes::none(w, h);
    let mut lens = none;
    // in this small frame a tile spans a third of the way to the corner,
    // in a camera's a tenth
    lens.blur[2] = blur::Law {
        c: [0.04, 0., 0., 1., 0., 0., 0., 0., 0., 0., 0.],
        third: [-1.5, 0.],
    };
    let s = through_the_blur(&Scene::new(31, vec![]), w, h, &lens);
    let (ws, gains) = (warps(&s, &SHIFTS), vec![[1.; 3]; 8]);
    let unit = units(&s, &Map::means(&s, 0, 16.), NOISE, 2., Prior::Signal);
    let set = setup(&s, &ws, &unit, &gains);
    let set = Setup {
        gather: Gather {
            fringes: Some(&lens),
            ..set.gather
        },
        ..setup(&s, &ws, &unit, &gains)
    };
    let stats = [View::Seen, View::Sharp].map(|v| whole(&s, &set, 320, 224, 24, v).1.seams);
    println!(
        "neighbors differ by at most {:.2} and {:.2} (rms {:.3} and {:.3}), as seen and sharp",
        stats[0].worst, stats[1].worst, stats[0].rms, stats[1].rms
    );
    // with one blur per tile: 5.3 and 0.41
    assert!(stats[1].rms < 0.15 && stats[1].worst < 3.);
}

/// Blue much more blurred than green, and measured a little too much so, with
/// next to no smoothing (as in a scene full of sharp glitter): it must not come
/// out as ripples, but nearer to the truth than if it were left as blurred as
/// it is.
#[test]
fn a_strongly_blurred_color_does_not_ripple() {
    let (w, h) = (200, 200);
    let mut lens = Fringes::none(w, h);
    let law = |much: f64| blur::Law {
        c: [1.2 * much, 0., 0., 0., 0., 0., 0., 0., 0., 0., 0.],
        third: [-1.5 * much, 0.],
    };
    lens.blur[2] = law(1.);
    let mut scene = Scene::new(31, vec![]);
    // it is about what the lens leaves, not about finer detail than that
    scene.waves.retain(|w| w[0].hypot(w[1]) < 0.35);
    scene.level = [1800.; 3];
    let s = through_the_blur(&scene, w, h, &lens);
    let (ws, gains) = (warps(&s, &SHIFTS), vec![[1.; 3]; 8]);
    let unit = units(&s, &Map::means(&s, 0, 16.), NOISE, 2., Prior::Signal);
    let t = Tile {
        n: 256,
        ox: 72,
        oy: 72,
        scale: 2.,
    };
    let miss = |law: Option<blur::Law>| {
        let f = Fringes {
            blur: [
                blur::Law::default(),
                blur::Law::default(),
                law.unwrap_or_default(),
            ],
            ..lens
        };
        let base = setup(&s, &ws, &unit, &gains);
        let set = Setup {
            gather: Gather {
                fringes: Some(&f),
                ..base.gather
            },
            lambda: [0.5; 3],
            steps: 300,
            ..setup(&s, &ws, &unit, &gains)
        };
        let (mut worker, mut p) = (
            Worker::new(&Optics::new(t.n, 2., LENS)),
            vec![0f32; t.n * t.n],
        );
        worker.solve(&set, &t, 2, Pick::All, false);
        worker.view(View::Sharp, &mut p);
        // (`through_the_blur` gives all colors the waves of red)
        error(&p, &t, &scene, 0, false, 40, |_| true).0 / scene.level[2]
    };
    let (left, evened) = (miss(None), miss(Some(law(1.15))));
    println!(
        "blue misses the truth by {:.1} % as blurred as it is, by {:.1} % made as sharp as green",
        100. * left,
        100. * evened
    );
    assert!(evened < left);
}
