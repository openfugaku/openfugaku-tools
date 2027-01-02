//! A release's first install on an SD install.
//!
//! `FUJIMOD/SYSTEM/<folder>/A.JSN` names the release's files by SHA-256 and
//! `FUJIMOD/SYSTEM/STORE` holds them under their store names. Slot B stays
//! empty: the camera's first update fills it.

use crate::{Error, digest_hex, store_name, validate_firmware, validate_path, validate_version};
use serde::Serialize;
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;

const SYSTEM_DIRECTORY: &str = "FUJIMOD/SYSTEM";
/// What the SD card path of every store file starts with.
pub const STORE_PREFIX: &str = "FUJIMOD/SYSTEM/STORE/";
const FOLDER_LENGTH: usize = 8;
/// Bytes of a version, and of a published path, that a system manifest holds.
const TEXT_LENGTH: usize = 127;
const MANIFEST_FILES: usize = 32;
const MANIFEST_LENGTH: usize = 4096;

/// One file of an SD card, by its `/`-separated path from the root.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SdCardFile {
    pub path: String,
    pub bytes: Vec<u8>,
}

#[derive(Serialize)]
struct SystemManifest<'a> {
    /// Present when the folder's name leaves out the firmware version.
    #[serde(skip_serializing_if = "Option::is_none")]
    firmware: Option<&'a str>,
    #[serde(rename = "gen")]
    generation: u32,
    version: &'a str,
    fs: BTreeMap<&'a str, String>,
}

/// The folder of a release under `FUJIMOD/SYSTEM`, an 8.3 name: the firmware
/// id when it has at most eight characters, otherwise the id without its
/// hyphens, otherwise the model alone. The flag tells the last case, where the
/// manifest has to carry the id.
fn system_folder(firmware: &str) -> Result<(String, bool), Error> {
    let refused = || Error::NoSystemFolder(firmware.into());
    if firmware.contains('.') || firmware != firmware.to_ascii_uppercase() {
        return Err(refused());
    }
    if firmware.len() <= FOLDER_LENGTH {
        return Ok((firmware.into(), false));
    }
    let joined = firmware.replace('-', "");
    if joined.len() <= FOLDER_LENGTH {
        return Ok((joined, false));
    }
    match firmware.split_once('-') {
        Some((model, version))
            if (6..=FOLDER_LENGTH).contains(&model.len())
                && version.len() == 3
                && version.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            Ok((model.into(), true))
        }
        _ => Err(refused()),
    }
}

/// The SD card files of generation 1 of a release: `A.JSN` and each distinct
/// store file. `firmware` is the upper-case release id and `files` pairs each
/// published path with its bytes.
pub fn first_install(
    firmware: &str,
    version: &str,
    files: &[(String, Vec<u8>)],
) -> Result<Vec<SdCardFile>, Error> {
    validate_firmware(firmware)?;
    validate_version(version)?;
    let (folder, names_firmware) = system_folder(firmware)?;
    if files.is_empty() {
        return Err(Error::NoFiles);
    }
    let mut fs = BTreeMap::new();
    let mut store: BTreeMap<String, (&str, String, &[u8])> = BTreeMap::new();
    for (path, bytes) in files {
        validate_path(path)?;
        let digest: [u8; 32] = Sha256::digest(bytes).into();
        let (name, hash) = (store_name(&digest), digest_hex(&digest));
        match store.get(&name) {
            Some((first, known, _)) if *known != hash => {
                return Err(Error::StoreCollision {
                    name,
                    first: (*first).into(),
                    second: path.clone(),
                });
            }
            Some(_) => {}
            None => {
                store.insert(name, (path, hash.clone(), bytes));
            }
        }
        if fs.insert(path.as_str(), hash).is_some() {
            return Err(Error::DuplicatePath(path.clone()));
        }
    }
    let fits = version.len() <= TEXT_LENGTH
        && fs.len() <= MANIFEST_FILES
        && fs.keys().all(|path| path.len() <= TEXT_LENGTH);
    let mut manifest = serde_json::to_vec_pretty(&SystemManifest {
        firmware: names_firmware.then_some(firmware),
        generation: 1,
        version,
        fs,
    })
    .expect("system manifests are serializable");
    manifest.push(b'\n');
    if !fits || manifest.len() > MANIFEST_LENGTH {
        return Err(Error::SystemManifestLimits);
    }
    let mut install = vec![SdCardFile {
        path: format!("{SYSTEM_DIRECTORY}/{folder}/A.JSN"),
        bytes: manifest,
    }];
    install.extend(store.into_iter().map(|(name, (_, _, bytes))| SdCardFile {
        path: format!("{STORE_PREFIX}{name}"),
        bytes: bytes.to_vec(),
    }));
    Ok(install)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, bytes: &[u8]) -> (String, Vec<u8>) {
        (path.into(), bytes.into())
    }

    #[test]
    fn a_first_install_is_slot_a_and_the_store() {
        let install = first_install(
            "CAM-100",
            "1.2.3",
            &[file("/boot/two.bin", b""), file("/boot/one.bin", b"abc")],
        )
        .unwrap();
        let paths: Vec<_> = install.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "FUJIMOD/SYSTEM/CAM-100/A.JSN",
                "FUJIMOD/SYSTEM/STORE/BA7816BF.8F0",
                "FUJIMOD/SYSTEM/STORE/E3B0C442.98F",
            ]
        );
        assert_eq!(install[1].bytes, b"abc");
        assert_eq!(
            std::str::from_utf8(&install[0].bytes).unwrap(),
            r#"{
  "gen": 1,
  "version": "1.2.3",
  "fs": {
    "/boot/one.bin": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    "/boot/two.bin": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
  }
}
"#
        );
    }

    #[test]
    fn two_paths_with_the_same_bytes_share_a_store_file() {
        let install =
            first_install("CAM-100", "1", &[file("/a", b"abc"), file("/b", b"abc")]).unwrap();
        assert_eq!(install.len(), 2);
    }

    #[test]
    fn the_folder_is_an_8_3_name() {
        for (firmware, folder, named) in [
            ("CAM-100", "CAM-100", false),
            ("CAM1-100", "CAM1-100", false),
            ("CAM12-100", "CAM12100", false),
            ("CAM123-100", "CAM123", true),
        ] {
            assert_eq!(system_folder(firmware).unwrap(), (folder.into(), named));
            let install = first_install(firmware, "1", &[file("/a", b"")]).unwrap();
            let manifest: serde_json::Value = serde_json::from_slice(&install[0].bytes).unwrap();
            assert_eq!(
                manifest.get("firmware").and_then(|id| id.as_str()),
                named.then_some(firmware)
            );
        }
        for firmware in ["cam-100", "CAM.100", "CAMERA123-100", "CAM123-1000"] {
            assert!(matches!(
                first_install(firmware, "1", &[file("/a", b"")]),
                Err(Error::NoSystemFolder(_))
            ));
        }
    }

    #[test]
    fn what_a_system_manifest_cannot_hold_is_refused() {
        let install = |version: &str, files: &[(String, Vec<u8>)]| {
            first_install("CAM-100", version, files).unwrap_err()
        };
        assert!(matches!(install("1", &[]), Error::NoFiles));
        assert!(matches!(
            install("1", &[file("a", b"")]),
            Error::InvalidPath(_)
        ));
        assert!(matches!(
            install("1", &[file("/a", b""), file("/a", b"")]),
            Error::DuplicatePath(_)
        ));
        let long = "x".repeat(TEXT_LENGTH + 1);
        assert!(matches!(
            install(&long, &[file("/a", b"")]),
            Error::SystemManifestLimits
        ));
        assert!(matches!(
            install("1", &[file(&format!("/{long}"), b"")]),
            Error::SystemManifestLimits
        ));
        let many: Vec<_> = (0..=MANIFEST_FILES)
            .map(|n| file(&format!("/{n}"), b""))
            .collect();
        assert!(matches!(install("1", &many), Error::SystemManifestLimits));
    }
}
