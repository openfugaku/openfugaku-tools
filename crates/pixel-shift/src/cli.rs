//! The command line: options, finding, and what is said about it.

use crate::findsets::{
    CHANGED, Eyes, Found, Miss, PATTERNS, Shot, exposure_text, find, runs, span,
};
use crate::merge::Work;
use crate::shifts::{self, Look, Move};
use crate::stacks::{self, Stack};
use crate::talk::{Talk, left};
use crate::{Problem, Res, files, merge, rafinfo, system};
use rayon::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub const HELP: &str = "\
pixel-shift: turns pixel-shift sets of the X-T4 into finished pictures with
twice the width and height.

  pixel-shift DIR | FILE.RAF ...  photos on this computer: a folder, files, or
                                  an SD card in a reader
  pixel-shift                     asks for the photos (also after a double
                                  click)
  pixel-shift solve ...           one merge with every option at hand; see
                                  pixel-shift solve --help

It looks for sets (20 or 8 shifted photos, with or without the normal photo in
front), checks that the sensor really moved in the known pattern, and merges
each set. All other photos are left alone. When something is almost a set, it
says what is wrong with it.
You get one DNG per set, such as \"2026-01-31 DSCF0002.dng\" (date, first
shifted photo), with that photo's EXIF and the camera's lens corrections.

A focus stack (2 to 30 sets, the focus a step further away in each) is
recognized. Its sets are merged one by one as always and then put together into
one more picture in which everything is sharp, such as
\"2026-01-31 DSCF0002 stack.dng\".

  --out DIR       where the pictures go (default: Pictures/Pixel Shift in your
                  home folder)
  --jpeg          also a JPEG in full size, for a quick look; without the lens
                  corrections
  --keep-raws     put copies of the RAFs in a folder next to the DNG
  --partial       also merge incomplete sets, if at least 6 photos go together
  --stack         put all sets together as one focus stack, also when the
                  program doesn't see one in them
  --no-stack      only merge the sets, don't put focus stacks together
  --list          only show the sets; nothing is merged
  --dry-run       show what would be made and how much space it takes
  --threads N     processor cores to use (default: all but one)
  --log FILE      write down every step of the merges; a new file
  --window        as after a double click: asks, writes next to the photos and
                  waits for Enter at the end (for shortcuts)

It can't copy photos from the camera over USB: use a card reader, or copy them
to a folder first.
A set of 20 takes 2 to 6 minutes and 2.5 GB of memory. A DNG has about 350 MB,
the RAFs of a set 750 MB. 5 GB of the disk always stay free.
Putting a focus stack together takes less than a minute per set, 2 GB of memory,
and 0.7 GB of the disk per set while it works.
Nothing is overwritten or deleted, neither on the computer nor on the card. A
picture that exists already is not made again. Ctrl-C stops it.
Nothing leaves the computer: the program never uses the network.";
const USAGE: &str = "\
usage: pixel-shift DIR|FILES... [--out DIR] [--jpeg] [--keep-raws] [--partial]
       [--stack|--no-stack] [--list] [--dry-run]   (pixel-shift --help)";

#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub what: Vec<PathBuf>,
    pub out: Option<PathBuf>,
    pub jpeg: bool,
    pub keep_raws: bool,
    pub partial: bool,
    /// --stack: true, --no-stack: false.
    pub stack: Option<bool>,
    pub list: bool,
    pub dry_run: bool,
    pub threads: usize,
    pub window: bool,
    pub help: bool,
    /// The user's folder: for "~", and for where pictures go by themselves.
    pub home: Option<PathBuf>,
    /// Where the merges write down their steps.
    pub log: Option<PathBuf>,
}

impl Default for Options {
    fn default() -> Self {
        let threads = std::thread::available_parallelism()
            .map_or(2, |n| n.get())
            .saturating_sub(1)
            .max(1);
        Self {
            what: vec![],
            out: None,
            jpeg: false,
            keep_raws: false,
            partial: false,
            stack: None,
            list: false,
            dry_run: false,
            threads,
            window: false,
            help: false,
            home: None,
            log: None,
        }
    }
}

/// "~/x" where no shell has done it.
pub fn at_home(p: PathBuf, home: Option<&Path>) -> PathBuf {
    match (p.strip_prefix("~"), home) {
        (Ok(rest), Some(h)) => h.join(rest),
        _ => p,
    }
}

impl Options {
    pub fn read(
        args: impl Iterator<Item = std::ffi::OsString>,
        home: Option<PathBuf>,
    ) -> Res<Self> {
        let (mut o, mut args, mut plain) = (Self::default(), args, false);
        o.home = home;
        while let Some(a) = args.next() {
            let text = a.to_string_lossy().into_owned();
            if plain || !text.starts_with('-') || text == "-" {
                o.what.push(at_home(a.into(), o.home.as_deref()));
                continue;
            }
            // --out=DIR as well as --out DIR
            let (name, mut value) = match text.split_once('=') {
                Some((n, v)) => (n.to_string(), Some(std::ffi::OsString::from(v))),
                None => (text, None),
            };
            let mut next = || {
                value.take().or_else(|| args.next()).ok_or(Problem(format!(
                    "{USAGE}\npixel-shift: {name} needs a value"
                )))
            };
            match name.as_str() {
                "--out" => o.out = Some(at_home(next()?.into(), o.home.as_deref())),
                "--log" => {
                    let log = at_home(next()?.into(), o.home.as_deref());
                    files::all_new([&*log]).map_err(Problem)?;
                    o.log = Some(log);
                }
                "--threads" => {
                    o.threads = next()?
                        .to_string_lossy()
                        .parse()
                        .ok()
                        .filter(|n| *n > 0)
                        .ok_or(Problem(format!(
                            "{USAGE}\npixel-shift: --threads needs a number, at least 1"
                        )))?
                }
                "--jpeg" => o.jpeg = true,
                "--keep-raws" => o.keep_raws = true,
                "--partial" => o.partial = true,
                "--stack" | "--no-stack" if o.stack.is_some_and(|s| s != (name == "--stack")) => {
                    return Err(Problem(format!(
                        "{USAGE}\npixel-shift: --stack and --no-stack exclude each other"
                    )));
                }
                "--stack" => o.stack = Some(true),
                "--no-stack" => o.stack = Some(false),
                "--list" => o.list = true,
                "--dry-run" => o.dry_run = true,
                "--window" => o.window = true,
                "-h" | "--help" => o.help = true,
                "--" => plain = true,
                "--camera" | "--last" | "--all" => {
                    return Err(Problem(
                        "This program can't copy photos from the camera over USB. Put the card \
                         into a reader, or copy the photos to a folder, and name that."
                            .into(),
                    ));
                }
                _ => {
                    return Err(Problem(format!(
                        "{USAGE}\npixel-shift: unknown option {name}"
                    )));
                }
            }
            if value.is_some() {
                return Err(Problem(format!(
                    "{USAGE}\npixel-shift: {name} takes no value"
                )));
            }
        }
        Ok(o)
    }
}

type Reader = dyn Fn(&std::path::Path) -> Result<Look, String> + Sync;

/// Reads the photos (once) and compares them.
struct Viewer<'a> {
    talk: &'a Talk,
    read: &'a Reader,
    unreadable: Vec<(String, String)>,
    total: usize,
    seen: AtomicUsize,
    line: Option<crate::talk::Line<'a>>,
    t0: Instant,
}

impl Eyes for Viewer<'_> {
    fn start(&mut self, run: Vec<Shot>) -> Vec<Shot> {
        let line = self
            .line
            .get_or_insert_with(|| self.talk.line(format!("Checking {} photos", self.total)));
        let bad = Mutex::new(vec![]);
        run.par_iter().with_max_len(1).for_each(|p| {
            match (self.read)(&p.path) {
                Ok(l) => *p.look.lock().unwrap() = Some(Arc::new(l)),
                Err(e) => bad.lock().unwrap().push((
                    p.number,
                    p.path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                    e,
                )),
            }
            let part = (self.seen.fetch_add(1, Ordering::Relaxed) + 1) as f64 / self.total as f64;
            line.show(part, left(part, self.t0));
        });
        if self.seen.load(Ordering::Relaxed) >= self.total {
            self.line = None;
        }
        let mut bad = bad.into_inner().unwrap();
        bad.sort();
        self.unreadable
            .extend(bad.into_iter().map(|(_, n, e)| (n, e)));
        run.into_iter().filter(|p| p.look().is_some()).collect()
    }
    fn moved(&self, a: &Shot, b: &Shot) -> Move {
        shifts::moved(&a.look().unwrap(), &b.look().unwrap())
    }
    fn done(&mut self, run: &[Shot]) {
        run.iter().for_each(|p| *p.look.lock().unwrap() = None);
    }
}

/// What the photos are.
pub struct Sets {
    pub found: Vec<Found>,
    pub missed: Vec<Miss>,
    /// Names of photos that can't be used, and why.
    pub unreadable: Vec<(String, String)>,
    pub total: usize,
    /// Focus stacks among them, and sets that could be one.
    pub seen: stacks::Seen,
}

/// `read`: `shifts::look`, or what the tests want instead.
pub fn look_through(list: &[PathBuf], talk: &Talk, read: &Reader) -> Sets {
    let (mut photos, mut unreadable) = (vec![], vec![]);
    for f in list {
        let name = f
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        match rafinfo::read(f) {
            // the sensor's pattern, the size of its steps and the colors are
            // those of the X-T4
            Ok(p) if p.body.model != "X-T4" => unreadable.push((
                name,
                format!(
                    "from another camera ({}): only sets of the X-T4 can be merged",
                    if p.body.model.is_empty() {
                        "unknown"
                    } else {
                        &p.body.model
                    }
                ),
            )),
            Ok(p) => photos.push(Arc::new(p)),
            Err(e) => unreadable.push((name, e)),
        }
    }
    let total = runs(&photos).iter().map(Vec::len).sum();
    let mut eyes = Viewer {
        talk,
        read,
        unreadable,
        total,
        seen: AtomicUsize::new(0),
        line: None,
        t0: Instant::now(),
    };
    let (found, missed) = find(&photos, &mut eyes);
    eyes.line = None;
    let seen = stacks::recognize(&found, &missed);
    Sets {
        found,
        missed,
        unreadable: eyes.unreadable,
        total: photos.len(),
        seen,
    }
}

impl Sets {
    /// partial: they are merged too, so nobody needs to hear how.
    pub fn show(&self, talk: &Talk, partial: bool) {
        let (n, total) = (self.found.len(), self.total);
        let s = |n: usize| if n == 1 { "" } else { "s" };
        talk.say(if n > 0 {
            format!("{n} pixel-shift set{} in {total} photos:", s(n))
        } else {
            format!("No complete pixel-shift set in {total} photo{}.", s(total))
        });
        for (i, f) in self.found.iter().enumerate() {
            let p = &f.photos[0];
            talk.say(format!(
                "  {:2}  {:15}  {}\n      {}, {}, {}",
                i + 1,
                span(&f.photos),
                f.kind(),
                p.time.words(),
                p.body.lens,
                exposure_text(p)
            ));
            f.warnings
                .iter()
                .filter(|w| w.starts_with(CHANGED))
                .for_each(|w| talk.say(format!("      Careful: {w}")));
        }
        if !self.missed.is_empty() {
            talk.say("Not taken:");
        }
        for m in &self.missed {
            let more = m
                .usable
                .as_ref()
                .filter(|_| !partial)
                .map_or(String::new(), |u| {
                    format!(
                        "\n{:23}{} of its photos go together: --partial merges them",
                        "",
                        u.photos.len()
                    )
                });
            talk.say(format!(
                "      {:15}  {}{more}",
                span(&m.photos),
                m.reasons.join("; ")
            ));
        }
        // the same reason for many photos is said once
        let mut why: Vec<(&str, Vec<&str>)> = vec![];
        for (name, e) in &self.unreadable {
            match why.iter_mut().find(|w| w.0 == e) {
                Some(w) => w.1.push(name),
                None => why.push((e, vec![name])),
            }
        }
        for (e, names) in why {
            if names.len() > 3 {
                talk.say(format!(
                    "      {} and {} others: {e}",
                    names[0],
                    names.len() - 1
                ));
            } else {
                names
                    .iter()
                    .for_each(|n| talk.say(format!("      {n}: {e}")));
            }
        }
    }

    /// What is put together: as asked (--stack, --no-stack), or as recognized.
    pub fn stacks(&self, asked: Option<bool>) -> Res<Vec<Stack>> {
        match asked {
            Some(false) => Ok(vec![]),
            Some(true) => stacks::all(&self.found).map(|s| vec![s]),
            None => Ok(self.seen.stacks.clone()),
        }
    }

    pub fn show_stacks(talk: &Talk, asked: Option<bool>, stacks: &[Stack]) {
        for s in stacks {
            talk.say(format!(
                "{} is {} focus stack: {}.",
                s.span(),
                if asked.is_some() {
                    "put together as a"
                } else {
                    "a"
                },
                s.kind()
            ));
            s.said.iter().for_each(|t| talk.say(format!("      {t}")));
            talk.say("      After merging, one more picture is made of them, sharp everywhere.");
        }
    }

    /// Sets that may be a stack.
    pub fn hint(&self, talk: &Talk, asked: Option<bool>) {
        if asked.is_none() {
            for s in &self.seen.maybe {
                talk.say(format!(
                    "{} may be a focus stack ({} sets with a different focus), but that is not \
                     certain, so they are not put together.\n      If they are one: name only \
                     these photos, with --stack.",
                    s.span(),
                    s.positions.len()
                ));
            }
        }
    }

    pub fn chosen(&self, partial: bool) -> Vec<Found> {
        let mut sets = self.found.clone();
        if partial {
            sets.extend(self.missed.iter().filter_map(|m| m.usable.clone()));
        }
        sets.sort_by_key(|s| (s.photos[0].time, s.photos[0].number));
        sets
    }
}

/// Folders and files -> pictures. The exit code.
pub fn run(o: &Options, talk: &Talk) -> i32 {
    run_with(
        o,
        talk,
        &shifts::look,
        &|j, say| j.run(say),
        &stacks::put_together,
        &system::free_space,
        &system::free_memory,
    )
}

type Free<'a> = &'a (dyn Fn(&std::path::Path) -> std::io::Result<u64> + Sync);

pub fn run_with(
    o: &Options,
    talk: &Talk,
    read: &Reader,
    solver: &merge::Solver,
    stacker: &stacks::Stacker,
    free_space: Free,
    free_memory: &(dyn Fn() -> Option<u64> + Sync),
) -> i32 {
    let go = || -> Res<i32> {
        let out = std::path::absolute(
            o.out
                .clone()
                .unwrap_or_else(|| system::pictures(o.home.as_deref())),
        )
        .map_err(|e| Problem(e.to_string()))?;
        if !(o.list || o.dry_run) {
            files::check_folder(&out)?;
            files::sweep(&out);
        }
        let sets = look_through(&files::photos(&o.what)?, talk, read);
        sets.show(talk, o.partial);
        let (chosen, stacks) = (sets.chosen(o.partial), sets.stacks(o.stack)?);
        Sets::show_stacks(talk, o.stack, &stacks);
        sets.hint(talk, o.stack);
        let w = Work {
            out,
            jpeg: o.jpeg,
            keep_raws: o.keep_raws,
            threads: o.threads,
            log: o.log.clone(),
            talk,
            solver,
            stacker,
            free_space,
            free_memory,
        };
        w.costs(&chosen, &stacks);
        if o.list {
            return Ok(sets.found.is_empty() as i32);
        }
        if o.dry_run {
            w.plan(&chosen, &stacks)?;
            return Ok(chosen.is_empty() as i32);
        }
        Ok(!w.work(&chosen, &stacks) as i32)
    };
    go().unwrap_or_else(|e| {
        talk.say(e.0);
        1
    })
}

/// The patterns are in the program: it needs no other files.
pub fn pattern(name: &str) -> Option<&'static [[f64; 2]]> {
    PATTERNS.iter().find(|p| p.0 == name).map(|p| p.1)
}
