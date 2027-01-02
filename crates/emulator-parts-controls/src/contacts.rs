//! The scripted contacts of a two-contact touch panel, shared by its controller models.
use fujimod_emulator_devices::parts::touch_input::{ContactInput, Phase};
use serde::{Deserialize, Serialize};

pub(crate) const CONTACTS: usize = 2;
pub(crate) const QUEUE_LIMIT: usize = 4096;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Contact {
    pub down: bool,
    pub x: u16,
    pub y: u16,
}

/// Which contacts are down after `script`, which starts with the contacts in
/// `planned` down and at time `last` or later, on a `width` by `height` panel.
pub(crate) fn plan<'a>(
    (width, height): (u16, u16),
    mut planned: [bool; CONTACTS],
    mut last: u64,
    script: impl IntoIterator<Item = &'a ContactInput>,
) -> Result<[bool; CONTACTS], String> {
    for e in script {
        if e.tick < last || e.contact >= CONTACTS || e.x >= width || e.y >= height {
            return Err(format!(
                "touch needs ordered future ticks, contact 0 or 1 and coordinates inside \
                 {width}x{height}"
            ));
        }
        if (e.phase == Phase::Down) == planned[e.contact] {
            return Err("touch phase conflicts with the scripted contact state".into());
        }
        planned[e.contact] = e.phase != Phase::Up;
        last = e.tick;
    }
    Ok(planned)
}
