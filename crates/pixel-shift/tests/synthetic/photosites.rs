//! Photosites that read something wrong, and light that changes during a set.

use crate::scene::{BLACK, LENS, NOISE, Random, SHIFTS, Scene, TWENTY, setup, warps};
use fujimod_multishot::xtrans::XTrans;
use fujimod_pixel_shift::solve::frames::{LEFT_OUT, Map, Stack};
use fujimod_pixel_shift::solve::places::Places;
use fujimod_pixel_shift::solve::samples::{Pick, Tile};
use fujimod_pixel_shift::solve::solver::{Optics, View};
use fujimod_pixel_shift::solve::tile::{Prior, Setup, Worker, units};
use fujimod_pixel_shift::solve::unsteady;

#[test]
fn leaves_out_hot_and_dead_photosites_but_not_glints() {
    let scene = Scene::new(
        13,
        vec![
            [60., 61., 0.5, 9000.],
            [90.4, 30.2, 0.7, 20000.],
            [30., 100., 3., 8000.],
        ],
    );
    let mut s = scene.photograph(150, &SHIFTS, true);
    let bad = [
        (20usize, 33usize, 9000u16),
        (75, 75, 12000),
        (100, 141, 9000),
        (111, 20, 1040),
        (64, 100, 16383),
    ];
    for raw in &mut s.raw {
        bad.iter().for_each(|&(x, y, v)| raw[y * 150 + x] = v);
    }
    let w = warps(&s, &SHIFTS);
    assert_eq!(s.drop_hot(&w, NOISE), bad.len());
    assert!(
        s.raw
            .iter()
            .all(|raw| bad.iter().all(|&(x, y, _)| raw[y * 150 + x] == LEFT_OUT))
    );
}

/// Photosites that read a wrong factor and offset, also next to a hard edge:
/// found, few good ones with them, and the picture is right there.
#[test]
#[cfg_attr(debug_assertions, ignore = "slow without optimization")]
fn leaves_out_photosites_that_disagree_with_others() {
    let mut scene = Scene::new(23, vec![[60., 61., 0.5, 9000.], [90.4, 30.2, 0.7, 9000.]]);
    scene.edge = Some(100.3);
    // place, factor, offset: squeezed, weak, warm
    let bad = [
        (40, 40, 0.3, 900.),
        (99, 60, 0.3, 900.),
        (102, 91, 0.3, 900.),
        (55, 97, 0.7, 0.),
        (99, 120, 0.7, 0.),
        (71, 52, 0.7, 0.),
        (120, 45, 1., 400.),
        (101, 33, 1., 400.),
        (127, 110, 1., 400.),
    ];
    for (shifts, least) in [(&TWENTY[..], bad.len()), (&SHIFTS[..], bad.len() - 2)] {
        let frames = shifts.len();
        let clean = scene.photograph(150, shifts, true);
        let (w, gains) = (warps(&clean, shifts), vec![[1.; 3]; frames]);
        let mut s = scene.photograph(150, shifts, true);
        let none = s.drop_odd(&w, &gains, NOISE).len();
        s.raw.clone_from(&clean.raw);
        for raw in &mut s.raw {
            for &(x, y, factor, offset) in &bad {
                let v = &mut raw[y * 150 + x];
                *v = (BLACK + factor * (*v as f32 - BLACK) + offset).round() as u16;
            }
        }
        // worst error at the bad places, in units of a photosite's noise
        let t = Tile {
            n: 256,
            ox: 22,
            oy: 22,
            scale: 2.,
        };
        let picture = |s: &Stack| -> Vec<f64> {
            let unit = units(s, &Map::means(s, 0, 16.), NOISE, 2., Prior::Signal);
            let set = setup(s, &w, &unit, &gains);
            let mut worker = Worker::new(&Optics::new(t.n, 2., LENS));
            let mut p = vec![0.; t.n * t.n];
            bad.iter()
                .map(|&(x, y, ..)| {
                    let k = s.cfa.color(x, y) as usize;
                    worker.solve(&set, &t, k, Pick::All, false);
                    worker.view(View::Seen, &mut p);
                    let near = (0..t.n * t.n).map(|i| {
                        (
                            t.site(((i % t.n) as i64 + t.ox) as f64),
                            t.site(((i / t.n) as i64 + t.oy) as f64),
                            p[i],
                        )
                    });
                    let near =
                        near.filter(|q| (q.0 - x as f64).abs().max((q.1 - y as f64).abs()) < 1.5);
                    near.map(|(x, y, p)| {
                        let v = scene.at(x, y, k, true);
                        (p as f64 - v).abs() / (NOISE.var(v as f32) as f64).sqrt()
                    })
                    .fold(0., f64::max)
                })
                .collect()
        };
        let (best, before) = (picture(&clean), picture(&s));
        let found = s.drop_odd(&w, &gains, NOISE);
        let after = picture(&s);
        let hit = |b: &(usize, usize, f32, f32)| found.iter().any(|o| (o.x, o.y) == (b.0, b.1));
        let hits = bad.iter().filter(|b| hit(b)).count();
        println!(
            "{frames} frames: {hits} of {} found, {} good ones left out ({none} in the clean \
             scene); largest error {before:.1?}, then {after:.1?}, without faults {best:.1?}",
            bad.len(),
            found.len() - hits
        );
        assert!(hits >= least && found.len() - hits <= 3 && none <= 1);
        for (i, b) in bad.iter().enumerate() {
            // right at the edge a gap in red or blue shows a little
            assert!(
                !hit(b) || after[i] < (best[i] + 1.5).max(before[i] / 2.),
                "{b:?}: {} {} {}",
                before[i],
                after[i],
                best[i]
            );
        }
    }
}

/// Light that changes during the set (a reflection, for example) must not
/// become dots, nor make good photosites look faulty; the rest stays as it is.
#[test]
#[cfg_attr(debug_assertions, ignore = "slow without optimization")]
fn light_that_changes_leaves_no_dots() {
    let (side, frames) = (150, TWENTY.len());
    // blurred and dark, as beside the bright ring where it was seen
    let mut scene = Scene::new(31, vec![]);
    scene.waves.retain(|w| w[0].hypot(w[1]) < 0.06);
    scene.level = [440., 560., 180.];
    let (mut s, steady) = (
        scene.photograph(side, &TWENTY, true),
        scene.photograph(side, &TWENTY, true),
    );
    // in the second half of the set a fifth less light left of x = 70
    for (raw, (dx, _)) in s.raw.iter_mut().zip(TWENTY).skip(frames / 2) {
        for (i, v) in raw
            .iter_mut()
            .enumerate()
            .filter(|(i, _)| ((i % side) as f64) - dx < 70.)
        {
            *v = (BLACK + (*v as f32 - BLACK) * if i % side > 2 { 0.8 } else { 1. }).round() as u16;
        }
    }
    let (w, gains) = (warps(&s, &TWENTY), vec![[1.; 3]; frames]);
    let unit = units(&s, &Map::means(&s, 0, 16.), NOISE, 2., Prior::Signal);
    let t = Tile {
        n: 256,
        ox: 22,
        oy: 22,
        scale: 2.,
    };
    // (left, right): rms difference of red from its neighbors two samples away
    let rough = |s: &Stack| -> (f64, f64) {
        let set = Setup {
            lambda: [100.; 3],
            ..setup(s, &w, &unit, &gains)
        };
        let (mut worker, mut p) = (
            Worker::new(&Optics::new(t.n, 2., LENS)),
            vec![0f32; t.n * t.n],
        );
        worker.solve(&set, &t, 0, Pick::All, false);
        worker.view(View::Sharp, &mut p);
        let part = |xs: std::ops::Range<usize>| {
            let d: Vec<f64> = (40..216)
                .flat_map(|y| xs.clone().map(move |x| (x, y)))
                .map(|(x, y)| {
                    (p[y * t.n + x] - (p[y * t.n + x - 2] + p[y * t.n + x + 2]) / 2.) as f64
                })
                .collect();
            (d.iter().map(|d| d * d).sum::<f64>() / d.len() as f64).sqrt()
        };
        // up to the edge (sample 141 of the picture), and from 12 photosites
        // behind it
        (part(30..126), part(144..216))
    };
    let (before, normal) = (rough(&s), rough(&steady));
    let raw = s.raw.clone();
    let blamed = s.drop_odd(&w, &gains, NOISE).len();
    s.raw = raw;
    let blocks = Map::means(&s, 0, 0.);
    let places = unsteady::even_out(&mut s, &w, &gains, NOISE, &blocks);
    let after = rough(&s);
    let good = s.drop_odd(&w, &gains, NOISE).len();
    println!(
        "roughness (left, right): {before:.2?}, evened out {after:.2?}, steady light \
         {normal:.2?}; good photosites left out: {blamed}, then {good}; {places:?}"
    );
    assert!(
        before.0 > 1.5 * normal.0,
        "the made up fault is too small to test anything"
    );
    assert!(after.0 < 1.1 * normal.0 && (after.1 / before.1 - 1.).abs() < 0.01);
    assert!(blamed > 20 && good < 3);
    assert!(
        places.len() == 1 && places[0].x < 12 && (58..82).contains(&(places[0].x + places[0].w)),
        "{places:?}"
    );
    // steady scenes, also with sharp edges and glints: nothing to add
    let mut sharp = Scene::new(23, vec![[60., 61., 0.5, 9000.], [90.4, 30.2, 0.7, 9000.]]);
    sharp.edge = Some(100.3);
    for mut s in [steady, sharp.photograph(side, &TWENTY, true)] {
        let (raw, blocks) = (s.raw.clone(), Map::means(&s, 0, 0.));
        let places = unsteady::even_out(&mut s, &w, &gains, NOISE, &blocks);
        assert!(
            s.raw == raw
                && s.unsteady
                    .unwrap()
                    .iter()
                    .all(|m| m.v.iter().all(|v| *v == 0.)),
            "{places:?}"
        );
    }
}

/// What a photosite at each place reads too much, as a part: always, and per
/// ratio of the two other colors to its own. For each color the mean is 0.
fn unequal(cfa: &XTrans) -> Vec<[f64; 3]> {
    let mut r = Random(41);
    let mut v: Vec<[f64; 3]> = (0..144)
        .map(|_| [0.004 * r.normal(), 0.0015 * r.normal(), 0.0015 * r.normal()])
        .collect();
    for k in 0..3 {
        let of: Vec<usize> = (0..144)
            .filter(|p| cfa.color(p % 12, p / 12) as usize == k)
            .collect();
        for i in 0..3 {
            let mean = of.iter().map(|&p| v[p][i]).sum::<f64>() / of.len() as f64;
            of.iter().for_each(|&p| v[p][i] -= mean);
        }
    }
    v
}

/// Slow changes of brightness and color, and beyond x = 400 fine detail that
/// says nothing about the photosites.
#[test]
#[cfg_attr(debug_assertions, ignore = "slow without optimization")]
fn places_of_different_sensitivity_leave_no_grid() {
    let side = 600;
    let mut slow = Scene::new(29, vec![[200., 480., 12., 40000.]]);
    slow.waves = vec![
        [0.0011, 0.0005, 0.3, 0.25],
        [-0.0006, 0.0013, 1.1, 0.25],
        [0.002, 0.0015, 4., 0.05],
    ];
    let fine = Scene::new(29, vec![]).photograph(side, &TWENTY, true);
    let mut clean = slow.photograph(side, &TWENTY, true);
    for (a, b) in clean.raw.iter_mut().zip(&fine.raw) {
        (0..side * side)
            .filter(|i| i % side >= 400)
            .for_each(|i| a[i] = b[i]);
    }
    let (w, gains, too_much) = (
        warps(&clean, &TWENTY),
        vec![[1.; 3]; 20],
        unequal(&clean.cfa),
    );
    let two = |k: usize| [[1, 2], [0, 2], [0, 1]][k];
    let mut s = Stack {
        raw: clean.raw.clone(),
        names: vec![],
        ..clean
    };
    let mut r = Random(43);
    for (raw, d) in s.raw.iter_mut().zip(TWENTY) {
        for (i, v) in raw
            .iter_mut()
            .enumerate()
            .filter(|v| (*v.1 as f32) < s.clip)
        {
            let (x, y) = (i % side, i / side);
            let k = s.cfa.color(x, y) as usize;
            let at = |k| slow.at(x as f64 - d.0, y as f64 - d.1, k, true);
            let (o, [p, q]) = (
                too_much[y % 12 * 12 + x % 12],
                two(k).map(|o| at(o) / at(k)),
            );
            let read =
                (*v as f64 - BLACK as f64) * (1. + o[0] + o[1] * p + o[2] * q) + BLACK as f64;
            *v = (read + r.flat()).floor().min(s.clip as f64) as u16;
        }
    }
    let found = Places::measure(&s).unwrap();
    println!("{}", found.describe());
    for k in 0..3 {
        // the light at three places of the scene
        for (x, y) in [(60., 80.), (330., 300.), (120., 560.)] {
            let own = slow.at(x, y, k, true);
            let [p, q] = two(k).map(|o| slow.at(x, y, o, true) / own);
            let ways = found.ways(k, [p as f32, q as f32, (100. / own) as f32]);
            let of: Vec<usize> = (0..144)
                .filter(|i| s.cfa.color(i % 12, i / 12) as usize == k)
                .collect();
            let wrong: Vec<f64> = of
                .iter()
                .map(|&i| {
                    found.off(i % 12, i / 12, &ways) as f64
                        - (too_much[i][0] + too_much[i][1] * p + too_much[i][2] * q)
                })
                .collect();
            let rms = (wrong.iter().map(|e| e * e).sum::<f64>() / wrong.len() as f64).sqrt();
            println!(
                "color {k}, the others {p:.2} and {q:.2} times as bright: off by {:.3} % rms, \
                 {:.3} % at most",
                100. * rms,
                100. * wrong.iter().fold(0f64, |a, e| a.max(e.abs()))
            );
            assert!(rms < 0.0005, "color {k}: {rms}");
        }
    }
    // the picture, laid over itself with the pattern's period: rms % of the
    // grid; and its brightness
    let t = Tile {
        n: 448,
        ox: 40,
        oy: 40,
        scale: 2.,
    };
    let mut worker = Worker::new(&Optics::new(t.n, 2., LENS));
    let mut picture = |s: &Stack| -> Vec<(f64, f64)> {
        let unit = units(s, &Map::means(s, 0, 16.), NOISE, 2., Prior::Signal);
        let set = setup(s, &w, &unit, &gains);
        let mut p = vec![0.; t.n * t.n];
        (0..3)
            .map(|k| {
                worker.solve(&set, &t, k, Pick::All, false);
                worker.view(View::Sharp, &mut p);
                let mut sum = [0.; 144];
                for i in 0..384 * 384 {
                    let (x, y) = (i % 384 + 32, i / 384 + 32);
                    sum[y % 12 * 12 + x % 12] += p[y * t.n + x] as f64
                        / slow.at(
                            t.site((x as i64 + t.ox) as f64),
                            t.site((y as i64 + t.oy) as f64),
                            k,
                            false,
                        )
                        / 1024.;
                }
                let mean = sum.iter().sum::<f64>() / 144.;
                (
                    100. * (sum.iter().map(|v| (v / mean - 1.).powi(2)).sum::<f64>() / 144.).sqrt(),
                    mean,
                )
            })
            .collect()
    };
    let before = picture(&s);
    let clipped: Vec<(usize, usize)> = (0..20)
        .flat_map(|j| (0..side * side).map(move |i| (j, i)))
        .filter(|&(j, i)| s.raw[j][i] as f32 >= s.clip)
        .collect();
    let count = |s: &Stack| {
        s.raw
            .iter()
            .flatten()
            .filter(|v| **v as f32 >= s.clip)
            .count()
    };
    let dirty = s.raw.clone();
    found.apply(&mut s);
    assert!(
        clipped.len() > 100
            && count(&s) == clipped.len()
            && clipped.iter().all(|&(j, i)| s.raw[j][i] == dirty[j][i])
    );
    let after = picture(&s);
    let good = Stack {
        raw: clean.raw,
        names: vec![],
        skip: s.skip,
        ..s
    };
    let best = picture(&good);
    println!(
        "grid in the picture, rms %, and brightness: {before:.3?}, then {after:.3?}, never there \
         {best:.3?}"
    );
    for k in 0..3 {
        assert!(
            before[k].0 > 3. * best[k].0
                && after[k].0 < best[k].0 + 0.03
                && (after[k].1 / before[k].1 - 1.).abs() < 5e-4,
            "color {k}"
        );
    }
    // nothing to find: nothing done that matters
    let none = Places::measure(&good).unwrap();
    println!("clean: {}", none.describe());
    assert!(none.off.iter().flatten().all(|o| o.abs() < 5e-4));
}

#[test]
#[cfg_attr(debug_assertions, ignore = "slow without optimization")]
fn a_scene_without_smooth_parts_says_nothing_about_places() {
    let busy = Scene::new(31, vec![]).photograph(300, &SHIFTS, true);
    let small = Scene {
        waves: vec![],
        ..Scene::new(31, vec![])
    }
    .photograph(60, &SHIFTS, true);
    let busy = Places::measure(&busy);
    println!("{:?}", busy.as_ref().map(|p| p.describe()));
    assert!(
        Places::measure(&small).is_none()
            && busy.is_none_or(|p| p.off.iter().flatten().all(|o| o.abs() < 5e-4))
    );
}
