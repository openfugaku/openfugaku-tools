//! Digest the workspace sources a camera build compiles from, so the boot
//! cache reuses a saved boot only in a build of the same sources.
use std::{
    env, fs,
    hash::{DefaultHasher, Hasher},
    path::{Path, PathBuf},
};

/// The workspace inputs of the emulator crates, relative to the workspace root:
/// the manifests and lock file, every crate with its vendored sources, and the
/// catalog, configurations and protocol schemas their build scripts bundle.
const ROOTS: &[&str] = &[
    "Cargo.toml",
    "Cargo.lock",
    "crates",
    "catalog",
    "configurations",
    "protocol",
];

/// Every file under `path`, skipping build output, installed packages and
/// hidden entries.
fn files(path: &Path, found: &mut Vec<PathBuf>) {
    let kind = fs::symlink_metadata(path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
        .file_type();
    if !kind.is_dir() {
        found.push(path.to_owned());
        return;
    }
    for entry in fs::read_dir(path).unwrap_or_else(|error| panic!("{}: {error}", path.display())) {
        let entry = entry.unwrap();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "target" || name == "node_modules" {
            continue;
        }
        files(&entry.path(), found);
    }
}

fn main() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("manifest directory"));
    let workspace = manifest.join("../..");
    let mut found = Vec::new();
    for root in ROOTS {
        let path = workspace.join(root);
        println!("cargo:rerun-if-changed={}", path.display());
        files(&path, &mut found);
    }
    found.sort();
    // The digest names files by their place in the workspace, so checkouts of
    // the same sources in different directories agree.
    let mut hash = DefaultHasher::new();
    for path in found {
        let relative = path.strip_prefix(&workspace).unwrap().to_string_lossy();
        hash.write_usize(relative.len());
        hash.write(relative.as_bytes());
        let kind = fs::symlink_metadata(&path).unwrap().file_type();
        let bytes = if kind.is_symlink() {
            fs::read_link(&path)
                .unwrap()
                .to_string_lossy()
                .into_owned()
                .into_bytes()
        } else {
            fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
        };
        hash.write_usize(bytes.len());
        hash.write(&bytes);
    }
    println!(
        "cargo:rustc-env=FUJIMOD_CAMERA_SOURCES={:016x}",
        hash.finish()
    );
    println!("cargo:rerun-if-changed=build.rs");
}
