//! `pixel-shift solve`: one merge with every option at hand; see `USAGE`.

use crate::solve::job::Job;
use crate::solve::recompress::recompress;
use crate::solve::solver::View;
use fujimod_multishot::dng::Packing;
use std::path::PathBuf;
use std::time::Instant;

const USAGE: &str = "pixel-shift solve --out OUT.dng [options] REF.RAF OTHER.RAF ...
Merges pixel-shifted X-Trans RAFs into one linear DNG by solving for the picture
that explains every photosite. The first photo is the reference.
  --scale 2            picture samples per photosite
  --lens 0.4           sigma of the lens blur (px) that the solve assumes and
                       `sharp` takes out
  --smooth auto|NUM    weight of the smoothness term; auto: from left-out
                       photosites, following the brightness
  --fringes auto|file|off
                       the lens's color fringes: measured on the photos and
                       taken out, or by the RAF's own values, or left in
  --blur auto|off      how much more blurred than green red and blue are:
                       measured on the photos and evened out (only with
                       --fringes auto), or not looked at
  --even auto|off      how the places of the color pattern differ in
                       sensitivity (a fine grid in the picture): measured on
                       the photos and evened out, or left in
  --finish sharp|seen  sharp: blur taken out; seen: as the camera saw it
  --region X,Y,W,H     only this part of the reference photo (photosites); the
                       same picture as cut from the full one. Given more than
                       once: OUT.dng, OUT-2.dng, ...
  --threads 7
  --report FILE.json
  --compress lossless|none
  --lens-corrections opcode|off
                       the camera's own corrections for distortion and
                       vignetting, as instructions that the DNG reader
                       follows, or not at all
pixel-shift solve --recompress IN.dng OUT.dng [--like REF.RAF]
  writes an uncompressed DNG of this program again, compressed; with the
  reference RAF also with its EXIF and lens corrections
For tests:
  --degree 1           registration: 1 affine, 2 and 3 polynomials over the frame
  --rounds 3           registration rounds
  --steps 300          conjugate gradient steps at most
  --eps 0.3            stop when ten steps change the picture nowhere by more
                       than this part of a photosite's noise
  --detail 1           how much the expected detail follows the measured fine
                       contrast around (0: only the brightness)
  --times 1            factor on the automatic smoothness
  --tile N,STRIDE,HALF transform size, tile distance, half width of the
                       cross-fade (640,512,24)
  --law                only find the law of the color fringes (with every window
                       in the report); no picture, no --out
  --odd-only           only find the faulty photosites (all in the report); no
                       picture, no --out
  --all-sites          also use the green photosites of the X-T4 that record
                       fine detail differently";

fn numbers<T: std::str::FromStr>(s: &str, n: usize) -> Result<Vec<T>, String> {
    let v: Vec<T> = s
        .split(',')
        .map(|p| p.trim().parse().map_err(|_| format!("not a number: {p}")))
        .collect::<Result<_, _>>()?;
    if v.len() == n {
        Ok(v)
    } else {
        Err(format!("{n} numbers expected: {s}"))
    }
}

/// `args`: what follows `solve` on the command line.
pub fn run(args: Vec<String>) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (mut out, mut files, mut threads) = (None, vec![], 7usize);
    let (mut again, mut like) = (None, None);
    let mut job = Job::new(vec![], PathBuf::new());
    let mut args = args.into_iter();
    while let Some(a) = args.next() {
        let mut next = || args.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--out" => out = Some(next()?),
            "--report" => job.report = Some(next()?.into()),
            "--scale" => job.scale = next()?.parse()?,
            "--lens" => job.lens = next()?.parse()?,
            "--smooth" => {
                let v = next()?;
                job.smooth = if v == "auto" { None } else { Some(v.parse()?) }
            }
            "--finish" => {
                job.finish = match next()?.as_str() {
                    "seen" => View::Seen,
                    "sharp" => View::Sharp,
                    v => return Err(format!("--finish seen or sharp, not {v}").into()),
                }
            }
            "--region" => job.regions.push(numbers::<usize>(&next()?, 4)?),
            "--threads" => threads = next()?.parse()?,
            "--degree" => job.degree = next()?.parse()?,
            "--rounds" => job.rounds = next()?.parse()?,
            "--steps" => job.steps = next()?.parse()?,
            "--eps" => job.eps = next()?.parse()?,
            "--times" => job.times = next()?.parse()?,
            "--detail" => job.detail = next()?.parse()?,
            "--tile" => {
                job.tile = numbers(&next()?, 3)?
                    .try_into()
                    .map_err(|_| "three numbers")?
            }
            "--fringes" => {
                job.fringes = next()?;
                if !["auto", "file", "off"].contains(&job.fringes.as_str()) {
                    return Err(format!("--fringes auto, file or off, not {}", job.fringes).into());
                }
            }
            "--compress" => {
                job.packing = match next()?.as_str() {
                    "lossless" => Packing::Lossless,
                    "none" => Packing::None,
                    v => return Err(format!("--compress lossless or none, not {v}").into()),
                }
            }
            "--lens-corrections" => {
                job.lens_corrections = match next()?.as_str() {
                    "opcode" => true,
                    "off" => false,
                    v => return Err(format!("--lens-corrections opcode or off, not {v}").into()),
                }
            }
            "--recompress" => again = Some((next()?, next()?)),
            "--like" => like = Some(next()?),
            "--blur" => {
                job.even_blur = match next()?.as_str() {
                    "auto" => true,
                    "off" => false,
                    v => return Err(format!("--blur auto or off, not {v}").into()),
                }
            }
            "--even" => {
                job.even_places = match next()?.as_str() {
                    "auto" => true,
                    "off" => false,
                    v => return Err(format!("--even auto or off, not {v}").into()),
                }
            }
            "--law" => job.only_law = true,
            "--odd-only" => job.only_odd = true,
            "--all-sites" => job.all_sites = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            _ if a.starts_with('-') => return Err(format!("unknown option {a}\n{USAGE}").into()),
            _ => files.push(PathBuf::from(a)),
        }
    }
    if let Some((from, to)) = again {
        if !files.is_empty() || out.is_some() {
            return Err(
                "--recompress takes two DNGs and no photos; the reference goes after --like".into(),
            );
        }
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads.max(1))
            .build_global()?;
        return recompress(
            &from,
            &to,
            like.as_deref(),
            job.lens_corrections,
            job.packing,
            &|m| eprintln!("{m}"),
        );
    }
    if like.is_some() {
        return Err("--like belongs to --recompress".into());
    }
    let out: String = if job.only_law || job.only_odd {
        out.unwrap_or_default()
    } else {
        out.ok_or(USAGE)?
    };
    if threads == 0 {
        return Err("scale 1 to 4, lens 0 to 2, degree 1 to 3, at least one thread".into());
    }
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build_global()?;
    (job.files, job.out) = (files, out.into());
    let clock = Instant::now();
    job.run(&|m| eprintln!("{:6.1} s  {m}", clock.elapsed().as_secs_f32()))
}
