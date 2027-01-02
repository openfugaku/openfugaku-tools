//! DMA state the two EXR II output banks share through one board wire.
use crate::exr2_isp::dma::{self, Transfer};
use fujimod_emulator_devices::exr::display_pipe::{LiveVideoFrame, LiveVideoHandle};
use fujimod_emulator_devices::exr2::irq_routes::Irq;
use std::sync::{Arc, Mutex};

/// Both banks share this physical output interface. Reservations are current
/// frame spans, never a history; alias overlap is refused before DMA begins.
#[derive(Clone)]
pub struct OutputChannels(pub Arc<Mutex<Channels>>, LiveVideoHandle);

/// A completed transfer stays in `transfers` until acknowledged or replaced by
/// the next frame's; `unacknowledged` holds the completion status the guest
/// has not yet acknowledged, independent of the next transfer.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct Channels {
    pub transfers: [Option<FrameTransfer>; 2],
    pub dma: [Transfer; 2],
    pub clock: Option<dma::Clock>,
    pub irqs: [Option<u32>; 2],
    pub armed: [bool; 2],
    pub readback_routes: Option<[Option<Irq>; 2]>,
    pub readback_deadline: Option<u64>,
    pub unacknowledged: [bool; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_video: Option<LiveVideoFrame>,
}

impl Default for OutputChannels {
    fn default() -> Self {
        let result = Self(
            Arc::new(Mutex::new(Channels::default())),
            LiveVideoHandle::new(),
        );
        drop(result.0.lock().unwrap());
        result
    }
}

impl OutputChannels {
    pub fn from_channels(channels: Channels) -> Self {
        let handle = LiveVideoHandle::new();
        handle.set(channels.latest_video);
        Self(Arc::new(Mutex::new(channels)), handle)
    }

    pub fn live_video(&self) -> LiveVideoHandle {
        self.1.clone()
    }

    pub fn publish_live_video(&self, frame: LiveVideoFrame) {
        if let Ok(mut ch) = self.0.lock() {
            ch.latest_video = Some(frame);
        }
        self.1.set(Some(frame));
    }

    pub fn checkpoint(&self) -> Result<fujimod_emulator_devices::checkpoint::Checkpoint, String> {
        fujimod_emulator_devices::checkpoint::Checkpoint::encode(
            "output-channels",
            &*self.0.lock().map_err(|_| "output-channels poisoned")?,
        )
    }
    pub fn validate_checkpoint(
        &self,
        saved: &fujimod_emulator_devices::checkpoint::Checkpoint,
    ) -> Result<(), String> {
        let _: Channels = saved.decode("output-channels")?;
        Ok(())
    }
    pub fn restore_checkpoint(
        &self,
        saved: &fujimod_emulator_devices::checkpoint::Checkpoint,
    ) -> Result<(), String> {
        let restored = saved.decode::<Channels>("output-channels")?;
        let latest = restored.latest_video;
        *self.0.lock().map_err(|_| "output-channels poisoned")? = restored;
        self.1.set(latest);
        Ok(())
    }

    pub fn fingerprint(&self) -> serde_json::Value {
        let channels = self.0.lock().unwrap();
        let Channels {
            transfers,
            dma,
            clock,
            irqs,
            armed,
            readback_routes,
            readback_deadline,
            unacknowledged,
            latest_video,
        } = &*channels;
        let mut value = serde_json::json!({"transfers":transfers,"dma":dma.iter().map(Transfer::fingerprint).collect::<Vec<_>>(),
            "clock":clock,"irqs":irqs,"armed":armed,"readback_routes":readback_routes,"readback_deadline":readback_deadline,
            "unacknowledged":unacknowledged});
        if let Some(vid) = latest_video {
            value["latest_video"] = serde_json::json!(vid);
        }
        value
    }
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Source {
    Frame(u64),
    Memory,
}

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct FrameTransfer {
    pub source: Source,
    pub span: (u64, u64),
    pub completed: bool,
    pub route: Irq,
}
