//! The solver against the truth: detail, tiles, clipped and dark parts, shifts.

use crate::scene::{LENS, Memory, NOISE, RANGE, SHIFTS, Scene, error, setup, warps, whole};
use fujimod_pixel_shift::solve::frames::Map;
use fujimod_pixel_shift::solve::merge::{Layout, merge};
use fujimod_pixel_shift::solve::register;
use fujimod_pixel_shift::solve::register::{Registration, start, start_gains};
use fujimod_pixel_shift::solve::samples::{Pick, Samples, Tile};
use fujimod_pixel_shift::solve::solver::{Optics, View};
use fujimod_pixel_shift::solve::tile::{Prior, Worker, units};

/// Weighted mean of the photosites around every picture sample (Gaussian), what
/// a kernel merge does at its simplest. Color k as seen.
fn kernel(s: &Samples, n: usize, sigma: f64) -> Vec<f32> {
    let (mut sum, mut weight) = (vec![0f64; n * n], vec![1e-30f64; n * n]);
    let r = (3.5 * sigma).ceil() as i64;
    for (i, (&at, f)) in s.at.iter().zip(&s.frac).enumerate() {
        let (px, py) = (
            (at as usize % n) as f64 + 1. + f[0] as f64 / 1024.,
            (at as usize / n) as f64 + 1. + f[1] as f64 / 1024.,
        );
        for y in py as i64 - r..=py as i64 + r {
            for x in px as i64 - r..=px as i64 + r {
                if x >= 0 && y >= 0 && x < n as i64 && y < n as i64 {
                    let w = (-((x as f64 - px).powi(2) + (y as f64 - py).powi(2))
                        / (2. * sigma * sigma))
                        .exp();
                    sum[y as usize * n + x as usize] += w * s.v[i] as f64;
                    weight[y as usize * n + x as usize] += w;
                }
            }
        }
    }
    sum.iter()
        .zip(&weight)
        .map(|(s, w)| (s / w) as f32)
        .collect()
}

#[test]
#[cfg_attr(debug_assertions, ignore = "slow without optimization")]
fn closer_to_the_truth_than_a_kernel_merge() {
    let scene = Scene::new(3, vec![]);
    let s = scene.photograph(150, &SHIFTS, true);
    let (w, gains) = (warps(&s, &SHIFTS), vec![[1.; 3]; 8]);
    let unit = units(&s, &Map::means(&s, 0, 16.), NOISE, 2., Prior::Signal);
    let set = setup(&s, &w, &unit, &gains);
    let t = Tile {
        n: 256,
        ox: 22,
        oy: 22,
        scale: 2.,
    };
    let mut worker = Worker::new(&Optics::new(t.n, 2., LENS));
    let mut p = vec![0.; t.n * t.n];
    for k in 0..3 {
        worker.solve(&set, &t, k, Pick::All, false);
        worker.view(View::Seen, &mut p);
        let solved = error(&p, &t, &scene, k, true, 30, |_| true).0;
        worker.view(View::Sharp, &mut p);
        let sharp = error(&p, &t, &scene, k, false, 30, |_| true).0;
        let (mut all, mut c) = (Samples::default(), Samples::default());
        all.collect(&set.gather, &t, k, Pick::All, false, &mut c);
        // the kernel gets the width that suits it best
        let best = |seen: bool| {
            [0.5, 0.7, 0.9, 1.2, 1.6]
                .map(|q| error(&kernel(&all, t.n, q), &t, &scene, k, seen, 30, |_| true).0)
                .into_iter()
                .fold(f64::MAX, f64::min)
        };
        let (as_seen, as_is) = (best(true), best(false));
        println!(
            "color {k}: rms error solved {solved:.1} (one photosite's noise is about {:.0}), best \
             kernel {as_seen:.1}; against the unblurred scene: sharp {sharp:.1}, best kernel \
             {as_is:.1}",
            (NOISE.a as f64 * scene.level[k]).sqrt()
        );
        assert!(
            solved < 0.7 * as_seen,
            "color {k}: {solved} against {as_seen}"
        );
        assert!(
            sharp < 0.85 * as_is,
            "color {k}, sharp: {sharp} against {as_is}"
        );
    }
}

#[test]
#[cfg_attr(debug_assertions, ignore = "slow without optimization")]
fn many_tiles_give_the_same_picture_as_one() {
    // a blown-out patch across several tile borders and glints on them (borders
    // at multiples of 160 samples = 80 photosites)
    let spots = vec![
        [80., 80., 14., 40000.],
        [160., 40., 0.8, 30000.],
        [40., 160.5, 1.2, 30000.],
        [161., 158., 0.6, 60000.],
    ];
    let scene = Scene::new(5, spots);
    let s = scene.photograph(240, &SHIFTS, true);
    let (w, gains) = (warps(&s, &SHIFTS), vec![[1.; 3]; 8]);
    let unit = units(&s, &Map::means(&s, 0, 16.), NOISE, 2., Prior::Signal);
    let set = setup(&s, &w, &unit, &gains);
    for view in [View::Seen, View::Sharp] {
        let ((many, stats), (one, _)) = (
            whole(&s, &set, 256, 160, 16, view),
            whole(&s, &set, 640, 512, 24, view),
        );
        let (mut sum, mut worst) = (0f64, (0f32, 0));
        for (i, (a, b)) in many.iter().zip(&one).enumerate() {
            let (a, b) = (a.clamp(0., 1.) * RANGE, b.clamp(0., 1.) * RANGE);
            let d = (a - b).abs() / NOISE.var((a + b) / 2.).sqrt();
            sum += (d * d) as f64;
            worst = if d > worst.0 { (d, i) } else { worst };
        }
        let rms = (sum / many.len() as f64).sqrt();
        println!(
            "{view:?}: {} tiles against 1: rms {rms:.4}, largest {:.2} of a photosite's noise at \
             {:?}; between neighbors {:.2}",
            stats.tiles,
            worst.0,
            (worst.1 / 3 % 480, worst.1 / 3 / 480, worst.1 % 3),
            stats.seams.worst
        );
        assert!(stats.tiles == 9 && stats.clipped_sites > 1000);
        assert!(rms < 0.03 && worst.0 < 1.5 && stats.seams.worst < 1.5);
    }
}

/// A part of the frame is the same picture as cut from the whole, wherever it
/// begins and ends: also just before and after a border between tiles.
#[test]
#[cfg_attr(debug_assertions, ignore = "slow without optimization")]
fn a_part_that_begins_near_a_tile_border() {
    let s = Scene::new(5, vec![]).photograph(240, &SHIFTS, true);
    let (w, gains) = (warps(&s, &SHIFTS), vec![[1.; 3]; 8]);
    let unit = units(&s, &Map::means(&s, 0, 16.), NOISE, 2., Prior::Signal);
    let set = setup(&s, &w, &unit, &gains);
    let (all, _) = whole(&s, &set, 256, 160, 16, View::Sharp);
    let l = Layout::new(&s, 2., 256, 160, 16);
    let o = Optics::new(256, 2., LENS);
    // borders at 160 and 320, the cross-fade reaches 16 samples to both sides
    for (x, y, pw, ph) in [
        (150, 150, 100, 60),
        (165, 165, 100, 60),
        (160, 160, 20, 170),
        (10, 144, 30, 8),
        (300, 175, 60, 1),
        (330, 335, 150, 145),
    ] {
        let mut out = Memory::default();
        merge(
            &set,
            &o,
            &l,
            [x, y, pw, ph],
            View::Sharp,
            NOISE,
            64,
            &mut out,
            &|_| (),
        )
        .unwrap();
        assert_eq!(out.0.len(), pw * ph * 3);
        let same = (0..pw * ph * 3)
            .all(|i| out.0[i] == all[((y + i / 3 / pw) * 480 + x + i / 3 % pw) * 3 + i % 3]);
        assert!(same, "{x},{y},{pw},{ph}");
    }
}

#[test]
fn clipped_photosites_do_not_pull_the_picture_down() {
    // a blown-out patch three times as bright as white, and a glint
    let scene = Scene::new(7, vec![[75., 75., 14., 45000.], [40., 40., 1., 40000.]]);
    let s = scene.photograph(150, &SHIFTS, true);
    let (w, gains) = (warps(&s, &SHIFTS), vec![[1.; 3]; 8]);
    let unit = units(&s, &Map::means(&s, 0, 16.), NOISE, 2., Prior::Signal);
    let set = setup(&s, &w, &unit, &gains);
    let t = Tile {
        n: 256,
        ox: 22,
        oy: 22,
        scale: 2.,
    };
    let mut worker = Worker::new(&Optics::new(t.n, 2., LENS));
    let mut p = vec![0.; t.n * t.n];
    let white = RANGE as f64;
    let sigma = NOISE.var(RANGE) as f64;
    let sigma = sigma.sqrt();
    for k in 0..3 {
        let took = worker.solve(&set, &t, k, Pick::All, false);
        worker.view(View::Seen, &mut p);
        assert!(took.clipped > 500);
        // places around (x, y) up to r photosites away: (truth, picture)
        let around = |cx: f64, cy: f64, r: f64| -> Vec<(f64, f64)> {
            (0..t.n * t.n)
                .map(|i| {
                    (
                        t.site(((i % t.n) as i64 + t.ox) as f64),
                        t.site(((i / t.n) as i64 + t.oy) as f64),
                        p[i] as f64,
                    )
                })
                .filter(|(x, y, _)| (x - cx).hypot(y - cy) < r)
                .map(|(x, y, v)| (scene.at(x, y, k, true), v))
                .collect()
        };
        let patch = around(75., 75., 40.);
        let inside = patch
            .iter()
            .filter(|q| q.0 > 1.2 * white)
            .map(|q| q.1)
            .fold(f64::MAX, f64::min);
        let rim: Vec<f64> = patch
            .iter()
            .filter(|q| q.0 > 0.5 * white && q.0 < white - 2. * sigma)
            .map(|q| (q.1 - q.0) / sigma)
            .collect();
        let rms = (rim.iter().map(|e| e * e).sum::<f64>() / rim.len() as f64).sqrt();
        let worst = rim.iter().fold(0f64, |a, b| a.max(b.abs()));
        let glint = around(40., 40., 0.8)
            .iter()
            .map(|q| q.1)
            .fold(f64::MAX, f64::min);
        println!(
            "color {k}: blown-out patch at least {:.3} of white, glint {:.3}; rim: rms error \
             {rms:.2}, largest {worst:.2} of a photosite's noise",
            inside / white,
            glint / white
        );
        assert!(inside > white - sigma, "color {k}: {inside}");
        assert!(glint > 0.98 * white, "color {k}: {glint}");
        assert!(rms < 1. && worst < 5., "color {k}: rim {rms} {worst}");
    }
}

#[test]
fn dark_parts_keep_their_brightness() {
    let mut scene = Scene::new(17, vec![]);
    scene.waves.clear();
    scene.level = [60., 120., 90.];
    let s = scene.photograph(150, &SHIFTS, true);
    let (w, gains) = (warps(&s, &SHIFTS), vec![[1.; 3]; 8]);
    let unit = units(&s, &Map::means(&s, 0, 16.), NOISE, 2., Prior::Signal);
    let set = setup(&s, &w, &unit, &gains);
    let t = Tile {
        n: 256,
        ox: 22,
        oy: 22,
        scale: 2.,
    };
    let mut worker = Worker::new(&Optics::new(t.n, 2., LENS));
    let mut p = vec![0.; t.n * t.n];
    for (k, level) in scene.level.into_iter().enumerate() {
        worker.solve(&set, &t, k, Pick::All, false);
        worker.view(View::Seen, &mut p);
        let mean = |i: &mut dyn Iterator<Item = f64>| {
            let v: Vec<f64> = i.collect();
            v.iter().sum::<f64>() / v.len() as f64
        };
        let solved = mean(
            &mut (0..t.n * t.n)
                .filter(|i| (i % t.n).min(i / t.n) >= 30 && (i % t.n).max(i / t.n) < t.n - 30)
                .map(|i| p[i] as f64),
        );
        println!("color {k}: {solved:.2} instead of {level}");
        assert!((solved - level).abs() < 0.5, "color {k}: {solved}");
    }
}

#[test]
fn sees_where_the_fine_contrast_is() {
    // waves on the left half only
    let scene = Scene::new(19, vec![]);
    let mut s = scene.photograph(300, &SHIFTS, true);
    let mut flat = Scene::new(19, vec![]);
    flat.waves.clear();
    let f = flat.photograph(300, &SHIFTS, true);
    for (a, b) in s.raw.iter_mut().zip(&f.raw) {
        (0..300 * 300)
            .filter(|i| i % 300 >= 150)
            .for_each(|i| a[i] = b[i]);
    }
    let (fine, noise) = Map::fine(
        &s,
        &warps(&s, &SHIFTS),
        &[[1.; 3]; 8],
        &Map::means(&s, 0, 16.)[1],
    );
    let (left, right) = (fine.at(40., 150.), fine.at(260., 150.));
    println!("noise {noise:.2} * signal, fine contrast {left:.2} and {right:.2}");
    assert!((noise - NOISE.a).abs() < 0.12 && left > 5. * right);
}

#[test]
fn finds_the_shifts() {
    let scene = Scene::new(11, vec![]);
    let s = scene.photograph(300, &SHIFTS, true);
    let means = Map::means(&s, 0, 16.);
    let (n, scale) = (320, 2.);
    let blocks = Map::means(&s, 0, 0.);
    let tiles = register::spread_tiles(&s, &blocks[1], n, scale, 3, 3, true);
    let first = Registration {
        warps: start(&s),
        gains: start_gains(&s),
        noise: NOISE,
        local: vec![],
        moved: 0.,
    };
    let r = register::refine(
        &s,
        &Optics::new(n, scale, LENS),
        &tiles,
        &means,
        first,
        &register::Options {
            rounds: 5,
            ..Default::default()
        },
        &|_| (),
    );
    for (w, d) in r.warps.iter().zip(SHIFTS) {
        for (x, y) in [(20., 20.), (150., 150.), (280., 20.), (20., 280.)] {
            let (dx, dy) = w.at(x, y);
            assert!(
                (dx - d.0).abs() < 0.03 && (dy - d.1).abs() < 0.03,
                "{dx} {dy} instead of {d:?}"
            );
        }
    }
}
