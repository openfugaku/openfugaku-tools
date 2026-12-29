//! Merges the sets that were found: room on the disk and in memory, progress,
//! names, and plain words when something goes wrong.

use crate::files::{self, Unfinished, check_space, unfinished_name};
use crate::findsets::{Found, span};
use crate::rafinfo::{DAMAGED, Photo};
use crate::solve::job::{Job, LOOK};
use crate::stacks::{self, Stack, Stacker};
use crate::talk::{Talk, about, left};
use crate::{Problem, Res, picture, problem};
use std::error::Error;
use std::io::{self, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

/// 12480 x 8320, compressed: 270 to 345 MB so far, more for noisy photos; the
/// JPEG is mostly 40 to 90 MB.
pub const DNG_BYTES: u64 = 450_000_000;
pub const JPEG_BYTES: u64 = 110_000_000;

/// Memory of a merge, measured: the photos themselves, what is there
/// once, and what each processor core works on.
const PER_PHOTO: u64 = 52_000_000;
const ONCE: u64 = 770_000_000;
const PER_THREAD: u64 = 110_000_000;

/// How much of the whole work is done when the solver says this (20 photos, 4
/// threads); the rows of tiles then share the rest evenly.
const STAGES: [(&str, f64); 10] = [
    ("read ", 0.01),
    ("left out", 0.015),
    ("registration round 1", 0.045),
    ("registration round 2", 0.065),
    ("registration round 3", 0.085),
    ("fringes, pass 1", 0.125),
    ("fringes, pass 2", 0.14),
    ("fringes, pass 3", 0.15),
    ("fringes, pass 4", 0.16),
    ("noise variance", 0.23),
];

pub type Failed = Box<dyn Error + Send + Sync>;
pub type Solver = dyn Fn(&Job, &(dyn Fn(String) + Sync)) -> Result<(), Failed> + Sync;

/// What was asked for, and the parts of the outside world that the tests
/// replace.
pub struct Work<'a> {
    pub out: PathBuf,
    pub jpeg: bool,
    pub keep_raws: bool,
    pub threads: usize,
    pub log: Option<PathBuf>,
    pub talk: &'a Talk,
    pub solver: &'a Solver,
    pub stacker: &'a Stacker<'a>,
    pub free_space: &'a (dyn Fn(&Path) -> io::Result<u64> + Sync),
    pub free_memory: &'a (dyn Fn() -> Option<u64> + Sync),
}

/// s for n photos, before the first measured value.
pub fn merge_time(n: usize) -> f64 {
    50. + 15. * n as f64
}

/// How much of the work is done after this line of the solver.
pub fn done_part(line: &str) -> Option<f64> {
    if let Some((front, _)) = line.split_once(" rows of tiles") {
        let mut n = front.rsplit(' ');
        let (all, _, done) = (
            n.next()?.parse::<f64>().ok()?,
            n.next()?,
            n.next()?.parse::<f64>().ok()?,
        );
        let last = STAGES[STAGES.len() - 1].1;
        return Some(last + (1. - last) * done / all);
    }
    STAGES
        .iter()
        .find(|(word, _)| line.contains(word))
        .map(|s| s.1)
}

/// How many threads fit into the free memory, at most `threads`.
pub fn threads_that_fit(photos: usize, threads: usize, free: Option<u64>) -> Res<usize> {
    let Some(free) = free else { return Ok(threads) };
    let base = ONCE + PER_PHOTO * photos as u64;
    if free < base + PER_THREAD {
        let gb = |v: u64| v as f64 / 1e9;
        return problem!(
            "not enough memory: {photos} photos take at least {:.1} GB, and {:.1} GB are free. \
             Close other programs and try again.",
            gb(base + PER_THREAD),
            gb(free)
        );
    }
    Ok(threads.min(((free - base) / PER_THREAD) as usize))
}

fn title(s: &Found) -> String {
    format!(
        "{} {}{}",
        s.photos[0].time.day(),
        s.photos[0].name,
        if s.partial {
            format!(" ({} of {})", s.photos.len(), s.whole())
        } else {
            String::new()
        }
    )
}

/// Is this picture made of the set that begins with p? Two cameras can use the
/// same number on the same day. When in doubt, yes: nothing is made twice.
fn same(dng: &Path, p: &Photo) -> bool {
    picture::taken(dng).is_none_or(|(time, serial)| {
        crate::rafinfo::Time::read(&time).is_none_or(|t| t == p.time)
            && (serial.is_empty() || p.body.serial.is_empty() || serial == p.body.serial)
    })
}

/// The names (without ending) of the sets' pictures. Of two different sets that
/// would get the same one, the second gets a number.
pub fn titles(sets: &[Found], out: &Path) -> Vec<String> {
    let mut used: Vec<String> = vec![];
    for s in sets {
        let base = title(s);
        let name = (1..)
            .map(|i| {
                if i == 1 {
                    base.clone()
                } else {
                    format!("{base} ({i})")
                }
            })
            .find(|n| {
                let dng = out.join(format!("{n}.dng"));
                !used.contains(n) && (!dng.exists() || same(&dng, &s.photos[0]))
            });
        used.push(name.unwrap());
    }
    used
}

impl Work<'_> {
    fn say(&self, t: impl AsRef<str>) {
        self.talk.say(t);
    }

    fn room(&self, need: u64, what: &str) -> Res<()> {
        check_space(&self.out, need, what, &|p| (self.free_space)(p))
    }

    /// Merges all sets, then puts the stacks together; one that fails doesn't
    /// stop the others. False if one did.
    pub fn work(&self, sets: &[Found], stacks: &[Stack]) -> bool {
        let (names, mut good) = (titles(sets, &self.out), !sets.is_empty());
        if !stacks.is_empty() {
            // better known now than after an hour
            if let Err(e) = self.room(self.needs(sets, stacks, &names), "all of it") {
                self.say(format!(
                    "\nCareful: {e}\nIt starts anyway and makes what fits."
                ));
            }
        }
        let mut failed = vec![];
        for (i, (s, name)) in sets.iter().zip(&names).enumerate() {
            let nth = if sets.len() > 1 {
                format!("{} of {}: ", i + 1, sets.len())
            } else {
                String::new()
            };
            self.say(format!("\n{nth}{}, {}", span(&s.photos), s.kind()));
            if let Err(e) = self.finish(s, name) {
                good = false;
                failed.push(i);
                self.say(format!("  This set failed: {e}"));
            }
        }
        for s in stacks {
            self.say(format!("\nFocus stack {}, {}", s.span(), s.kind()));
            let bad = failed.iter().filter(|i| s.holds(&sets[**i])).count();
            let end = if bad > 0 {
                problem!(
                    "{bad} of its positions could not be merged. When that is solved, start \
                     again: finished pictures are not made a second time."
                )
            } else {
                self.pile(
                    s,
                    &self.files(s, sets, &names),
                    &self.stack_title(s, sets, &names),
                )
            };
            if let Err(e) = end {
                good = false;
                self.say(format!("  The stack was not put together: {e}"));
            }
        }
        good
    }

    /// The pictures of a stack's positions.
    fn files(&self, s: &Stack, sets: &[Found], names: &[String]) -> Vec<PathBuf> {
        let name = |p: &Found| {
            sets.iter()
                .position(|q| Arc::ptr_eq(&p.photos[0], &q.photos[0]))
                .map_or_else(|| title(p), |i| names[i].clone())
        };
        s.positions
            .iter()
            .map(|p| self.out.join(format!("{}.dng", name(p))))
            .collect()
    }

    /// "2026-01-31 DSCF0002 stack"; with a number if there is one of other
    /// positions.
    fn stack_title(&self, s: &Stack, sets: &[Found], names: &[String]) -> String {
        let first = s.first();
        let base = sets
            .iter()
            .position(|q| Arc::ptr_eq(&first.photos[0], &q.photos[0]))
            .map_or_else(|| title(first), |i| names[i].clone())
            + " stack";
        let free = |n: &String| {
            let dng = self.out.join(format!("{n}.dng"));
            !dng.exists() || same(&dng, s.middle())
        };
        (1..)
            .map(|i| {
                if i == 1 {
                    base.clone()
                } else {
                    format!("{base} ({i})")
                }
            })
            .find(free)
            .unwrap()
    }

    /// Bytes for everything that isn't there yet, with what a stack needs while
    /// it works.
    fn needs(&self, sets: &[Found], stacks: &[Stack], names: &[String]) -> u64 {
        let there = |n: &str| self.out.join(format!("{n}.dng")).exists();
        let one = DNG_BYTES + if self.jpeg { JPEG_BYTES } else { 0 };
        let raws = |s: &Found| {
            if self.keep_raws {
                bytes(s.photos.iter().map(|p| &**p))
            } else {
                0
            }
        };
        let todo: Vec<&Stack> = stacks
            .iter()
            .filter(|s| !there(&self.stack_title(s, sets, names)))
            .collect();
        sets.iter()
            .zip(names)
            .filter(|(_, n)| !there(n))
            .map(|(s, _)| one + raws(s))
            .sum::<u64>()
            + one * todo.len() as u64
            + todo
                .iter()
                .map(|s| stacks::scratch(s.positions.len()))
                .max()
                .unwrap_or(0)
    }

    /// What the stacks cost, before anything is done.
    pub fn costs(&self, sets: &[Found], stacks: &[Stack]) {
        let names = titles(sets, &self.out);
        for s in stacks {
            let files = self.files(s, sets, &names);
            let (n, todo) = (files.len(), files.iter().filter(|f| !f.exists()).count());
            if self
                .out
                .join(format!("{}.dng", self.stack_title(s, sets, &names)))
                .exists()
            {
                self.say(format!(
                    "Focus stack {}: its picture is there already.",
                    s.span()
                ));
                continue;
            }
            let merges = match todo {
                0 => "all its positions are merged already".to_string(),
                _ => format!(
                    "{} to merge {todo} position{}",
                    about(
                        s.positions
                            .iter()
                            .zip(&files)
                            .filter(|(_, f)| !f.exists())
                            .map(|(p, _)| merge_time(p.photos.len()))
                            .sum()
                    ),
                    if todo == 1 { "" } else { "s" }
                ),
            };
            let gb = |v: u64| v as f64 / 1e9;
            let one = DNG_BYTES + if self.jpeg { JPEG_BYTES } else { 0 };
            self.say(format!(
                "Focus stack {}: {merges}, then {} to put them together. On the disk: {:.1} GB \
                 for the pictures, and {:.1} GB more while it is put together.",
                s.span(),
                about(stacks::time(n)),
                gb(one * (todo as u64 + 1)),
                gb(stacks::scratch(n))
            ));
        }
    }

    /// One stack, from the finished pictures of its positions, unless it is
    /// there.
    fn pile(&self, s: &Stack, files: &[PathBuf], name: &str) -> Res<()> {
        let [dng, pic] = ["dng", "jpg"].map(|e| self.out.join(format!("{name}.{e}")));
        if dng.exists() && (pic.exists() || !self.jpeg) {
            self.say(format!(
                "  This picture is there already: {}\n  To make it again, move or rename it first.",
                dng.display()
            ));
            return Ok(());
        }
        let n = files.len();
        let (mut took, mut look) = (String::new(), None);
        if !dng.exists() {
            s.said.iter().for_each(|t| self.say(format!("  {t}")));
            self.room(
                stacks::scratch(n) + DNG_BYTES + if self.jpeg { JPEG_BYTES } else { 0 },
                "putting the stack together",
            )?;
            let free = (self.free_memory)().unwrap_or(u64::MAX);
            if free < stacks::LEAST_MEMORY {
                return problem!(
                    "not enough memory: it takes at least {:.1} GB, and {:.1} GB are free. Close \
                     other programs and try again.",
                    stacks::LEAST_MEMORY as f64 / 1e9,
                    free as f64 / 1e9
                );
            }
            let part = Unfinished::new(unfinished_name(&self.out, name, "dng"));
            let names = s
                .positions
                .iter()
                .map(|p| p.photos[0].name.clone())
                .collect();
            let job = stacks::Job {
                files: files.to_vec(),
                names,
                to_infinity: s.to_infinity(),
                out: part.0.clone(),
                scratch: self.out.clone(),
                threads: self.threads,
                memory: stacks::MEMORY.min(free - stacks::AROUND),
            };
            let (line, t0, guess) = (
                self.talk.line(format!("Putting {n} positions together")),
                Instant::now(),
                stacks::time(n),
            );
            line.show(0., Some(guess));
            let say = |q: f64| line.show(q, left(q, t0).or(Some(guess * (1. - q))));
            let run = catch_unwind(AssertUnwindSafe(|| (self.stacker)(&job, &say)))
                .unwrap_or_else(|_| Err("an error in the program itself; please report it".into()));
            drop(line);
            look = Some(
                run.and_then(|l| Ok((part.put(&dng)?, l).1))
                    .map_err(|e| self.plain_stack(&e, files))?,
            );
            took = format!(", {:.0} s", t0.elapsed().as_secs_f64());
        }
        let size = |p: &Path| std::fs::metadata(p).map_or(0., |m| m.len() as f64 / 1e6);
        self.say(format!(
            "  Picture: {} ({:.0} MB{took})",
            dng.display(),
            size(&dng)
        ));
        if self.jpeg && !pic.exists() {
            self.room(JPEG_BYTES, "the JPEG")?;
            let part = Unfinished::new(unfinished_name(&self.out, name, "jpg"));
            picture::jpeg(&dng, &s.middle().path, &part.0)
                .and_then(|_| part.put(&pic))
                .map_err(|e| self.plain_stack(&e.into(), files))?;
            self.say(format!(
                "  JPEG:    {} ({:.0} MB)",
                pic.display(),
                size(&pic)
            ));
        }
        match look {
            Some(l) if !l.is_empty() => self.say(format!("  Look at: {}.", l.join("; "))),
            Some(_) => self.say("  Nothing looked wrong."),
            None => (),
        }
        Ok(())
    }

    fn plain_stack(&self, e: &Failed, files: &[PathBuf]) -> Problem {
        let kind = e.downcast_ref::<io::Error>().map(|e| e.kind());
        Problem(if !self.out.exists() {
            files::gone(&self.out)
        } else if let Some(f) = files.iter().find(|f| !f.exists()) {
            format!("{} is not there any more.", f.display())
        } else if kind == Some(io::ErrorKind::StorageFull) {
            format!("the disk of {} is full.", self.out.display())
        } else {
            format!("{e}.").replace("..", ".")
        })
    }

    /// One set, unless its picture is there.
    fn finish(&self, s: &Found, name: &str) -> Res<()> {
        let [dng, pic] = ["dng", "jpg"].map(|e| self.out.join(format!("{name}.{e}")));
        let raws = self.out.join(format!("{name} RAFs"));
        if dng.exists() && (pic.exists() || !self.jpeg) {
            self.say(format!(
                "  This picture is there already: {}\n  To make it again, move or rename it first.",
                dng.display()
            ));
            return Ok(());
        }
        let (mut took, mut look) = (String::new(), s.warnings.clone());
        if !dng.exists() {
            if self.keep_raws {
                self.keep(s, &raws)?;
            }
            self.room(
                DNG_BYTES + if self.jpeg { JPEG_BYTES } else { 0 },
                "the picture",
            )?;
            let threads = threads_that_fit(s.photos.len(), self.threads, (self.free_memory)())?;
            if threads < self.threads {
                self.say(format!(
                    "  Little memory is free, so only {threads} of {} processor cores work on it: \
                     it takes longer.",
                    self.threads
                ));
            }
            std::fs::create_dir_all(&self.out).map_err(|e| self.plain(&e.into(), s))?;
            let t0 = Instant::now();
            look.extend(
                self.merge(s, name, &dng, threads)
                    .map_err(|e| self.plain(&e, s))?,
            );
            took = format!(", {:.0} s", t0.elapsed().as_secs_f64());
        }
        let size = |p: &Path| std::fs::metadata(p).map_or(0., |m| m.len() as f64 / 1e6);
        self.say(format!(
            "  Picture: {} ({:.0} MB{took})",
            dng.display(),
            size(&dng)
        ));
        if self.jpeg && !pic.exists() {
            self.room(JPEG_BYTES, "the JPEG")?;
            let part = Unfinished::new(unfinished_name(&self.out, name, "jpg"));
            picture::jpeg(&dng, &s.photos[0].path, &part.0)
                .and_then(|_| part.put(&pic))
                .map_err(|e| self.plain(&e.into(), s))?;
            self.say(format!(
                "  JPEG:    {} ({:.0} MB)",
                pic.display(),
                size(&pic)
            ));
        }
        if self.keep_raws {
            self.say(format!("  RAFs:    {}", raws.display()));
        }
        self.say(if look.is_empty() {
            "  Nothing looked wrong.".to_string()
        } else {
            format!("  Look at: {}.", look.join("; "))
        });
        Ok(())
    }

    /// Returns what the solver found worth a look.
    fn merge(
        &self,
        s: &Found,
        name: &str,
        dng: &Path,
        threads: usize,
    ) -> Result<Vec<String>, Failed> {
        let part = Unfinished::new(unfinished_name(&self.out, name, "dng"));
        let mut job = Job::new(
            s.photos.iter().map(|p| p.path.clone()).collect(),
            part.0.clone(),
        );
        job.personal = true;
        let (line, t0) = (
            self.talk.line(format!("Merging {} photos", s.photos.len())),
            Instant::now(),
        );
        let guess = merge_time(s.photos.len());
        line.show(0., Some(guess));
        let (log, look) = (std::sync::Mutex::new(vec![]), std::sync::Mutex::new(vec![]));
        let say = |m: String| {
            if let Some(q) = done_part(&m) {
                line.show(q, left(q, t0).or(Some(guess * (1. - q))));
            }
            if let Some(t) = m.strip_prefix(LOOK) {
                look.lock().unwrap().push(t.to_string());
            }
            log.lock()
                .unwrap()
                .push(format!("{:6.1} s  {m}", t0.elapsed().as_secs_f32()));
        };
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()?;
        // a mistake in the program must not take the other sets with it
        let run = catch_unwind(AssertUnwindSafe(|| {
            pool.install(|| (self.solver)(&job, &say))
        }));
        if let Some(l) = &self.log {
            // one after the other; the file was not there when the program began
            let mut f = std::fs::File::options().create(true).append(true).open(l)?;
            let lines = log.lock().unwrap().join("\n");
            writeln!(f, "{}\n{lines}", dng.display())?;
        }
        run.unwrap_or_else(|_| {
            Err(
                "an error in the program itself; please report it, with the photos if you can"
                    .into(),
            )
        })?;
        if std::fs::metadata(&part.0)?.len() < 1000 {
            return Err("the merge ended without a picture".into());
        }
        part.put(dng)?;
        Ok(look.into_inner().unwrap())
    }

    /// The RAFs of a set in a folder next to its DNG.
    fn keep(&self, s: &Found, folder: &Path) -> Res<()> {
        let todo: Vec<(&Photo, PathBuf)> = s
            .front
            .iter()
            .chain(&s.photos)
            .map(|p| (&**p, folder.join(format!("{}.RAF", p.name))))
            .filter(|(_, to)| !to.exists())
            .collect();
        self.room(
            bytes(todo.iter().map(|t| t.0)) + DNG_BYTES,
            "the RAFs and the picture",
        )?;
        let copy = || -> Result<(), Failed> {
            std::fs::create_dir_all(folder)?;
            files::sweep(folder);
            for (p, to) in &todo {
                let part = Unfinished::new(unfinished_name(folder, &p.name, "raf"));
                std::fs::copy(&p.path, &part.0)?;
                part.put(to)?;
            }
            Ok(())
        };
        copy().map_err(|e| self.plain(&e, s))
    }

    /// What went wrong, for people.
    fn plain(&self, e: &Failed, s: &Found) -> Problem {
        let io = e.downcast_ref::<io::Error>();
        let kind = io.map(|e| e.kind());
        let gone = s
            .photos
            .iter()
            .find(|p| std::fs::File::open(&p.path).is_err());
        Problem(if !self.out.exists() {
            files::gone(&self.out)
        } else if let Some(p) = gone {
            format!(
                "{} can't be read any more. Was the card or the drive pulled out?",
                p.path.display()
            )
        } else if kind == Some(io::ErrorKind::StorageFull) {
            format!("the disk of {} is full.", self.out.display())
        } else if kind == Some(io::ErrorKind::PermissionDenied) {
            format!(
                "nothing can be written to {}. Choose another folder with --out.",
                self.out.display()
            )
        } else if [
            Some(io::ErrorKind::InvalidData),
            Some(io::ErrorKind::UnexpectedEof),
        ]
        .contains(&kind)
        {
            format!("a photo is {DAMAGED} ({e})")
        } else {
            e.to_string()
        })
    }

    /// --dry-run
    pub fn plan(&self, sets: &[Found], stacks: &[Stack]) -> Res<()> {
        if !sets.is_empty() {
            self.say("\nThis would be made:");
        }
        let names = titles(sets, &self.out);
        let mut time = 0.;
        let mut line = |name: &str, s: f64| {
            let dng = self.out.join(format!("{name}.dng"));
            let there = dng.exists();
            time += if there { 0. } else { s };
            self.say(format!(
                "  {}{}",
                dng.display(),
                if there { " (is there already)" } else { "" }
            ));
        };
        sets.iter()
            .zip(&names)
            .for_each(|(s, name)| line(name, merge_time(s.photos.len())));
        stacks.iter().for_each(|s| {
            line(
                &self.stack_title(s, sets, &names),
                stacks::time(s.positions.len()),
            )
        });
        let need = self.needs(sets, stacks, &names);
        if need > 0 {
            let work = stacks
                .iter()
                .map(|s| stacks::scratch(s.positions.len()))
                .max()
                .map_or(String::new(), |b| {
                    format!(
                        " ({:.1} GB of it only while a stack is put together)",
                        b as f64 / 1e9
                    )
                });
            self.say(format!(
                "  {:.1} GB{work}, {}.",
                need as f64 / 1e9,
                about(time)
            ));
            self.room(need, "all of it")?;
        }
        Ok(())
    }
}

fn bytes<'a>(photos: impl Iterator<Item = &'a Photo>) -> u64 {
    photos
        .filter_map(|p| std::fs::metadata(&p.path).ok())
        .map(|m| m.len())
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress() {
        assert_eq!(done_part("read 20 frames of 6240 x 4160"), Some(0.01));
        assert_eq!(
            done_part("  90.7 s  noise variance = 0.882 * signal"),
            Some(0.23)
        );
        assert_eq!(done_part("17 of 17 rows of tiles"), Some(1.));
        assert_eq!(done_part("something else"), None);
    }

    #[test]
    fn memory() {
        assert_eq!(threads_that_fit(20, 7, None).unwrap(), 7);
        assert_eq!(threads_that_fit(20, 7, Some(8_000_000_000)).unwrap(), 7);
        assert!((1..5).contains(&threads_that_fit(20, 7, Some(2_100_000_000)).unwrap()));
        let e = threads_that_fit(20, 7, Some(900_000_000)).unwrap_err().0;
        assert!(
            e.starts_with(
                "not enough memory: 20 photos take at least 1.9 GB, and 0.9 GB are free."
            ),
            "{e}"
        );
    }
}
