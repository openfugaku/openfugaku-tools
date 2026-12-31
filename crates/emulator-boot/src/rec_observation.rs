//! Passive checks of the firmware's located REC state and display output.
use fujimod_catalog::rec_readiness::{RecReadiness, StateWord};
use fujimod_emulator::board::Board;
use sha2::{Digest, Sha256};

pub(crate) fn read(board: &Board, word: StateWord) -> Result<u32, String> {
    let mut bytes = [0; 4];
    board.inspect_physical(word.address, &mut bytes[..usize::from(word.bytes)])?;
    Ok(u32::from_le_bytes(bytes))
}

fn intact(board: &Board, readiness: &RecReadiness) -> Result<bool, String> {
    for check in &readiness.identity_checks {
        let size = usize::try_from(check.size).map_err(|_| "identity check exceeds memory")?;
        let mut bytes = vec![0; size];
        board.inspect_physical(check.address, &mut bytes)?;
        let digest: String = Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if digest != check.sha256 {
            return Ok(false);
        }
    }
    Ok(true)
}

/// X-T3 and X-T5 have system mode 1 at REC after a start in REC, and 3 after a
/// start on the first-start pages, so a record that names one of the two stands
/// for both. Other values stay exact: X100V has 2 at REC, and X-T20 goes from 3
/// to 6 after its first-start pages, which no record names.
const REC_START_MODES: [u32; 2] = [1, 3];

fn is_rec_system_mode(recorded: u32, current: u32) -> bool {
    current == recorded
        || (REC_START_MODES.contains(&recorded) && REC_START_MODES.contains(&current))
}

pub(crate) fn at_rec(board: &Board, readiness: &RecReadiness) -> Result<bool, String> {
    Ok(read(board, readiness.ui_mode)? == readiness.rec_ui_mode
        && is_rec_system_mode(
            readiness.rec_system_mode,
            read(board, readiness.system_mode)?,
        )
        && read(board, readiness.pending_mode)? == 0
        && read(board, readiness.menu_active)? == 0
        && intact(board, readiness)?)
}

/// A frame drawn by the firmware has more than one color.
pub(crate) fn drawn(rgba: &[u8]) -> bool {
    let (pixels, _) = rgba.as_chunks::<4>();
    pixels.iter().any(|pixel| Some(pixel) != pixels.first())
}

pub(crate) fn shooting_screen(board: &Board, readiness: &RecReadiness) -> bool {
    if !at_rec(board, readiness).unwrap_or(false) {
        return false;
    }
    // Only a screen shown in REC is wanted: ask for the next presented frame.
    board.request_scanouts();
    let frames = board.display_frames();
    !frames.is_empty() && frames.iter().any(|frame| drawn(&frame.rgba))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const UI_MODE: u64 = 0x1000;
    const PENDING_MODE: u64 = 0x1004;
    const SYSTEM_MODE: u64 = 0x1008;
    const MENU_ACTIVE: u64 = 0x100c;
    const CODE: u64 = 0x2000;

    fn readiness(rec_system_mode: u32) -> RecReadiness {
        let word = |address: u64| json!({"address": address, "bytes": 4});
        let code: String = Sha256::digest([0; 16])
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        serde_json::from_value(json!({
            "$schema": fujimod_catalog::rec_readiness::REC_READINESS_SCHEMA_URI,
            "schema": 1,
            "id": "test-rec-readiness",
            "firmware_id": "test",
            "firmware_sha256": "0".repeat(64),
            "ui_mode": word(UI_MODE),
            "pending_mode": word(PENDING_MODE),
            "system_mode": word(SYSTEM_MODE),
            "menu_active": word(MENU_ACTIVE),
            "rec_ui_mode": 3,
            "rec_system_mode": rec_system_mode,
            "settle_milliseconds": 0,
            "identity_checks": [{"address": CODE, "size": 16, "sha256": code}]
        }))
        .unwrap()
    }

    /// A small board holding these words, with zeros for its stock code.
    fn session_with(words: [(u64, u32); 4]) -> fujimod_emulator_session::Session {
        let definition = serde_json::from_value(json!({
            "ram_size": 65536,
            "cores": 1,
            "discovery": false,
            "cbar": 0x2000_0000
        }))
        .unwrap();
        let (session, _) = fujimod_emulator_xp4_board::shared::from_definition(
            definition,
            None,
            Vec::new(),
            Vec::new(),
            fujimod_catalog_configuration::RunEngine::Unicorn,
        )
        .unwrap();
        for (address, value) in words {
            session
                .board
                .write_physical(address, &value.to_le_bytes())
                .unwrap();
        }
        session
    }

    /// Whether a camera holding these words is at REC, under a record made on a
    /// set-up camera and one made after a first start.
    fn at_rec_with(words: [(u64, u32); 4]) -> [bool; 2] {
        let session = session_with(words);
        [1, 3].map(|recorded| at_rec(&session.board, &readiness(recorded)).unwrap())
    }

    fn words(ui: u32, pending: u32, system: u32, menu: u32) -> [(u64, u32); 4] {
        [
            (UI_MODE, ui),
            (PENDING_MODE, pending),
            (SYSTEM_MODE, system),
            (MENU_ACTIVE, menu),
        ]
    }

    #[test]
    fn rec_holds_on_a_set_up_camera_and_after_a_first_start() {
        assert_eq!(at_rec_with(words(3, 0, 1, 0)), [true; 2]);
        assert_eq!(at_rec_with(words(3, 0, 3, 0)), [true; 2]);
    }

    #[test]
    fn other_modes_and_open_menus_are_not_rec() {
        // The first-start pages.
        assert_eq!(at_rec_with(words(5, 0, 3, 1)), [false; 2]);
        // A pending change of the UI mode.
        assert_eq!(at_rec_with(words(3, 4, 3, 0)), [false; 2]);
        // A menu over the shooting screen, and playback.
        assert_eq!(at_rec_with(words(3, 0, 3, 1)), [false; 2]);
        assert_eq!(at_rec_with(words(4, 0, 3, 0)), [false; 2]);
        // System modes these records do not stand for; 0 is unset and 7 service.
        for system in [0, 2, 6, 7] {
            assert_eq!(at_rec_with(words(3, 0, system, 0)), [false; 2]);
        }
    }

    #[test]
    fn a_record_of_another_system_mode_matches_only_that_mode() {
        let at = |system| {
            let session = session_with(words(3, 0, system, 0));
            at_rec(&session.board, &readiness(2)).unwrap()
        };
        assert_eq!([2, 1, 3].map(at), [true, false, false]);
    }

    #[test]
    fn changed_stock_code_is_not_rec() {
        let session = session_with(words(3, 0, 1, 0));
        session.board.write_physical(CODE, &[1]).unwrap();
        assert!(!at_rec(&session.board, &readiness(1)).unwrap());
    }
}
