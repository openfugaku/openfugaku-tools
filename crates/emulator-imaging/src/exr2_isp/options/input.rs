//! Plan options of the EXR II image input model in `fujimod-emulator-exr2-isp`.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Command {
    PackedWrites,
    PackedWords,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PhaseAck {
    Disabled,
    Inactive,
    Enabled,
    PreserveFields,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ClockMode {
    InputEnable,
    RegisterPeriods,
    SourceMask,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClockSource {
    Periodic {
        period_ticks: u64,
        first_delay_ticks: Option<u64>,
    },
    Sensor {},
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Clock {
    pub mode: ClockMode,
    pub source: ClockSource,
    pub secondary: bool,
    pub companion_secondary: bool,
    /// With a sensor frame clock, a phase gate that turns on while the
    /// sensor has sync starts a frame: its phase edge is raised at once,
    /// comparators arm against that start and the next edge follows one
    /// frame period later.
    #[serde(default)]
    pub gate_start_edges: bool,
    /// With a sensor frame clock, times a RAW transfer by the sensor's lines
    /// instead of `raw_dma_ticks`: it ends this many lines after the last line
    /// of its input window, counted from the edge that starts the frame. A
    /// one-shot output bank then also waits for the window's last line.
    #[serde(default)]
    pub raw_delay_lines: Option<u32>,
    /// Sensor pixel clock in hertz for a sensor that drives no frame clock.
    /// One-shot output banks and the statistics then wait for the last line
    /// of the frame's input window; RAW transfers keep `raw_dma_ticks`.
    #[serde(default)]
    pub readout_pixel_clock_hz: Option<std::num::NonZeroU64>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Options {
    pub reset_ticks: u64,
    pub command_ticks: u64,
    pub phase_ticks: u64,
    pub command: Option<Command>,
    pub command_controls: Vec<u32>,
    pub phase_ack: PhaseAck,
    pub clock: Option<Clock>,
    pub sensor_period_ticks: Option<u64>,
    pub raw_dma_ticks: u64,
    pub readback_ticks: u64,
    pub cfa: Option<Vec<u8>>,
}
