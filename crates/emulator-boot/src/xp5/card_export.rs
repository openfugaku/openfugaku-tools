//! Explicit, bounded host reads of files on an XP5 session's virtual SD slots.
use fujimod_emulator_session::Session;
use std::{fs::OpenOptions, io::Write as _, path::PathBuf};

const MAX_BYTES: usize = 96 * 1024 * 1024;

/// A single file to read from a virtual SD slot, with a caller-chosen host path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardFileExport {
    slot: u8,
    card_path: String,
    destination: PathBuf,
}

impl CardFileExport {
    /// Parse SLOT:/CARD/PATH=DESTINATION; the destination is a host path, not a card name.
    pub fn parse(spec: &str) -> Result<Self, String> {
        const USAGE: &str = "--export-card-file takes SLOT:/CARD/PATH=DESTINATION";
        let (source, destination) = spec.split_once('=').ok_or(USAGE)?;
        let (slot, card_path) = source.split_once(':').ok_or(USAGE)?;
        let slot = match slot {
            "1" => 1,
            "2" => 2,
            _ => return Err("--export-card-file slot must be 1 or 2".into()),
        };
        let components = card_path.strip_prefix('/').ok_or(USAGE)?;
        if components
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
            || card_path.chars().any(|ch| matches!(ch, '\\' | ':' | '\0'))
            || destination.is_empty()
            || destination.contains('\0')
        {
            return Err(USAGE.into());
        }
        Ok(Self {
            slot,
            card_path: card_path.into(),
            destination: PathBuf::from(destination),
        })
    }

    fn card_name(&self) -> String {
        let address = match self.slot {
            1 => super::loader_card::SLOT,
            2 => super::loader_card::SLOT_2,
            _ => unreachable!("validated SD slot"),
        };
        format!("{address:#x}")
    }

    pub(super) fn export(&self, session: &Session) -> Result<(), String> {
        self.export_from(|name, path| {
            let state = session.card_state(name)?;
            let revision = state.revision.ok_or("SD medium has no revision")?;
            session.card_read(name, path, Some(revision), MAX_BYTES)
        })
    }

    // Read first: missing/busy media and read bounds cannot leave a host output.
    // Only create a new host file; never overwrite an input or another export.
    fn export_from(
        &self,
        read: impl FnOnce(&str, &str) -> Result<Vec<u8>, String>,
    ) -> Result<(), String> {
        let bytes = read(&self.card_name(), &self.card_path)
            .map_err(|error| format!("SD slot {} {}: {error}", self.slot, self.card_path))?;
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&self.destination)
            .map_err(|error| format!("{}: {error}", self.destination.display()))?;
        output.write_all(&bytes).map_err(|error| {
            format!(
                "{}: {error}; newly created export may be incomplete",
                self.destination.display()
            )
        })?;
        eprintln!(
            "FUJIMOD XP5 card slot {} {}: {} bytes exported to {}",
            self.slot,
            self.card_path,
            bytes.len(),
            self.destination.display()
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn card_export_parses_slots_and_explicit_destinations() {
        let first = CardFileExport::parse("1:/DCIM/100_FUJI/DSCF0001.JPG=output.JPG").unwrap();
        assert_eq!(first.card_name(), "0xff9b0000");
        assert_eq!(first.card_path, "/DCIM/100_FUJI/DSCF0001.JPG");
        assert_eq!(first.destination, PathBuf::from("output.JPG"));
        let second = CardFileExport::parse(r"2:/SECOND.JPG=C:\data\output=2.JPG").unwrap();
        assert_eq!(second.card_name(), "0xff9b4000");
        assert_eq!(second.destination, PathBuf::from(r"C:\data\output=2.JPG"));
        for invalid in [
            "",
            "3:/A.JPG=a",
            "0:/A.JPG=a",
            "sd:/A.JPG=a",
            "1:A.JPG=a",
            "1:/=a",
            "1:/A.JPG=",
            "1:/A.JPG",
            "1:/../A.JPG=a",
            "1:/a//b=c",
            "1:/./A.JPG=a",
            r"1:/a\b=c",
            "1:/a:b=c",
        ] {
            assert!(CardFileExport::parse(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn export_reads_requested_file_and_never_clobbers_existing_destination() {
        let directory = std::env::temp_dir().join(format!(
            "xp5-card-export-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&directory).unwrap();
        let destination = directory.join("frame.jpg");
        let request =
            CardFileExport::parse(&format!("1:/DCIM/100_FUJI/A.JPG={}", destination.display()))
                .unwrap();
        let read = |name: &str, path: &str| {
            assert_eq!(name, "0xff9b0000");
            assert_eq!(path, "/DCIM/100_FUJI/A.JPG");
            Ok(b"card bytes".to_vec())
        };
        request.export_from(read).unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), b"card bytes");
        assert!(
            request
                .export_from(|_, _| Ok(b"replacement".to_vec()))
                .is_err()
        );
        assert_eq!(std::fs::read(&destination).unwrap(), b"card bytes");
        let missing = CardFileExport::parse(&format!(
            "2:/MISSING.JPG={}",
            directory.join("missing.jpg").display()
        ))
        .unwrap();
        assert!(
            missing
                .export_from(|_, _| Err("SD medium is busy".into()))
                .is_err()
        );
        assert!(!missing.destination.exists());
        std::fs::remove_file(destination).unwrap();
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn export_reads_each_real_xp5_virtual_card_without_changing_revision() {
        use fujimod_catalog_configuration::RunEngine;
        use fujimod_emulator::board::bus::Mode;
        use fujimod_emulator_devices::xp5::{panel_clocks::Clocks, pins::Pins};
        use fujimod_emulator_xp5_board::{board, boot};
        use serde_json::json;
        use std::collections::BTreeMap;

        // Construct two actual XP5 SD hosts with independent, formatted FAT32
        // media and the same path on both cards. No firmware bytes or guest
        // execution are needed to exercise the session reader.
        let slots = [
            super::super::loader_card::SLOT,
            super::super::loader_card::SLOT_2,
        ];
        let path = "/DCIM/100_FUJI/A.JPG";
        let first = (0..70_000)
            .map(|index| (index % 251) as u8)
            .collect::<Vec<_>>();
        let second = b"another slot\0\xff".to_vec();
        let assets = BTreeMap::from([
            ("first".into(), first.clone()),
            ("second".into(), second.clone()),
        ]);
        let media = slots
            .iter()
            .zip(["first", "second"])
            .map(|(base, id)| {
                json!({
                    "base": base, "present": true, "protected": false,
                    "format": {
                        "sectors": 0x800000, "max_dirty_sectors": 65536,
                        "partition_start": 8192, "sectors_per_cluster": 64, "label": "TEST"
                    },
                    "files": [[path, id]]
                })
            })
            .collect::<Vec<_>>();
        let windows = slots
            .iter()
            .map(|base| {
                json!({
                    "kind": "sdhci", "base": base, "size": 0x1000,
                    "options": {"controller": {"base": base, "protocol": "sdhc",
                        "transfer_ticks": 4, "clock_ticks": 2, "rca": 1, "ram_bytes": 0x10000}}
                })
            })
            .collect::<Vec<_>>();
        let peripherals = slots
            .iter()
            .map(|base| {
                json!({
                    "core": 0, "address": base, "physical": base, "size": 0x1000
                })
            })
            .collect::<Vec<_>>();
        let (mut session, _) = boot::open(boot::OpenOptions {
            definition: json!({"fixture": "xp5-card-export"}),
            mode: Mode::Strict,
            processors: serde_json::from_value(json!({
                "processors": [{"model": "armv8a", "released": true,
                    "registers": [["Pc", 0x10000], ["Pstate", 0x3cd]],
                    "mprofile": null, "rprofile": null}],
                "ram": [{"base": 0x10000, "size": 0x10000}],
                "mappings": [{"core": 0, "address": 0x10000, "physical": 0x10000,
                    "size": 0x10000, "permissions": 7}],
                "dma_mappings": [{"address": 0x10000, "physical": 0x10000,
                    "size": 0x10000, "permissions": 3}],
                "peripherals": peripherals, "decoders": [], "instructions_per_tick": [1, 1]
            }))
            .unwrap(),
            windows: serde_json::from_value(json!(windows)).unwrap(),
            imaging_view: None,
            dials: Default::default(),
            resources: board::Resources {
                sd: board::sd::resolve(serde_json::from_value(json!(media)).unwrap(), &assets)
                    .unwrap(),
                counting_dial: None,
                adc_samples: None,
                pins: Pins::shared(),
                clocks: Clocks::new(),
                companion: None,
                storage: None,
                displays: Default::default(),
                pwm: Default::default(),
                power: None,
                serial_hold: None,
                alarm_controller: None,
                power_resource: None,
                film_lut: Default::default(),
                card_raw_calibration: None,
            },
            engine: RunEngine::Unicorn,
            execution_policy: fujimod_emulator_cpu::ExecutionPolicy::Exact,
            execution_options: Default::default(),
            interrupts: None,
            aprofile: vec![],
            images: vec![],
            scene: None,
            windows_as: None,
            epoch: None,
        })
        .unwrap();

        let directory = std::env::temp_dir().join(format!(
            "xp5-card-export-session-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&directory).unwrap();
        let before = slots.map(|base| session.card_state(&format!("{base:#x}")).unwrap());
        let board_before = session.board.state();
        for (index, expected) in [first, second].iter().enumerate() {
            let destination = directory.join(format!("slot-{}.jpg", index + 1));
            let request =
                CardFileExport::parse(&format!("{}:{path}={}", index + 1, destination.display()))
                    .unwrap();
            request.export(&session).unwrap();
            assert_eq!(std::fs::read(&destination).unwrap(), *expected);
            assert!(request.export(&session).is_err());
            assert_eq!(std::fs::read(&destination).unwrap(), *expected);
            std::fs::remove_file(destination).unwrap();
        }
        let missing = CardFileExport::parse(&format!(
            "1:/MISSING.JPG={}",
            directory.join("missing.jpg").display()
        ))
        .unwrap();
        assert!(missing.export(&session).is_err());
        assert!(!missing.destination.exists());
        assert_eq!(
            slots.map(|base| session.card_state(&format!("{base:#x}")).unwrap()),
            before
        );
        assert_eq!(session.board.state(), board_before);

        session.card_contacts("0xff9b4000", false, false).unwrap();
        let ejected = CardFileExport::parse(&format!(
            "2:{path}={}",
            directory.join("ejected.jpg").display()
        ))
        .unwrap();
        assert!(ejected.export(&session).is_err());
        assert!(!ejected.destination.exists());
        std::fs::remove_dir(directory).unwrap();
    }
}
