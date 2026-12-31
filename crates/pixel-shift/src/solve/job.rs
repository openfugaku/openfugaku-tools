//! One merge from RAFs to DNG: all steps in their order, and the report. For
//! the command line and for the program that finds sets.

use crate::solve::frames::{Map, Noise, Stack};
use crate::solve::fringes::{self, Fringes};
use crate::solve::merge::{Layout, merge};
use crate::solve::places::Places;
use crate::solve::recompress::{SOFTWARE, baseline, corrections};
use crate::solve::register::{self, Registration};
use crate::solve::samples::Gather;
use crate::solve::solver::{Optics, View};
use crate::solve::tile::{Prior, Setup, units};
use crate::solve::{auto, blur, unsteady};
use crate::{files, system};
use fujimod_multishot::dng::{DngInfo, DngOptions, DngWriter, Packing, XYZ_TO_SRGB};
use fujimod_multishot::source::FrameSource;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// What to do; `Job::new` has the defaults of the command line, and its help
/// says what they mean.
#[derive(Clone, Debug)]
pub struct Job {
    /// The first is the reference.
    pub files: Vec<PathBuf>,
    /// The DNG; more regions: OUT-2.dng, ... Not looked at with `only_law` and
    /// `only_odd`.
    pub out: PathBuf,
    /// What was measured, as JSON. Like the pictures: never over a file.
    pub report: Option<PathBuf>,
    pub scale: f64,
    pub lens: f64,
    pub smooth: Option<f32>,
    pub finish: View,
    pub regions: Vec<Vec<usize>>,
    pub degree: usize,
    pub rounds: usize,
    pub steps: usize,
    pub eps: f32,
    pub detail: f32,
    pub times: f32,
    /// Transform size, tile distance, half width of the cross-fade.
    pub tile: [usize; 3],
    pub all_sites: bool,
    /// auto, file or off
    pub fringes: String,
    pub even_blur: bool,
    pub even_places: bool,
    pub only_law: bool,
    pub only_odd: bool,
    pub packing: Packing,
    pub lens_corrections: bool,
    /// As the first photo says it (upright photos), names, serial numbers and
    /// place: false for the command line, which leaves them out.
    pub personal: bool,
}

impl Job {
    pub fn new(files: Vec<PathBuf>, out: PathBuf) -> Self {
        Self {
            files,
            out,
            report: None,
            scale: 2.,
            lens: 0.4,
            smooth: None,
            finish: View::Sharp,
            regions: vec![],
            degree: 1,
            rounds: 3,
            steps: 300,
            eps: 0.3,
            detail: 1.,
            times: 1.,
            tile: [640, 512, 24],
            all_sites: false,
            fringes: "auto".into(),
            even_blur: true,
            even_places: true,
            only_law: false,
            only_odd: false,
            packing: Packing::Lossless,
            lens_corrections: true,
            personal: false,
        }
    }

    /// Runs in the current thread pool. `say` gets a line per step.
    pub fn run(
        &self,
        say: &(dyn Fn(String) + Sync),
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        run(self, say)
    }
}

/// XYZ (D65) to the X-T4's RAW colors as LibRaw gives it.
pub const XYZ_TO_XT4: [f64; 9] = [
    1.3426, -0.6334, -0.1177, -0.4244, 1.2136, 0.2371, -0.0580, 0.1303, 0.5980,
];

/// Peak memory (MB) and processor time (s) so far; 0 where the system can't be
/// asked this way.
#[cfg(unix)]
pub fn used() -> (f64, f64) {
    // SAFETY: getrusage fills the zeroed struct
    let u = unsafe {
        let mut u: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut u);
        u
    };
    let time = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
    (
        u.ru_maxrss as f64 / if cfg!(target_os = "macos") { 1e6 } else { 1e3 },
        time(u.ru_utime) + time(u.ru_stime),
    )
}

#[cfg(not(unix))]
pub fn used() -> (f64, f64) {
    (0., 0.)
}

fn run(
    job: &Job,
    say: &(dyn Fn(String) + Sync),
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let Job {
        files,
        report,
        finish,
        degree,
        rounds,
        steps,
        eps,
        detail,
        times,
        tile,
        smooth,
        scale,
        lens,
        packing,
        ..
    } = job.clone();
    let (fix, mut regions) = (job.fringes.clone(), job.regions.clone());
    if files.len() < 2 {
        return Err("at least two RAFs are needed".into());
    }
    if !(1. ..=4.).contains(&scale) || !(0. ..=2.).contains(&lens) || !(1..=3).contains(&degree) {
        return Err("scale 1 to 4, lens 0 to 2, degree 1 to 3, at least one thread".into());
    }
    let outs: Vec<PathBuf> = match job.only_law || job.only_odd {
        true => vec![],
        false => (0..regions.len().max(1))
            .map(|i| numbered(&job.out, i + 1))
            .collect(),
    };
    outs.iter().try_for_each(|o| files::is_dng(o))?;
    files::all_new(outs.iter().chain(&report).map(|p| p.as_path()))?;
    let clock = Instant::now();

    let (mut stack, raf) = Stack::read(&files, !job.all_sites)?;
    if regions.is_empty() {
        regions.push(vec![0, 0, stack.w, stack.h]);
    }
    for r in &regions {
        if r[2] == 0 || r[3] == 0 || r[0] + r[2] > stack.w || r[1] + r[3] > stack.h {
            return Err(
                format!("a region lies outside the {} x {} frame", stack.w, stack.h).into(),
            );
        }
    }
    let names: Vec<String> = files
        .iter()
        .map(|f| f.to_string_lossy().into_owned())
        .collect();
    say(format!(
        "read {} frames of {} x {}",
        files.len(),
        stack.w,
        stack.h
    ));
    let optics = Optics::new(tile[0], scale, lens);
    let first = register::start(&stack);
    if let Some(c) = &stack.changing {
        let by = c
            .amplification
            .iter()
            .map(|k| format!("{k:.2}"))
            .collect::<Vec<_>>()
            .join(" ");
        say(format!(
            "the exposure changed during the set; amplification against the first photo: {by}; \
             noise of its flat parts {:.2} * signal",
            c.grain
        ));
    }
    let hot = stack.drop_hot(
        &first,
        Noise {
            a: stack.changing.as_ref().map_or(1.2, |c| c.grain.max(1.2)),
            b: 5.,
        },
    );
    say(format!("left out {hot} hot or dead photosites"));
    let before = used().1;
    let places = if job.even_places {
        Places::measure(&stack)
    } else {
        None
    };
    if let Some(p) = &places {
        p.apply(&mut stack);
        say(format!(
            "{} ({:.0} s of processor time)",
            p.describe(),
            used().1 - before
        ));
    } else if job.even_places {
        say(
            "too little of the scene is smooth to compare the places of the color pattern; they \
             stay as they are"
                .into(),
        );
    }
    let blocks = Map::means(&stack, 0, 0.);
    let mut means = blocks.clone();
    means.iter_mut().for_each(|m| m.blur(16. / 6.));

    let start = Registration {
        warps: first.clone(),
        gains: register::start_gains(&stack),
        noise: Noise { a: 1., b: 0. },
        local: vec![],
        moved: 0.,
    };
    let spots = register::spread_tiles(&stack, &blocks[1], tile[0], scale, 8, 5, true);
    let opt = register::Options {
        degree,
        rounds,
        steps,
        eps: 3. * eps,
        ..Default::default()
    };
    let reg = register::refine(&stack, &optics, &spots, &means, start, &opt, say);
    let even = register::spread_tiles(&stack, &blocks[1], tile[0], scale, 5, 4, false);
    // The faulty photosites that `drop_hot` can't see. The noise is that of
    // flat parts, with 3 RAW units of read noise: the registration's own also
    // contains what the picture misses at sharp detail.
    let flat = Map::fine(&stack, &reg.warps, &reg.gains, &means[1]).1;
    let before = used().1;
    let noise = Noise { a: flat, b: 10. };
    let changed = unsteady::even_out(&mut stack, &reg.warps, &reg.gains, noise, &blocks);
    say(format!(
        "evened out places that changed during the set ({:.0} s of processor time)",
        used().1 - before
    ));
    if let Some(m) = told(&changed, scale) {
        say(m);
    }
    let before = used().1;
    let odd = stack.drop_odd(&reg.warps, &reg.gains, noise);
    say(format!(
        "left out {} more photosites that disagree with others that saw the same places ({:.0} s \
         of processor time)",
        odd.len(),
        used().1 - before
    ));
    if job.only_odd {
        if let Some(path) = report {
            files::write_new(
                &path,
                &serde_json::to_string(&json!({
                    "hot": hot, "places": places, "changed": changed, "odd": odd,
                    "flat_noise": flat, "gains": reg.gains, "files": names,
                }))?,
            )?;
        }
        let (memory, cpu) = used();
        say(format!(
            "done, {cpu:.0} s of processor time, {memory:.0} MB at the peak"
        ));
        return Ok(());
    }
    // they were still in the maps of brightness and detail
    let blocks = Map::means(&stack, 0, 0.);
    let mut means = blocks.clone();
    means.iter_mut().for_each(|m| m.blur(16. / 6.));
    let (fine, flat) = Map::fine(&stack, &reg.warps, &reg.gains, &means[1]);
    let part = |p: f64| {
        let mut v = fine.v.clone();
        v.sort_by(f32::total_cmp);
        v[((v.len() - 1) as f64 * p) as usize]
    };
    let spread = [0.02, 0.1, 0.25, 0.5, 0.75, 0.9, 0.98].map(part);
    say(format!(
        "noise of flat parts {flat:.2} * signal; fine contrast against the frame's median, 2 to \
         98 % of the area: {spread:.2?}"
    ));
    let expected = |noise| {
        let mut u = units(&stack, &means, noise, scale, Prior::Signal);
        u.iter_mut().for_each(|m| {
            m.v.iter_mut()
                .zip(&fine.v)
                .for_each(|(u, f)| *u *= f.powf(detail))
        });
        u
    };
    let unit = expected(reg.noise);
    let prior = Fringes::from_file(&raf.lens.fringes, stack.w, stack.h);
    if let Some(p) = &prior {
        let at = |k| {
            fringes::AT
                .map(|r| format!("{:+.2}", p.outward(k, r)))
                .join(" ")
        };
        say(format!(
            "the RAF's own values for the fringes: red {}, blue {} px outwards at 25 / 50 / 75 / \
             90 / 100 % of the way to the corner",
            at(0),
            at(2)
        ));
    }
    let none = Fringes::none(stack.w, stack.h);
    let (law, found, windows) = match fix.as_str() {
        "off" => (none, [None, None, None], Default::default()),
        "file" => (
            prior.ok_or("the RAF has no values for the fringes; use --fringes auto or off")?,
            [None, None, None],
            Default::default(),
        ),
        _ => {
            let unit = expected(reg.noise);
            let g = Gather {
                stack: &stack,
                warps: &reg.warps,
                gains: &reg.gains,
                noise: reg.noise,
                fringes: None,
            };
            let quick = Setup {
                gather: g,
                unit: &unit,
                means: &means,
                lambda: [20.; 3],
                steps,
                eps: 3. * eps,
            };
            fringes::measure(
                &quick,
                &optics,
                &fringes::tiles(&stack, &blocks[1], tile[0], scale),
                &prior.unwrap_or(none),
                job.even_blur,
                say,
            )
        }
    };
    let colors = json!({
        "mode": fix, "law": law, "file": prior, "measured": found, "at": fringes::AT,
        "blur": if job.even_blur && fix == "auto" { "auto" } else { "off" },
        "blur_at": blur::AT,
    });
    if job.only_law {
        if let Some(path) = report {
            files::write_new(
                &path,
                &serde_json::to_string(
                    &json!({"fringes": colors, "windows": windows, "files": names}),
                )?,
            )?;
        }
        let (memory, cpu) = used();
        say(format!(
            "done, {cpu:.0} s of processor time, {memory:.0} MB at the peak"
        ));
        return Ok(());
    }
    let gather = |noise| Gather {
        stack: &stack,
        warps: &reg.warps,
        gains: &reg.gains,
        noise,
        fringes: Some(&law),
    };
    let trial = Setup {
        gather: gather(reg.noise),
        unit: &unit,
        means: &means,
        lambda: [20.; 3],
        steps,
        eps: 3. * eps,
    };
    let choice = auto::choose(&trial, &optics, &even);
    say(format!(
        "noise variance = {:.3} * signal {:+.1}; smoothness R {:.1} G {:.1} B {:.1}",
        choice.noise.a, choice.noise.b, choice.lambda[0], choice.lambda[1], choice.lambda[2]
    ));
    let (unit, lambda) = match smooth {
        None => (expected(choice.noise), choice.lambda.map(|l| l * times)),
        Some(v) => (
            units(&stack, &means, choice.noise, scale, Prior::Fixed(v)),
            [v * v; 3],
        ),
    };
    let setup = Setup {
        gather: gather(choice.noise),
        unit: &unit,
        means: &means,
        lambda,
        steps,
        eps,
    };

    let layout = Layout::new(&stack, scale, tile[0], tile[1], tile[2]);
    let px = |v: usize| (v as f64 * scale).round() as usize;
    let stem = |f: &PathBuf| {
        f.file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    };
    let info = DngInfo {
        make: "FUJIFILM".into(),
        model: raf.model.clone(),
        wb: raf.calibration().wb,
        color_matrix: if raf.model.contains("X-T4") {
            XYZ_TO_XT4
        } else {
            XYZ_TO_SRGB
        },
    };
    let mut options = DngOptions {
        packing,
        complete_first: Some(system::mark()),
        software: Some(SOFTWARE.into()),
        description: Some(format!(
            "pixel shift, {} photos, {} to {}",
            files.len(),
            stem(&files[0]),
            stem(&files[files.len() - 1])
        )),
        date: raf.exposure.datetime.clone(),
        baseline_exposure: baseline(raf.exposure_bias),
        exif: raf.exif.shot.clone(),
        ..Default::default()
    };
    if job.personal {
        options.orientation = raf.exif.orientation;
        options.tags = raf.exif.names.clone();
        options.exif.extend(raf.exif.serials.iter().cloned());
        options.gps = raf.exif.gps.clone();
    }
    let strip = 64;
    let mut pictures = vec![];
    for (i, r) in regions.iter().enumerate() {
        let name = &outs[i];
        let area = [
            px(r[0]),
            px(r[1]),
            px(r[2]).min(layout.width - px(r[0])),
            px(r[3]).min(layout.height - px(r[1])),
        ];
        if job.lens_corrections {
            let (opcodes, m) = corrections(&raf, area, [layout.width, layout.height]);
            options.opcodes = opcodes;
            say(m);
        }
        let mut dng = DngWriter::create_with(name, area[2], area[3], strip, &info, &options)?;
        let stats = merge(
            &setup,
            &optics,
            &layout,
            area,
            finish,
            choice.noise,
            strip,
            &mut dng,
            say,
        )?;
        dng.finish()?;
        say(format!(
            "{}: {} x {}; neighboring tiles differ by at most {:.2} of a photosite's noise (rms \
             {:.4}); {:.1} steps on average, {} at most, last change {:.3}",
            name.display(),
            area[2],
            area[3],
            stats.seams.worst,
            stats.seams.rms,
            stats.mean_steps,
            stats.most_steps,
            stats.change
        ));
        pictures.push(json!({"file": name.to_string_lossy(), "region": r, "stats": stats}));
    }
    let (seconds, (memory, cpu)) = (clock.elapsed().as_secs_f64(), used());
    say(format!(
        "done, {cpu:.0} s of processor time, {memory:.0} MB at the peak"
    ));
    if let Some(path) = report {
        let frames: Vec<_> = (0..files.len())
            .map(|j| {
                let l: Vec<_> = reg.local.iter().filter(|l| l.frame == j).collect();
                let rms = |f: &dyn Fn(&register::Local) -> f64| {
                    (l.iter().map(|l| f(l).powi(2)).sum::<f64>() / l.len().max(1) as f64).sqrt()
                };
                let warp = &reg.warps[j];
                json!({
                    "file": stack.names[j], "gain": reg.gains[j],
                    "start": first[j].affine(), "affine": warp.affine(),
                    "dx": warp.dx, "dy": warp.dy,
                    "tiles_still_want_px": [rms(&|l| l.dx), rms(&|l| l.dy)],
                    "noise_px": rms(&|l| l.err),
                })
            })
            .collect();
        let r = json!({
            "pictures": pictures, "seconds": seconds, "cpu_seconds": cpu, "peak_mb": memory,
            "scale": scale, "lens": lens, "smooth": smooth, "lambda": lambda, "choice": choice,
            "degree": degree, "tile": tile, "steps": steps, "eps": eps, "detail": detail,
            "times": times, "hot": hot, "places": places, "changed": changed, "odd": odd,
            "changing": stack.changing, "fringes": colors, "flat_noise": flat,
            "fine_contrast": spread, "last_registration_move_px": reg.moved,
            "frames": frames, "local": reg.local,
        });
        files::write_new(&path, &serde_json::to_string_pretty(&r)?)?;
    }
    Ok(())
}

/// Lines that begin like this are meant for whoever looks at the picture
/// (the program shows them at the end).
pub const LOOK: &str = "look at: ";

/// The line about places that changed, in samples of the picture.
fn told(places: &[unsteady::Place], scale: f64) -> Option<String> {
    let px = |v: usize| (v as f64 * scale).round() as usize;
    let some: Vec<_> = places
        .iter()
        .take(3)
        .map(|p| format!("{}, {} ({} x {})", px(p.x), px(p.y), px(p.w), px(p.h)))
        .collect();
    let rest = if places.len() > 3 {
        format!(" and {} more", places.len() - 3)
    } else {
        String::new()
    };
    (!places.is_empty()).then(|| {
        format!(
            "{LOOK}light or something else changed during the set at x, y (width x height) \
             {}{rest}; the picture has the mean of what the photos saw there",
            some.join("; ")
        )
    })
}

/// OUT.dng for the first picture, OUT-2.dng for the second
fn numbered(out: &Path, i: usize) -> PathBuf {
    if i == 1 {
        return out.into();
    }
    let mut name = out.file_stem().unwrap_or_default().to_os_string();
    name.push(format!("-{i}.dng"));
    out.with_file_name(name)
}
