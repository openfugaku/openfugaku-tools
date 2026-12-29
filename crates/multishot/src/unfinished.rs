//! Files that have another name until they are complete, so that a write that
//! was cut short can't be taken for a finished file.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// What is being written by this process, for [`remove_all`].
static ALL: Mutex<Vec<PathBuf>> = Mutex::new(vec![]);

fn all() -> MutexGuard<'static, Vec<PathBuf>> {
    ALL.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The end of every unfinished file's name: `.NAME.MARK.unfinished`.
pub const ENDING: &str = ".unfinished";

/// A file that gets its name with [`done`](Self::done), and goes away if that
/// never comes.
#[derive(Debug)]
pub struct Unfinished {
    part: PathBuf,
    path: PathBuf,
}

impl Unfinished {
    /// An error if there is a file called `path` already. Nothing is created
    /// yet: the caller writes [`part`](Self::part). `mark` tells the files of
    /// one writer from those of others, on this computer and elsewhere.
    pub fn new(path: &Path, mark: &str) -> io::Result<Self> {
        free(path)?;
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let part = path.with_file_name(format!(".{name}.{mark}{ENDING}"));
        all().push(part.clone());
        Ok(Self {
            part,
            path: path.into(),
        })
    }

    /// Where the file is until it is complete.
    pub fn part(&self) -> &Path {
        &self.part
    }

    /// The complete file gets its name; never over another file.
    pub fn done(self) -> io::Result<()> {
        free(&self.path)?;
        std::fs::rename(&self.part, &self.path)
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.part);
        all().retain(|p| *p != self.part);
    }
}

/// Removes every unfinished file of this process: for a program that is told
/// to stop and doesn't get to drop them.
pub fn remove_all() {
    for p in all().iter() {
        let _ = std::fs::remove_file(p);
    }
}

/// An error if there is a file (or a link, whatever it points to) with this name.
pub fn free(path: &Path) -> io::Result<()> {
    if path.symlink_metadata().is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} exists already; it is not overwritten", path.display()),
        ));
    }
    Ok(())
}
