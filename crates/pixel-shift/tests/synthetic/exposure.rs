//! Sets whose exposure changes.

use crate::scene::{BLACK, LENS, Memory, NOISE, RANGE, Random, SHIFTS, Scene};
use fujimod_pixel_shift::solve::frames::{Map, Noise, Stack};
use fujimod_pixel_shift::solve::merge::{Layout, merge};
use fujimod_pixel_shift::solve::register::{Registration, start, start_gains};
use fujimod_pixel_shift::solve::samples::{Gather, Tile};
use fujimod_pixel_shift::solve::solver::{Optics, View};
use fujimod_pixel_shift::solve::tile::{Prior, Setup, units};
use fujimod_pixel_shift::solve::{auto, register};

/// Light and amplification of eight photos of a set with a changing exposure:
/// the brightness goes from 0.6 to 1.6, by the time, by the ISO, and by both,
/// also against each other.
const CHANGES: [(f64, f64); 8] = [
    (1., 1.),
    (1.6, 1.),
    (0.6, 1.),
    (1., 1.6),
    (1., 0.6),
    (0.75, 1.6),
    (1.25, 0.8),
    (0.8, 1.),
];

/// `photograph` with other light and another amplification per frame.
fn exposed(scene: &Scene, side: usize, shifts: &[(f64, f64)], shots: &[(f64, f64)]) -> Stack {
    let mut s = scene.photograph(12, &shifts[..1], false);
    let mut r = Random(77);
    s.raw = shifts
        .iter()
        .zip(shots)
        .map(|(&(dx, dy), &(light, amp))| {
            (0..side * side)
                .map(|i| {
                    let (x, y) = (i % side, i / side);
                    let v = scene
                        .at(
                            x as f64 - dx,
                            y as f64 - dy,
                            s.cfa.color(x, y) as usize,
                            true,
                        )
                        .max(0.)
                        * light
                        * amp;
                    let v = v
                        + (NOISE.a as f64 * amp * v + NOISE.b as f64 * amp * amp).sqrt()
                            * r.normal();
                    (v + BLACK as f64).round().clamp(1., (RANGE + BLACK) as f64) as u16
                })
                .collect()
        })
        .collect();
    (s.w, s.h) = (side, side);
    s.names = (0..shots.len()).map(|j| j.to_string()).collect();
    if shots.iter().any(|q| *q != shots[0]) {
        s.exposures_differ(
            &shots
                .iter()
                .map(|q| (q.1 / shots[0].1) as f32)
                .collect::<Vec<_>>(),
        );
    }
    s
}

/// All steps of a merge but the lens's colors. Gives the picture (as seen, RAW
/// units of the first frame) and what was found.
fn developed(s: &mut Stack) -> (Vec<f32>, Registration, auto::Choice) {
    let (o, first) = (Optics::new(256, 2., LENS), start(s));
    assert_eq!(
        s.drop_hot(
            &first,
            Noise {
                a: s.changing.as_ref().map_or(1.2, |c| c.grain.max(1.2)),
                b: 5.
            }
        ),
        0
    );
    let means = Map::means(s, 0, 16.);
    let tiles = register::spread_tiles(s, &means[1], 256, 2., 2, 2, true);
    let begin = Registration {
        warps: first,
        gains: start_gains(s),
        noise: Noise { a: 1., b: 0. },
        local: vec![],
        moved: 0.,
    };
    let reg = register::refine(
        s,
        &o,
        &tiles,
        &means,
        begin,
        &register::Options::default(),
        &|_| (),
    );
    let (fine, flat) = Map::fine(s, &reg.warps, &reg.gains, &means[1]);
    let odd = s.drop_odd(&reg.warps, &reg.gains, Noise { a: flat, b: 10. });
    assert!(
        odd.len() < 3,
        "good photosites taken for faulty ones: {}",
        odd.len()
    );
    let expected = |noise| {
        let mut u = units(s, &means, noise, 2., Prior::Signal);
        u.iter_mut()
            .for_each(|m| m.v.iter_mut().zip(&fine.v).for_each(|(u, f)| *u *= f));
        u
    };
    let unit = expected(reg.noise);
    let gather = |noise| Gather {
        stack: s,
        warps: &reg.warps,
        gains: &reg.gains,
        noise,
        fringes: None,
    };
    let choice = auto::choose(
        &Setup {
            gather: gather(reg.noise),
            unit: &unit,
            means: &means,
            lambda: [20.; 3],
            steps: 300,
            eps: 0.5,
        },
        &o,
        &tiles,
    );
    let unit = expected(choice.noise);
    let set = Setup {
        gather: gather(choice.noise),
        unit: &unit,
        means: &means,
        lambda: choice.lambda,
        steps: 300,
        eps: 0.1,
    };
    let mut out = Memory::default();
    merge(
        &set,
        &o,
        &Layout::new(s, 2., 256, 160, 16),
        [0, 0, 2 * s.w, 2 * s.h],
        View::Seen,
        choice.noise,
        64,
        &mut out,
        &|_| (),
    )
    .unwrap();
    (
        out.0.iter().map(|v| v.clamp(0., 1.) * RANGE).collect(),
        reg,
        choice,
    )
}

/// Sets whose exposure changes give the picture that equally exposed ones give,
/// as far as their noise lets them.
#[test]
#[cfg_attr(debug_assertions, ignore = "slow without optimization")]
fn a_changing_exposure_gives_the_same_picture() {
    // a part that only the brighter photos blow out (at 0.85 of white), and one
    // that all do
    let scene = Scene::new(23, vec![[60., 60., 12., 9500.], [170., 150., 9., 45000.]]);
    let side = 240;
    let t = Tile {
        n: 2 * side,
        ox: 0,
        oy: 0,
        scale: 2.,
    };
    // rms error against the truth in noise units, per color: usual parts, the
    // bright one, and the mean error there
    let judge = |p: &[f32]| -> [[f64; 4]; 3] {
        std::array::from_fn(|k| {
            let (mut usual, mut bright) = ([0f64; 3], [0f64; 3]);
            for y in 40..2 * side - 40 {
                for x in 40..2 * side - 40 {
                    let truth = scene.at(t.site(x as f64), t.site(y as f64), k, true);
                    let e = (p[(y * 2 * side + x) * 3 + k] as f64 - truth)
                        / (NOISE.var(truth as f32) as f64).sqrt();
                    let sum = if truth < 0.55 * RANGE as f64 {
                        &mut usual
                    } else if truth < 0.97 * RANGE as f64 {
                        &mut bright
                    } else {
                        continue;
                    };
                    *sum = [sum[0] + e * e, sum[1] + e, sum[2] + 1.];
                }
            }
            [
                (usual[0] / usual[2]).sqrt(),
                usual[1] / usual[2],
                (bright[0] / bright[2].max(1.)).sqrt(),
                bright[1] / bright[2].max(1.),
            ]
        })
    };
    let mut equal = exposed(&scene, side, &SHIFTS, &[(1., 1.); 8]);
    let mut changing = exposed(&scene, side, &SHIFTS, &CHANGES);
    // so small a picture has no 500 flat parts: the camera's word counts
    let k = &changing.changing.as_ref().unwrap().amplification;
    assert!(
        equal.changing.is_none()
            && k.iter()
                .zip(&CHANGES)
                .all(|(k, c)| (*k as f64 - c.1).abs() < 1e-6)
    );
    let mut blind = Stack {
        raw: changing.raw.clone(),
        names: vec![],
        changing: None,
        unsteady: None,
        ..changing
    };
    let (a, _, ca) = developed(&mut equal);
    let (b, reg, cb) = developed(&mut changing);
    for (g, c) in reg.gains.iter().zip(&CHANGES) {
        assert!(
            g.iter()
                .all(|g| (*g as f64 / (c.0 * c.1) - 1.).abs() < 0.004),
            "{g:?} instead of {}",
            c.0 * c.1
        );
    }
    for (w, d) in reg.warps.iter().zip(&SHIFTS) {
        let q = w.at(120., 120.);
        assert!(
            (q.0 - d.0).hypot(q.1 - d.1) < 0.02,
            "{q:?} instead of {d:?}"
        );
    }
    println!(
        "noise {:?} and {:?}, smoothness {:?} and {:?}",
        ca.noise, cb.noise, ca.lambda, cb.lambda
    );
    assert!(
        [2000., 4000., 8000.]
            .iter()
            .all(|v| (cb.noise.var(*v) / ca.noise.var(*v) - 1.).abs() < 0.15)
    );
    let (ea, eb) = (judge(&a), judge(&b));
    let blind = judge(&developed(&mut blind).0);
    for k in 0..3 {
        println!(
            "color {k}: rms, mean error (of a photosite's noise) of usual parts, then of bright \
             ones: equal {:.3?}, changing {:.3?}, changing and treated as equal {:.3?}",
            ea[k], eb[k], blind[k]
        );
        assert!(
            eb[k][0] < 1.12 * ea[k][0] && eb[k][1].abs() < 0.06,
            "color {k}"
        );
        // half of the photos see nothing here
        assert!(
            eb[k][2] < 1.7 * ea[k][2] && eb[k][3].abs() < 0.12,
            "color {k}, bright part"
        );
    }
}

/// The amplification comes from the noise itself: what the camera calls ISO is
/// rounded.
#[test]
fn finds_the_amplification() {
    let mut scene = Scene::new(29, vec![]);
    scene.waves.truncate(3);
    let shots = [(1., 1.), (0.7, 1.), (1., 0.85), (0.8, 1.45)];
    let mut s = exposed(&scene, 1250, &SHIFTS[..4], &shots);
    s.exposures_differ(&[1., 1., 0.78, 1.6]);
    let c = s.changing.clone().unwrap();
    println!("{c:?}");
    assert!(
        c.amplification
            .iter()
            .zip(shots)
            .all(|(k, q)| (*k as f64 / q.1 - 1.).abs() < 0.03)
            && (c.grain / NOISE.a - 1.).abs() < 0.15
    );
    // nothing to measure on: the camera's word
    (s.w, s.h) = (240, 240);
    s.exposures_differ(&[1., 1., 0.78, 1.6]);
    assert_eq!(s.changing.unwrap().amplification, [1., 1., 0.78, 1.6]);
}
