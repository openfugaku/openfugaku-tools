//! What differs between macOS, Linux and Windows. Everything else in this
//! program is the same everywhere.

use std::path::{Path, PathBuf};
use sysinfo::{Pid, ProcessesToUpdate, System};

/// Free bytes on the disk of `folder`, which must exist.
pub fn free_space(folder: &Path) -> std::io::Result<u64> {
    fs4::available_space(folder)
}

/// Bytes of memory that programs can have without others being pushed out.
pub fn free_memory() -> Option<u64> {
    let mut s = System::new();
    s.refresh_memory();
    // on a Mac sysinfo also calls available what programs are using right now
    let free = if cfg!(target_os = "macos") {
        s.total_memory().saturating_sub(s.used_memory())
    } else {
        s.available_memory()
    };
    Some(free).filter(|m| *m > 0)
}

/// Is the program with this number still there?
pub fn runs(pid: u32) -> bool {
    let (mut s, pid) = (System::new(), Pid::from_u32(pid));
    s.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
    s.process(pid).is_some()
}

/// Lets other programs go first.
#[cfg(unix)]
pub fn step_back() {
    // SAFETY: nice only changes this process's priority
    unsafe { libc::nice(5) };
}

#[cfg(windows)]
mod console {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn GetCurrentProcess() -> *mut core::ffi::c_void;
        pub fn SetPriorityClass(process: *mut core::ffi::c_void, class: u32) -> i32;
        pub fn GetConsoleProcessList(list: *mut u32, count: u32) -> u32;
    }
}

#[cfg(windows)]
pub fn step_back() {
    const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x4000;
    // SAFETY: both calls only concern this process
    unsafe { console::SetPriorityClass(console::GetCurrentProcess(), BELOW_NORMAL_PRIORITY_CLASS) };
}

/// Was the window opened for this program alone (a double click, or files
/// dropped on it)? Then it closes when the program ends. macOS and Linux don't
/// say, but there nothing can be dropped on such a program either.
#[cfg(windows)]
pub fn own_window() -> bool {
    let mut list = [0u32; 2];
    // SAFETY: the list has room for the two numbers that are asked for
    unsafe { console::GetConsoleProcessList(list.as_mut_ptr(), 2) == 1 }
}

#[cfg(not(windows))]
pub fn own_window() -> bool {
    false
}

/// Where pictures go when nobody says it.
pub fn pictures(home: Option<&Path>) -> PathBuf {
    home.unwrap_or(Path::new(""))
        .join("Pictures")
        .join("Pixel Shift")
}
