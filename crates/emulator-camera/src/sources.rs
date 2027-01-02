//! The digest of a build's sources, computed by this crate's build script.
use std::{
    fs,
    hash::{DefaultHasher, Hasher},
    path::{Path, PathBuf},
};

/// Every file under `path`, skipping build output (`target` and `build`
/// directories), installed packages and hidden entries.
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
        // Ignored output of build scripts and web bundlers, such as the USB
        // relay's modules: building it does not change the sources.
        if name == "build" && entry.file_type().unwrap().is_dir() {
            continue;
        }
        files(&entry.path(), found);
    }
}

/// The digest of every source file under `roots`, which are relative to `workspace`.
pub fn digest(workspace: &Path, roots: &[&str]) -> u64 {
    let mut found = Vec::new();
    for root in roots {
        files(&workspace.join(root), &mut found);
    }
    found.sort();
    // The digest names files by their place in the workspace, so checkouts of
    // the same sources in different directories agree.
    let mut hash = DefaultHasher::new();
    for path in found {
        let relative = path.strip_prefix(workspace).unwrap().to_string_lossy();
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
    hash.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_output_does_not_change_the_digest_and_sources_do() {
        let workspace =
            std::env::temp_dir().join(format!("fujimod-camera-sources-{}", std::process::id()));
        let write = |path: &str, text: &str| {
            let path = workspace.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        let digest = || digest(&workspace, &["Cargo.toml", "crates"]);
        write("Cargo.toml", "[workspace]");
        write("crates/relay/src/lib.rs", "fn relay() {}");
        let clean = digest();

        write("crates/relay/web/build/relay.js", "bundle");
        write("crates/relay/target/debug/relay", "binary");
        write("crates/relay/web/node_modules/a/index.js", "package");
        write("crates/relay/.cache", "scratch");
        assert_eq!(digest(), clean, "build output is not a source");

        write("crates/relay/build.rs", "fn main() {}");
        let script = digest();
        assert_ne!(script, clean, "a new source changes the digest");
        write("crates/relay/tools/build", "#!/bin/sh");
        assert_ne!(digest(), script, "a source file may be named build");
        fs::remove_file(workspace.join("crates/relay/tools/build")).unwrap();
        write("crates/relay/src/lib.rs", "fn relay() { }");
        assert_ne!(digest(), script, "an edited source changes the digest");
        fs::remove_dir_all(&workspace).unwrap();
    }
}
