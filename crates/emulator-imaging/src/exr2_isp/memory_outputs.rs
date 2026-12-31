//! RAW readback destinations and sensor readout timing the EXR II image input
//! and output banks share through one board wire.
use crate::exr2_isp::dma::{Raster, Transfer};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

#[derive(Default, Serialize, Deserialize)]
pub struct MemoryOutputs {
    pub destinations: [Option<Raster>; 2],
    pub active_destinations: [Option<Raster>; 2],
    pub transfers: [Transfer; 2],
    pub active: bool,
    /// Guest tick at which the sensor has delivered the last line of the
    /// running frame's input window. None without a line-timed readout.
    #[serde(default)]
    pub sensor_window_end: Option<u64>,
}
pub type MemoryOutputHandle = Arc<Mutex<MemoryOutputs>>;
impl MemoryOutputs {
    pub fn fingerprint(&self) -> serde_json::Value {
        let Self {
            destinations,
            active_destinations,
            transfers,
            active,
            sensor_window_end,
        } = self;
        serde_json::json!({"destinations":destinations,
            "active_destinations":active_destinations,"active":active,"sensor_window_end":sensor_window_end,
            "transfers":transfers.iter().map(Transfer::fingerprint).collect::<Vec<_>>()})
    }
    pub fn configure(&mut self, channel: usize, raster: Option<Raster>) -> Result<(), String> {
        if channel >= 2 {
            return Err("RAW readback output channel is invalid".into());
        }
        if self.destinations[channel] == raster {
            return Ok(());
        }
        if let Some(r) = raster {
            r.validate(r.width * 2)?;
        }
        self.destinations[channel] = raster;
        Ok(())
    }
    pub fn completed(&self) -> bool {
        self.active && self.transfers.iter().all(|t| t.deadline().is_none())
    }
}
/// Ticks from the frame edge at `edge` until a one-shot output bank completes,
/// given the bank's own `latency`.
///
/// A one-shot readout carries the frame whose exposure stock is waiting for, so
/// it cannot complete before the sensor has read that frame's input window. On
/// the X-E2S the 151.5 ms still frame outlasts the bank's own latency, and stock
/// tells a single still from a burst by whether the RAW completes before the
/// image this readout feeds (cards 62 and 63: RAW completion 0x3f09 at 292.3 ms,
/// the readout's consumer 0x3f53 at 300.9 and 301.9 ms).
pub fn one_shot_delay(
    wire: &Option<MemoryOutputHandle>,
    edge: u64,
    latency: u64,
) -> Result<u64, String> {
    let Some(wire) = wire else {
        return Ok(latency);
    };
    let outputs = wire.lock().map_err(|_| "RAW readback outputs poisoned")?;
    Ok(outputs
        .sensor_window_end
        .map_or(latency, |end| latency.max(end.saturating_sub(edge))))
}
