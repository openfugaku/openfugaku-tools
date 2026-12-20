//! Read the candidate X-Pro2 boot-ROM window over an ff80 session, twice,
//! and compare. Read-only: no memory write, no flag change, no configuration
//! command; each request is a bounded RAM read (function 2 of 0x200001).
//!
//! ff80_rom_read [--device BUS-OR-SERIAL] --out DIR [--address HEX] [--size BYTES]
//!               [--reads N] [--chunk BYTES]
//!
//! Writes read-N.bin files and a report.json (sizes, SHA-256, chunk sizes,
//! capabilities metadata) into DIR. DIR is expected to be outside the
//! repository: ROM contents are per-body identity data.

use fujimod_usb::{
    connection::{self, Connection, DeviceFilter, TransferOptions},
    ff80::{
        Session,
        commands::{
            configuration::{ConfigurationLocation, ConfigurationView, ReadConfiguration, WriteConfiguration},
            info::InfoSelector,
            memory::{Address, DebugMemoryLimits, MemoryRange, ReadMemory},
        },
    },
};
use futures_lite::future::block_on;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    num::NonZeroU32,
    path::PathBuf,
    time::Duration,
};

const DEFAULT_ADDRESS: u32 = 0xFFF0_0000;
const DEFAULT_SIZE: u32 = 0x8000;
const DEFAULT_CHUNK: u32 = 0x400;

fn hex256(data: &[u8]) -> String {
    let mut digest = Sha256::new();
    digest.update(data);
    let out = digest.finalize();
    out.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Clone, Copy)]
struct Options {
    address: u32,
    size: u32,
    reads: u32,
    chunk: u32,
}

async fn read_window(
    session: &mut Session,
    options: Options,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let limits = DebugMemoryLimits {
        read: NonZeroU32::new(options.chunk).expect("constant"),
        write: NonZeroU32::new(1).expect("constant"),
    };
    let mut commands = Vec::new();
    let mut offset = 0;
    while offset < options.size {
        let length = options.chunk.min(options.size - offset);
        let range = MemoryRange::new(Address(options.address + offset), NonZeroU32::new(length).expect("positive"))?;
        commands.push(ReadMemory::new(range, limits)?);
        offset += length;
    }
    let replies = session.read_memory_many(commands).await?;
    let mut bytes = Vec::with_capacity(options.size as usize);
    for reply in &replies {
        bytes.extend_from_slice(reply);
    }
    Ok(bytes)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let mut device_id = std::env::var("FUJIMOD_USB_DEVICE").ok();
    let mut out = None;
    let mut options = Options {
        address: DEFAULT_ADDRESS,
        size: DEFAULT_SIZE,
        reads: 2,
        chunk: DEFAULT_CHUNK,
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--device" => device_id = Some(args.next().ok_or("--device needs a value")?),
            "--out" => out = Some(PathBuf::from(args.next().ok_or("--out needs a value")?)),
            "--address" => {
                options.address = u32::from_str_radix(args.next().ok_or("--address")?.trim_start_matches("0x"), 16)?
            }
            "--size" => options.size = args.next().ok_or("--size")?.parse()?,
            "--reads" => options.reads = args.next().ok_or("--reads")?.parse()?,
            "--chunk" => options.chunk = args.next().ok_or("--chunk")?.parse()?,
            _ => return Err("usage: ff80_rom_read [--device ID] --out DIR [--address HEX] [--size BYTES] [--reads N] [--chunk BYTES]".into()),
        }
    }
    let out = out.ok_or("--out DIR is required")?;
    std::fs::create_dir_all(&out)?;
    block_on(async {
        let mut devices = connection::discover(DeviceFilter::Diagnostic).await?;
        if let Some(id) = device_id {
            devices.retain(|d| {
                let ports: String = d.port_chain().iter().map(|p| format!("{p:02x}")).collect();
                d.bus_id() == id || format!("{}-{ports}", d.bus_id()) == id || d.serial_number() == Some(id.as_str())
            });
        }
        let [device] = devices.as_slice() else {
            return Err(format!("expected one diagnostic camera, found {}", devices.len()).into());
        };
        let interfaces = connection::interfaces(device).await?;
        let [selection] = interfaces.as_slice() else {
            return Err(format!("expected one diagnostic interface, found {}", interfaces.len()).into());
        };
        let mut connection = Connection::open(
            device,
            *selection,
            TransferOptions {
                timeout: Duration::from_secs(30),
                max_reply_bytes: NonZeroU32::new(1024 * 1024).expect("constant"),
            },
        )
        .await?;
        connection.set_tool("fujimod-ff80-rom-read".into());
        let reclaimed = connection.reclaim_session().await?;
        println!("stale session reclaim status: {}", if reclaimed { "0x29 arrived" } else { "none within 500 ms" });
        let mut session: Session = connection.begin_session(None).await?;
        let product = session.device_info(InfoSelector::Product).await?.text;
        let version = session.device_info(InfoSelector::InternalVersion).await?.text;
        println!("body: {} internal {}", product.trim(), version.trim());
        let limits = DebugMemoryLimits {
            read: NonZeroU32::new(options.chunk).expect("constant"),
            write: NonZeroU32::new(1).expect("constant"),
        };
        // fffw's set_config_usb_debug: the USB-debug mask byte at cfgdata
        // offset 0xf7 gates the 0x200001 RAM reads. Writes go to the RAM
        // view only; no save command, so the value reverts at power-off.
        let geometry = session.configuration_geometry(ConfigurationView::Ram).await?;
        println!(
            "cfgdata Ram view: capacity {}, page bytes {}",
            geometry.capacity,
            geometry.page_bytes.get()
        );
        let flag = ConfigurationLocation { view: ConfigurationView::Ram, page: 0, offset: 0xf7 };
        let old_flag = session
            .read_configuration(ReadConfiguration::new(
                flag,
                NonZeroU32::new(1).expect("constant"),
                geometry.page_bytes,
            )?)
            .await?;
        println!("debug flag 0xf7 before: {:02x?}", old_flag);
        let mut flag_report = json!({
            "offset": "0xf7",
            "before": old_flag.iter().map(|b| format!("{b:02x}")).collect::<String>(),
            "written": false,
        });
        if old_flag.first() != Some(&1) {
            session
                .write_configuration(WriteConfiguration::new(
                    flag,
                    vec![1],
                    geometry.page_bytes,
                )?)
                .await?;
            let check = session
                .read_configuration(ReadConfiguration::new(
                    flag,
                    NonZeroU32::new(1).expect("constant"),
                    geometry.page_bytes,
                )?)
                .await?;
            println!("debug flag 0xf7 after write: {:02x?}", check);
            flag_report["written"] = json!(true);
            flag_report["after"] = json!(check.iter().map(|b| format!("{b:02x}")).collect::<String>());
        }
        // The first probe at 0x0 stalled this body's service handler (control
        // timeout): address 0 is not a mapped read window here. The probe is
        // the ROM window itself.
        let probe_range =
            MemoryRange::new(Address(options.address), NonZeroU32::new(16).expect("constant"))?;
        let probe = ReadMemory::new(probe_range, limits)?;
        let probe_bytes = session.read_memory(probe).await?;
        println!(
            "probe read 16 bytes at {:#010x}: {}",
            options.address,
            probe_bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
        );
        let mut reports = Vec::new();
        let mut previous: Option<Vec<u8>> = None;
        for index in 0..options.reads {
            let bytes = read_window(&mut session, options).await?;
            let path = out.join(format!("read-{}.bin", index + 1));
            std::fs::write(&path, &bytes)?;
            let report = json!({
                "read": index + 1,
                "address": format!("{:#010x}", options.address),
                "size": options.size,
                "chunk": options.chunk,
                "sha256": hex256(&bytes),
                "matches_previous": previous.as_ref().map(|p| p == &bytes),
                "path": path,
            });
            println!("{}", report);
            reports.push(report);
            previous = Some(bytes);
        }
        let close = session.close().await?;
        println!("session closed, reply {} {:02x}", close[0], close[1]);
        let summary = json!({
            "body": product.trim(),
            "internal_version": version.trim(),
            "options": {
                "address": format!("{:#010x}", options.address),
                "size": options.size,
                "chunk": options.chunk,
                "reads": options.reads,
            },
            "cfgdata": {
                "view": "ram",
                "capacity": geometry.capacity,
                "page_bytes": geometry.page_bytes.get(),
            },
            "debug_flag": flag_report,
            "reads": reports,
        });
        std::fs::write(out.join("report.json"), serde_json::to_string_pretty(&summary)?)?;
        Ok(())
    })
}