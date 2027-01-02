//! Pixel-shift bench on a synthetic scene with known truth: what a merge of
//! 20 sensor-shifted X-Trans frames gains over one frame.
//!
//! The scene holds two kinds of detail beyond one frame: an edge that the
//! lens passes sharper than one frame's demosaic does, and a grating at 0.715
//! cycles per site (an LCD's pixel grid), above the 0.5 one frame can sample,
//! which one frame shows as a false line at 0.285. Run with `--release` and
//! `--nocapture`; the row starts with `synthetic-xtrans20`.

use fujimod_multishot::align::{AlignParams, Alignment, MatchParams, align_with_priors};
use fujimod_multishot::demosaic::{self, Demosaic};
use fujimod_multishot::fit::{Affine, FitParams};
use fujimod_multishot::measure::{crop, edge_raggedness, luma, patch_noise, rmse, slanted_edge};
use fujimod_multishot::merge::{ImageSink, OutputGrid, Region, ResolutionParams, merge_resolution};
use fujimod_multishot::pixelshift::ShiftPlan;
use fujimod_multishot::source::{Calibration, FrameSource, MemoryFrame};
use fujimod_multishot::synthetic::{BLACK, CHANNEL_GAIN, LENS_BLUR, NoiseSpec, WB, WHITE};
use fujimod_multishot::xtrans::XTrans;
use serde_json::Value;
use std::f64::consts::PI;

const W: usize = 600;
const H: usize = 400;
const SEED: u64 = 20;

/// Per-site noise of the X-H2S at ISO 500: the block-mean model measured on
/// the lab's 20-position sets (green a = 2.7e-5, b = 1.0e-7) times the five
/// green sites of a 3x3 block.
const ISO500: NoiseSpec = NoiseSpec {
    shot: 1.35e-4,
    read: 0.0007,
};

/// Stabilizer counts of the 20 positions, in shooting order (`xtrans20`): four
/// half-site phases, each with the phase itself and one site left, down,
/// right and up.
const XTRANS20: [[f64; 2]; 20] = [
    [0.0, 0.0],
    [56.0, 0.0],
    [0.0, 56.0],
    [-56.0, 0.0],
    [0.0, -56.0],
    [28.0, 0.0],
    [84.0, 0.0],
    [28.0, 56.0],
    [-28.0, 0.0],
    [28.0, -56.0],
    [0.0, 28.0],
    [56.0, 28.0],
    [0.0, 84.0],
    [-56.0, 28.0],
    [0.0, -28.0],
    [28.0, 28.0],
    [84.0, 28.0],
    [28.0, 84.0],
    [-28.0, 28.0],
    [28.0, -28.0],
];

const MEAN: f64 = 0.3;
const EDGE_LEVELS: (f64, f64) = (0.06, 0.5);
const EDGE_DEGREES: f64 = 5.0;
const EDGE_CENTER: (f64, f64) = (100.0, 200.0);
const TRUE_LINE: f64 = 0.715;
const FALSE_LINE: f64 = 1.0 - TRUE_LINE;
/// Recorded contrast of the grating (amplitude over mean) after lens and
/// aperture, which pass 2.8% at 0.715: a screen's nearly full modulation.
const LINE_CONTRAST: f64 = 0.03;

/// Measured regions, inside their panels.
const EDGE: Region = Region {
    x: 60,
    y: 110,
    width: 80,
    height: 180,
};
const FLAT: Region = Region {
    x: 220,
    y: 110,
    width: 160,
    height: 180,
};
const GRATING: Region = Region {
    x: 415,
    y: 110,
    width: 170,
    height: 180,
};

struct Rng(u64);

impl Rng {
    fn uniform(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^= z >> 31;
        ((z >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    }
    fn gaussian(&mut self) -> f64 {
        let (u, v) = (self.uniform(), self.uniform());
        (-2.0 * u.ln()).sqrt() * (2.0 * PI * v).cos()
    }
}

/// Gaussian cumulative distribution (Abramowitz and Stegun 7.1.26).
fn normal_cdf(z: f64) -> f64 {
    let x = z.abs() / std::f64::consts::SQRT_2;
    let t = 1.0 / (1.0 + 0.3275911 * x);
    let tail = (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t
        + 0.254829592)
        * t
        * (-x * x).exp();
    if z >= 0.0 {
        1.0 - 0.5 * tail
    } else {
        0.5 * tail
    }
}

/// 0 below `a`, 1 above `b`, smooth between.
fn smoothstep(a: f64, b: f64, x: f64) -> f64 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 1 inside `[a, b]`, fading to 0 over the 4 sites to either side.
fn window(a: f64, b: f64, x: f64) -> f64 {
    smoothstep(a - 4.0, a + 4.0, x) * (1.0 - smoothstep(b - 4.0, b + 4.0, x))
}

/// The neutral scene as a sensor site records it: every pattern's response
/// to the Gaussian lens ([`LENS_BLUR`]) and the site's square aperture is
/// computed exactly, not sampled, so the grating carries no rendering error.
/// Top and bottom hold smooth random texture for the alignment (an edge and
/// a vertical grating alone do not fix the vertical position); the middle
/// holds the edge, the flat patch and the grating, left to right.
struct Scene {
    /// Edge response by distance from the edge, `ESF_STEP` apart.
    esf: Vec<f64>,
    /// Texture waves `(fx, fy, phase)`.
    waves: Vec<(f64, f64, f64)>,
}

const ESF_STEP: f64 = 1.0 / 64.0;
const ESF_HALF: f64 = 6.0;

impl Scene {
    fn new() -> Self {
        let (sin, cos) = EDGE_DEGREES.to_radians().sin_cos();
        const N: usize = 16;
        let tap = |k: usize| (k as f64 + 0.5) / N as f64 - 0.5;
        let esf = (0..=(2.0 * ESF_HALF / ESF_STEP) as usize)
            .map(|i| {
                let d = i as f64 * ESF_STEP - ESF_HALF;
                let mut s = 0.0;
                for u in 0..N {
                    for v in 0..N {
                        s += normal_cdf((d + tap(u) * cos + tap(v) * sin) / LENS_BLUR);
                    }
                }
                s / (N * N) as f64
            })
            .collect();
        let mut rng = Rng(SEED ^ 0x7e87);
        let waves = (0..48)
            .map(|_| {
                // 0.01 to 0.2 cycles per site, evenly over the octaves, so that
                // every level of the alignment pyramid sees some.
                let f = 0.01 * 20f64.powf(rng.uniform());
                let (s, c) = (2.0 * PI * rng.uniform()).sin_cos();
                (f * c, f * s, 2.0 * PI * rng.uniform())
            })
            .collect();
        Self { esf, waves }
    }

    /// Recorded scene (white-balanced, white level 1) at a site centered at
    /// `(x, y)` in reference coordinates.
    fn at(&self, x: f64, y: f64) -> f64 {
        let middle = window(100.0, 300.0, y);
        let mut v = MEAN;
        if middle < 1.0 {
            let t: f64 = self
                .waves
                .iter()
                .map(|(fx, fy, p)| (2.0 * PI * (fx * x + fy * y) + p).sin())
                .sum();
            // RMS 0.05.
            v += (1.0 - middle) * 0.05 * t * (2.0 / self.waves.len() as f64).sqrt();
        }
        let edge = middle * window(8.0, 200.0, x);
        if edge > 0.0 {
            let (sin, cos) = EDGE_DEGREES.to_radians().sin_cos();
            let d = (x - EDGE_CENTER.0) * cos - (y - EDGE_CENTER.1) * sin;
            let p = ((d + ESF_HALF) / ESF_STEP).clamp(0.0, (self.esf.len() - 1) as f64);
            let i = (p as usize).min(self.esf.len() - 2);
            let e = self.esf[i] + (p - i as f64) * (self.esf[i + 1] - self.esf[i]);
            v += edge * (EDGE_LEVELS.0 + (EDGE_LEVELS.1 - EDGE_LEVELS.0) * e - MEAN);
        }
        let grating = middle * window(400.0, 592.0, x);
        if grating > 0.0 {
            v += grating * MEAN * LINE_CONTRAST * (2.0 * PI * TRUE_LINE * x).sin();
        }
        v
    }

    fn frame(&self, to_frame: &Affine, index: usize) -> MemoryFrame {
        let cfa = XTrans::standard();
        let to_ref = to_frame.inverse().expect("invertible transform");
        let mut rng = Rng(SEED ^ (index as u64 + 1).wrapping_mul(0x2545f4914f6cdd1d));
        let mut data = Vec::with_capacity(W * H);
        for y in 0..H {
            for x in 0..W {
                let (rx, ry) = to_ref.apply(x as f64, y as f64);
                let mut v = self.at(rx, ry) as f32 * CHANNEL_GAIN[cfa.color(x, y) as usize];
                let sigma = (ISO500.shot * v.max(0.0) + ISO500.read * ISO500.read).sqrt();
                v += sigma * rng.gaussian() as f32;
                data.push((BLACK + v * (WHITE - BLACK)).round().clamp(0.0, WHITE) as u16);
            }
        }
        MemoryFrame {
            label: format!("xtrans20-{index:02}"),
            width: W,
            height: H,
            cfa,
            calibration: Calibration::uniform(BLACK, WHITE, WB),
            data,
        }
    }

    /// Luma a full-color sensor would record on `grid`.
    fn truth(&self, grid: &OutputGrid) -> Vec<f32> {
        (0..grid.width * grid.height)
            .map(|k| {
                let (x, y) = grid.to_site((k % grid.width) as f64, (k / grid.width) as f64);
                self.at(x, y) as f32
            })
            .collect()
    }
}

/// Error of each frame's position against its command, in sites: a slow
/// drift reaching 0.25 plus an independent offset of 0.075 RMS (both as
/// distances). The home frame defines the coordinates and has none.
fn position_errors() -> Vec<[f64; 2]> {
    let n = XTRANS20.len();
    let mut rng = Rng(SEED ^ 0xd21f7);
    let mut jitter: Vec<[f64; 2]> = (1..n).map(|_| [rng.gaussian(), rng.gaussian()]).collect();
    let k = 0.075 / rms(&jitter);
    jitter.iter_mut().for_each(|j| *j = [j[0] * k, j[1] * k]);
    let mut out = vec![[0.0, 0.0]];
    for (i, j) in jitter.iter().enumerate() {
        let t = (i + 1) as f64 / (n - 1) as f64;
        // A bent path, 0.25 sites from home at the last frame.
        out.push([
            0.25 * 0.8 * t + j[0],
            0.25 * 0.6 * (t * PI / 2.0).sin() + j[1],
        ]);
    }
    out
}

/// Root-mean-square length.
fn rms(v: &[[f64; 2]]) -> f64 {
    (v.iter().map(|e| e[0] * e[0] + e[1] * e[1]).sum::<f64>() / v.len() as f64).sqrt()
}

struct Burst {
    scene: Scene,
    frames: Vec<MemoryFrame>,
    alignment: Alignment,
    /// RMS distance from the true positions, in sites: measured, commanded.
    position_error: (f64, f64),
}

fn burst() -> Burst {
    let scene = Scene::new();
    let plan = ShiftPlan {
        counts: XTRANS20.to_vec(),
        sites_per_count: ShiftPlan::XH2S_SITES_PER_COUNT,
    };
    let errors = position_errors();
    let truth: Vec<Affine> = errors
        .iter()
        .enumerate()
        .map(|(k, e)| {
            let [cx, cy] = plan.commanded(k, 0);
            Affine::translation(cx + e[0], cy + e[1])
        })
        .collect();
    let frames: Vec<MemoryFrame> = std::thread::scope(|s| {
        let scene = &scene;
        let handles: Vec<_> = truth
            .iter()
            .enumerate()
            .map(|(k, t)| s.spawn(move || scene.frame(t, k)))
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    // Small-image alignment settings, as in `synthetic.rs`, with one pyramid
    // level less: the texture bands are too low for patches at the third.
    let params = AlignParams {
        matching: MatchParams {
            levels: 2,
            patch_radius: 6,
            coarse_search: 3,
            grid_step: 8,
            ..MatchParams::default()
        },
        fit: FitParams {
            min_grid_cells: 4,
            ..FitParams::default()
        },
        ..AlignParams::default()
    };
    let alignment = align_with_priors(&refs(&frames), 0, &params, Some(&plan.priors(0))).unwrap();
    for f in &alignment.frames {
        assert!(f.to_frame.is_some(), "{}: {:?}", f.label, f.rejected);
    }
    // Compared where the measured patches are, not only at the center.
    let mut off = Vec::new();
    for (f, t) in alignment.frames.iter().zip(&truth) {
        let m = f.to_frame.unwrap();
        for r in [EDGE, FLAT, GRATING] {
            let (x, y) = (
                r.x as f64 + r.width as f64 / 2.0,
                r.y as f64 + r.height as f64 / 2.0,
            );
            let (a, b) = (m.apply(x, y), t.apply(x, y));
            off.push([a.0 - b.0, a.1 - b.1]);
        }
    }
    let position_error = (rms(&off), rms(&errors));
    Burst {
        scene,
        frames,
        alignment,
        position_error,
    }
}

fn refs(frames: &[MemoryFrame]) -> Vec<&dyn FrameSource> {
    frames.iter().map(|f| f as &dyn FrameSource).collect()
}

/// Amplitude at `f` cycles per site along the rows, in percent of the mean.
/// The grating is vertical, so rows add in phase and noise averages out; a
/// Hann window keeps the two lines from leaking into each other.
fn line_percent(l: &[f32], grid: &OutputGrid, f: f64) -> f64 {
    let mean = l.iter().map(|&v| v as f64).sum::<f64>() / l.len() as f64;
    let (mut re, mut im, mut total) = (0f64, 0f64, 0f64);
    for (k, &v) in l.iter().enumerate() {
        let i = (k % grid.width) as f64;
        let w = 0.5 - 0.5 * (2.0 * PI * (i + 0.5) / grid.width as f64).cos();
        let (s, c) = (2.0 * PI * f * grid.to_site(i, 0.0).0).sin_cos();
        let d = w * (v as f64 - mean);
        re += d * c;
        im += d * s;
        total += w;
    }
    100.0 * 2.0 * re.hypot(im) / total / mean
}

/// RMS difference from the truth after the best gain and offset.
fn detail_error(l: &[f32], truth: &[f32]) -> f64 {
    let n = l.len() as f64;
    let mean = |v: &[f32]| v.iter().map(|&x| x as f64).sum::<f64>() / n;
    let (ml, mt) = (mean(l), mean(truth));
    let (mut num, mut den) = (0f64, 0f64);
    for (&a, &b) in l.iter().zip(truth) {
        num += (a as f64 - ml) * (b as f64 - mt);
        den += (a as f64 - ml).powi(2);
    }
    let g = num / den;
    let matched: Vec<f32> = l
        .iter()
        .map(|&a| (mt + g * (a as f64 - ml)) as f32)
        .collect();
    rmse(&matched, truth)
}

/// What is measured on one picture. Frequencies are in cycles per site,
/// lengths in sites. An edge that cannot be measured gives NaN.
struct Picture {
    mtf50: f64,
    ragged: f64,
    noise: f64,
    detail_error: f64,
    true_line: f64,
    false_line: f64,
}

impl Picture {
    fn measure(scene: &Scene, scale: f64, image: &dyn Fn(Region) -> Vec<f32>) -> Self {
        let grid = OutputGrid::new(EDGE, scale);
        let l = luma(&image(EDGE), WB);
        let (mtf50, ragged) = match slanted_edge(&l, grid.width, grid.height) {
            Ok(e) => (
                e.mtf50,
                edge_raggedness(&l, grid.width, grid.height, e.line).unwrap_or(f64::NAN),
            ),
            Err(_) => (f64::NAN, f64::NAN),
        };
        let flat = OutputGrid::new(FLAT, scale);
        let inset = crop(
            &image(FLAT),
            flat.width,
            3,
            4,
            4,
            flat.width - 8,
            flat.height - 8,
        );
        let lines = OutputGrid::new(GRATING, scale);
        let g = luma(&image(GRATING), WB);
        Self {
            mtf50: mtf50 * scale,
            ragged: ragged / scale,
            noise: patch_noise(&inset, flat.width - 8, WB).luma_relative_std,
            detail_error: detail_error(&l, &scene.truth(&grid)),
            true_line: line_percent(&g, &lines, TRUE_LINE),
            false_line: line_percent(&g, &lines, FALSE_LINE),
        }
    }

    fn values(&self) -> [f64; 6] {
        [
            self.mtf50,
            self.ragged,
            self.noise,
            self.detail_error,
            self.true_line,
            self.false_line,
        ]
    }
}

/// Merges with `params`, measures the home frame through the same merge,
/// Markesteijn's demosaic of it and the merge, prints the bench row under
/// `set` and returns the three.
fn bench(b: &Burst, params: &ResolutionParams, set: &str) -> [Picture; 3] {
    let fr = refs(&b.frames);
    let mut home = b.alignment.clone();
    for f in home.frames.iter_mut().skip(1) {
        f.to_frame = None;
    }
    let merged = |alignment: &Alignment, r: Region| {
        let mut p = params.clone();
        p.region = Some(r);
        let grid = OutputGrid::new(r, p.scale);
        let mut sink = ImageSink::new(grid.width, grid.height);
        merge_resolution(&fr, alignment, &p, &mut sink).unwrap();
        sink.rgb
    };
    let markesteijn = |r: Region| {
        let grid = OutputGrid::new(r, params.scale);
        demosaic::baseline(fr[0], &grid, Demosaic::Markesteijn { passes: 3 }).unwrap()
    };
    let one = Picture::measure(&b.scene, params.scale, &|r| merged(&home, r));
    let mk = Picture::measure(&b.scene, params.scale, &markesteijn);
    let all = Picture::measure(&b.scene, params.scale, &|r| merged(&b.alignment, r));
    let truth = {
        let grid = OutputGrid::new(EDGE, params.scale);
        let l = b.scene.truth(&grid);
        slanted_edge(&l, grid.width, grid.height).unwrap().mtf50 * params.scale
    };

    let gain = 100.0 * (all.mtf50 / one.mtf50.max(mk.mtf50) - 1.0);
    // `ragged_best` is Markesteijn's, as in the bench of the real sets.
    // The leading newline keeps the row off the test harness's own line.
    println!(
        "\n{set}\tsyn\t{:.4}\t{:.4}\t{:.4}\t{gain:+.1}\t{:.4}\t{:.4}\t{:.5}\t{:.5}\t{:.5}\t{:.5}\t{:.5}\t{:.3}\t{:.3}\t{:.3}\t{:.3}",
        one.mtf50,
        mk.mtf50,
        all.mtf50,
        mk.ragged,
        all.ragged,
        one.noise,
        all.noise,
        one.detail_error,
        mk.detail_error,
        all.detail_error,
        one.true_line,
        all.true_line,
        one.false_line,
        all.false_line,
    );
    println!(
        "# one frame / Markesteijn / merge: MTF50 {:.4} / {:.4} / {:.4} cycles per pixel (truth {truth:.4}, merge {gain:+.1}% against the better single picture); raggedness {:.4} / {:.4} / {:.4} pixel; flat noise {:.5} / {:.5} / {:.5}; detail error {:.5} / {:.5} / {:.5}; true line at {TRUE_LINE} {:.3} / {:.3} / {:.3} % (truth {:.3} %); false line at {FALSE_LINE:.3} {:.3} / {:.3} / {:.3} % (truth 0); position error RMS {:.4} pixel measured, {:.4} commanded",
        one.mtf50,
        mk.mtf50,
        all.mtf50,
        one.ragged,
        mk.ragged,
        all.ragged,
        one.noise,
        mk.noise,
        all.noise,
        one.detail_error,
        mk.detail_error,
        all.detail_error,
        one.true_line,
        mk.true_line,
        all.true_line,
        100.0 * LINE_CONTRAST,
        one.false_line,
        mk.false_line,
        all.false_line,
        b.position_error.0,
        b.position_error.1,
    );
    [one, mk, all]
}

fn scale_two() -> ResolutionParams {
    ResolutionParams {
        scale: 2.0,
        ..ResolutionParams::default()
    }
}

#[test]
fn xtrans20_bench() {
    let b = burst();
    let pictures = bench(&b, &scale_two(), "synthetic-xtrans20");
    for p in &pictures {
        assert!(p.values().iter().all(|v| v.is_finite()));
    }
    // Thresholds for the default options, each with a margin below what this
    // bench measured when they were set: MTF50 +5.4% against Markesteijn,
    // detail error a third of Markesteijn's, noise 4.3 times lower than one
    // frame, false line 0.29% against 2.0%.
    let [one, mk, all] = &pictures;
    assert!(
        all.mtf50 > 1.02 * mk.mtf50.max(one.mtf50),
        "merge MTF50 {} vs Markesteijn {} and one frame {}",
        all.mtf50,
        mk.mtf50,
        one.mtf50
    );
    assert!(
        all.detail_error < 0.5 * mk.detail_error,
        "merge detail error {} vs Markesteijn {}",
        all.detail_error,
        mk.detail_error
    );
    assert!(
        all.noise < one.noise / 3.0,
        "merge noise {} vs one frame {}",
        all.noise,
        one.noise
    );
    assert!(
        all.false_line < 0.3 * one.false_line,
        "merge false line {}% vs one frame {}%",
        all.false_line,
        one.false_line
    );
    assert!(
        b.position_error.0 < 0.1,
        "measured position error {}",
        b.position_error.0
    );
}

/// Replaces fields of `base` by name. A name `base` does not have is an
/// error, so a misspelled option cannot pass for one without effect.
fn override_fields(base: &mut Value, changes: &Value, path: &str) {
    let changes = changes
        .as_object()
        .unwrap_or_else(|| panic!("{path}: expected a JSON object of fields"));
    for (name, value) in changes {
        let field = base
            .get_mut(name)
            .unwrap_or_else(|| panic!("{path}: the merger has no option {name:?}"));
        if field.is_object() && value.is_object() {
            override_fields(field, value, &format!("{path}.{name}"));
        } else {
            *field = value.clone();
        }
    }
}

/// The same scene once per option set of `PS_BENCH_OPTIONS`: a JSON object
/// of set names to `ResolutionParams` fields by their serialized names, on
/// top of the defaults at scale 2, for example
/// `{"static": {"robustness": null}, "narrow": {"sigma": 0.3}}`.
/// Each row's set name is `synthetic-xtrans20:<name>`; a number an option
/// set makes unmeasurable prints as NaN.
#[test]
#[ignore = "needs option sets in PS_BENCH_OPTIONS"]
fn xtrans20_bench_options() {
    let text = std::env::var("PS_BENCH_OPTIONS").expect("PS_BENCH_OPTIONS is not set");
    let sets: Value = serde_json::from_str(&text).expect("PS_BENCH_OPTIONS is not JSON");
    let sets = sets.as_object().expect("PS_BENCH_OPTIONS: not an object");
    let b = burst();
    for (name, changes) in sets {
        let mut fields = serde_json::to_value(scale_two()).unwrap();
        override_fields(&mut fields, changes, name);
        let params: ResolutionParams =
            serde_json::from_value(fields).unwrap_or_else(|e| panic!("{name}: {e}"));
        bench(&b, &params, &format!("synthetic-xtrans20:{name}"));
    }
}
