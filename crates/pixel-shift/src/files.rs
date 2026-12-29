//! Files and folders: the photos behind what was named, where the pictures go,
//! room on the disk, and nothing unfinished left behind.

use crate::{Problem, Res, problem, system};
use std::collections::HashSet;
use std::ffi::OsString;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

/// So much of the disk stays free.
pub const FLOOR: u64 = 5_000_000_000;

pub fn is_raf(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("raf"))
}

fn inside(folder: &Path) -> Res<Vec<PathBuf>> {
    let list = std::fs::read_dir(folder)
        .map_err(|e| Problem(format!("{} can't be opened ({e}).", folder.display())))?;
    let mut v: Vec<PathBuf> = list.filter_map(|e| Some(e.ok()?.path())).collect();
    v.sort();
    Ok(v)
}

/// 100_FUJI, 101FUJI
fn is_camera_folder(p: &Path) -> bool {
    let n = p.file_name().unwrap_or_default().to_string_lossy();
    let rest = n.trim_start_matches(|c: char| c.is_ascii_digit());
    let name = rest
        .strip_prefix('_')
        .filter(|r| !r.is_empty())
        .unwrap_or(rest);
    n.len() - rest.len() == 3
        && !name.is_empty()
        && name.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// The RAFs behind the arguments: files as they are, a folder's own RAFs, and
/// those of a card's DCIM folders.
pub fn photos(args: &[PathBuf]) -> Res<Vec<PathBuf>> {
    let mut out = vec![];
    for p in args {
        if p.is_dir() {
            let mut folders = vec![p.clone()];
            if p.join("DCIM").is_dir() {
                folders.extend(inside(&p.join("DCIM"))?);
            }
            if p.file_name().is_some_and(|n| n == "DCIM") {
                folders.extend(inside(p)?.into_iter().filter(|d| is_camera_folder(d)));
            }
            let mut got = vec![];
            for d in folders.iter().filter(|d| d.is_dir()) {
                got.extend(inside(d)?.into_iter().filter(|f| {
                    is_raf(f)
                        && !f
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .starts_with('.')
                }));
            }
            if got.is_empty() {
                let jpeg = inside(p)?.iter().any(|f| {
                    f.extension()
                        .is_some_and(|e| e.to_string_lossy().to_ascii_lowercase().starts_with("jp"))
                });
                return problem!(
                    "There are no RAF files in {}{}",
                    p.display(),
                    if jpeg {
                        "; JPEGs can't be merged."
                    } else {
                        "."
                    }
                );
            }
            got.sort();
            out.extend(got);
        } else if p.exists() && is_raf(p) {
            out.push(p.clone());
        } else {
            return problem!(
                "{} is {}",
                p.display(),
                if p.exists() {
                    "not a RAF."
                } else {
                    "not there."
                }
            );
        }
    }
    let mut seen = HashSet::new();
    out.retain(|p| seen.insert(p.clone()));
    Ok(out)
}

/// Do these lie on a camera's card? Nothing should be written there.
pub fn on_a_card(p: &Path) -> bool {
    p.join("DCIM").is_dir()
        || p.components()
            .any(|c| matches!(c, Component::Normal(n) if n == "DCIM"))
}

pub fn nearest(folder: &Path) -> Option<&Path> {
    folder.ancestors().find(|p| p.exists())
}

/// Can something be written there? A small file is made and removed at once:
/// rights alone don't say it on every system.
pub fn writable(folder: &Path) -> bool {
    let Some(there) = nearest(folder).filter(|p| p.is_dir()) else {
        return false;
    };
    let probe = there.join(format!(".pixel-shift-{}", std::process::id()));
    let ok = std::fs::File::create_new(&probe).is_ok();
    ok && std::fs::remove_file(&probe).is_ok()
}

/// Before anything is done.
pub fn check_folder(out: &Path) -> Res<()> {
    let gone = |name: &dyn std::fmt::Display| {
        problem!(
            "The drive {name} is not connected, so the pictures can't go to {}. Connect it, or \
             choose another folder with --out.",
            out.display()
        )
    };
    if let Ok(rest) = out.strip_prefix("/Volumes")
        && let Some(name) = rest
            .components()
            .next()
            .filter(|n| !Path::new("/Volumes").join(n).exists())
    {
        return gone(&Path::new(&name).display());
    }
    match nearest(out) {
        None => gone(&out.ancestors().last().unwrap_or(out).display()),
        Some(there) if !writable(out) => problem!(
            "Nothing can be written to {}, so the pictures can't go to {}. Choose another folder \
             with --out.",
            there.display(),
            out.display()
        ),
        _ => Ok(()),
    }
}

/// 5 GB stay free on the disk of `folder` (which may not exist yet).
pub fn check_space(
    folder: &Path,
    need: u64,
    what: &str,
    free: &dyn Fn(&Path) -> std::io::Result<u64>,
) -> Res<()> {
    let free = nearest(folder)
        .and_then(|d| free(d).ok())
        .ok_or_else(|| Problem(gone(folder)))?;
    if free < need + FLOOR {
        let gb = |v: u64| v as f64 / 1e9;
        return problem!(
            "Not enough space for {what}: it takes {:.1} GB, {:.1} GB are free, and 5 GB should \
             stay free.\nFree some space, or choose another disk with --out.",
            gb(need),
            gb(free)
        );
    }
    Ok(())
}

pub fn gone(folder: &Path) -> String {
    format!(
        "{} is not there any more. Was the drive pulled out? Connect it and start again: finished \
         pictures stay, and the unfinished one is not kept.",
        folder.display()
    )
}

/// Is there a file with this name, or a link, whatever it points to?
pub fn taken(p: &Path) -> bool {
    p.symlink_metadata().is_ok()
}

/// Before anything is done: an error if one of the files to be written is there
/// already. A photo is, so none can become an output by mistake.
pub fn all_new<'a>(files: impl IntoIterator<Item = &'a Path>) -> Result<(), String> {
    let mut seen: Vec<&Path> = vec![];
    for f in files {
        if taken(f) {
            return Err(format!(
                "{} exists already; it is not overwritten",
                f.display()
            ));
        }
        if seen.contains(&f) {
            return Err(format!("two files would be called {}", f.display()));
        }
        seen.push(f);
    }
    Ok(())
}

/// The same for a picture, whose name must end in .dng, too.
pub fn is_dng(f: &Path) -> Result<(), String> {
    if f.extension().is_some_and(|e| e.eq_ignore_ascii_case("dng")) {
        return Ok(());
    }
    Err(format!("{}: the name must end in .dng", f.display()))
}

/// Writes a file that must not exist yet.
pub fn write_new(to: &Path, text: &str) -> std::io::Result<()> {
    std::fs::File::create_new(to)?.write_all(text.as_bytes())
}

/// Files that are being written. They go when the work on them ends early, also
/// with Ctrl-C.
static UNFINISHED: Mutex<Vec<PathBuf>> = Mutex::new(vec![]);

pub struct Unfinished(pub PathBuf);

impl Unfinished {
    pub fn new(path: PathBuf) -> Self {
        UNFINISHED.lock().unwrap().push(path.clone());
        Self(path)
    }
    /// The finished file gets its name; never over another file.
    pub fn put(self, to: &Path) -> std::io::Result<()> {
        if taken(to) {
            return Err(std::io::Error::other(format!(
                "{} is already there",
                to.display()
            )));
        }
        std::fs::rename(&self.0, to)
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        remove(&self.0);
        UNFINISHED.lock().unwrap().retain(|p| *p != self.0);
    }
}

/// The file, and what `solve` and `stack` call it before it is complete.
fn remove(p: &Path) {
    let mut part: OsString = p.into();
    part.push(format!(".{}.part", std::process::id()));
    let _ = (std::fs::remove_file(p), std::fs::remove_file(part));
    // removes its file when it goes
    drop(crate::stack::dng::Unfinished::new(p));
}

pub fn remove_unfinished() {
    if let Ok(l) = UNFINISHED.lock() {
        l.iter().for_each(|p| remove(p));
    }
}

/// `.NAME.PID.unfinished.dng`
pub fn unfinished_name(folder: &Path, title: &str, ending: &str) -> PathBuf {
    folder.join(format!(
        ".{title}.{}.unfinished.{ending}",
        std::process::id()
    ))
}

/// What an earlier run left behind when it was killed or its drive was pulled
/// out: hidden files of ours whose program is gone.
pub fn sweep(out: &Path) {
    for p in std::fs::read_dir(out)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
    {
        let name = p
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let Some((front, end)) = name.split_once(".unfinished.") else {
            continue;
        };
        let pid = front
            .rsplit_once('.')
            .and_then(|(_, n)| n.parse::<u32>().ok());
        let part = end
            .strip_prefix("dng.")
            .and_then(|e| e.strip_suffix(".part").or(e.strip_suffix(".unfinished")))
            .is_some_and(|n| n.parse::<u32>().ok() == pid);
        if name.starts_with('.')
            && (["dng", "jpg", "raf"].contains(&end) || part)
            && pid.is_some_and(|n| n != std::process::id() && !system::runs(n))
        {
            let _ = std::fs::remove_file(&p);
        }
    }
}
