//! Digest the workspace sources a camera build compiles from, so the boot
//! cache reuses a saved boot only in a build of the same sources.
use std::{env, path::PathBuf};

#[path = "src/sources.rs"]
mod sources;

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

fn main() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("manifest directory"));
    let workspace = manifest.join("../..");
    for root in ROOTS {
        println!("cargo:rerun-if-changed={}", workspace.join(root).display());
    }
    println!(
        "cargo:rustc-env=FUJIMOD_CAMERA_SOURCES={:016x}",
        sources::digest(&workspace, ROOTS)
    );
    println!("cargo:rerun-if-changed=build.rs");
}
