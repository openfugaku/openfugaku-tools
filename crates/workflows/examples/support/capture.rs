//! The capture loop shared by `service_capture_run` (a real camera) and
//! `service_capture_emulated` (a modelled one): the same code reads each range.
use fujimod_usb::ff80::Session;
use fujimod_workflows::service_capture::{Plan, UsbIds};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
    time::Instant,
};

pub type Failure = Box<dyn std::error::Error>;

#[derive(Deserialize)]
pub struct Ranges {
    pub firmware_id: String,
    pub firmware_sha256: String,
    pub ranges: Vec<Extent>,
}
#[derive(Clone, Deserialize)]
pub struct Extent {
    pub name: String,
    pub address: u32,
    pub size: u32,
    pub group: String,
}
#[derive(Serialize)]
pub struct Done {
    pub name: String,
    pub address: u32,
    pub size: u32,
    pub sha256: String,
    pub seconds: f64,
}

/// Read every wanted range through `session` into `output`, listing each finished range in
/// `manifest.json`. The first failure stops the run; nothing is retried.
pub async fn capture(
    session: &mut Session,
    ids: &UsbIds,
    wanted: &[Extent],
    plans: Vec<Plan>,
    output: &Path,
) -> Result<(), Failure> {
    let mut manifest: Vec<Done> = Vec::new();
    for (extent, plan) in wanted.iter().zip(plans) {
        let started = Instant::now();
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(output.join(format!("{}.partial", extent.name)))?;
        let mut digest = Sha256::new();
        let mut reader = plan.prepare(session, ids).await?;
        let mut shown = 0;
        while let Some(chunk) = reader.next_chunk().await? {
            file.write_all(&chunk)?;
            digest.update(&chunk);
            let done = reader.bytes_completed();
            if done - shown >= 256 << 10 || done == extent.size {
                println!("{} {done}/{} bytes", extent.name, extent.size);
                shown = done;
            }
        }
        if reader.bytes_completed() != extent.size {
            return Err(format!("{} ended short", extent.name).into());
        }
        file.sync_all()?;
        fs::rename(
            output.join(format!("{}.partial", extent.name)),
            output.join(format!("{}.bin", extent.name)),
        )?;
        manifest.push(Done {
            name: extent.name.clone(),
            address: extent.address,
            size: extent.size,
            sha256: format!("{:x}", digest.finalize()),
            seconds: started.elapsed().as_secs_f64(),
        });
        fs::write(
            output.join("manifest.json"),
            serde_json::to_string_pretty(&manifest)?,
        )?;
    }
    Ok(())
}
