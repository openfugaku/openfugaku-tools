//! Plan options of the EXR II FFF11000 block model in `fujimod-emulator-exr2-isp`.
use serde::{Deserialize, Serialize};

/// Selects whether the observed control 3-to-2 transition is acknowledged.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ControlMode {
    #[default]
    RegisterOnly,
    ClearBit0Ack {
        delay_ticks: u64,
    },
}

/// Selects the register layout of the FFF11000 block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Layout {
    /// Strict EXR II register masks, readability, and 3-to-2 control transitions.
    #[default]
    Exr2,
    /// Original EXR register layout (wider 0x04 mask, readable 0x48/0x4c,
    /// 5-bit control commands, and 0x48 clear during pending control ack).
    Exr,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Options {
    #[serde(default)]
    pub control_mode: ControlMode,
    #[serde(default)]
    pub layout: Layout,
}
