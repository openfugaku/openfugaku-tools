//! Identify a diagnostic-route camera over ff80: read every device information
//! selector and print it. Read-only: no memory read, no write, no debug-flag
//! change; the session opens, queries and closes.
//!
//! ff80_identify [--device BUS-OR-SERIAL]
//!
//! Device selection uses FUJIMOD_USB_DEVICE (bus or bus-port hex) too. Prints
//! each selector's text and its raw reply bytes as hex.

use fujimod_usb::{
    connection::{self, Connection, DeviceFilter, TransferOptions},
    ff80::{Session, commands::info::InfoSelector},
};
use futures_lite::future::block_on;
use std::{num::NonZeroU32, time::Duration};

const SELECTORS: [(&str, InfoSelector); 7] = [
    ("vendor", InfoSelector::Vendor),
    ("manufacturer", InfoSelector::Manufacturer),
    ("product", InfoSelector::Product),
    ("internal_version", InfoSelector::InternalVersion),
    ("device_type", InfoSelector::DeviceType),
    ("serial", InfoSelector::Serial),
    ("framework", InfoSelector::Framework),
];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let mut device_id = std::env::var("FUJIMOD_USB_DEVICE").ok();
    let mut reclaim = true;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--device" => device_id = Some(args.next().ok_or("--device needs a value")?),
            "--no-reclaim" => reclaim = false,
            _ => return Err("usage: ff80_identify [--device BUS-OR-SERIAL] [--no-reclaim]".into()),
        }
    }
    block_on(async {
        let mut devices = connection::discover(DeviceFilter::Diagnostic).await?;
        if let Some(id) = device_id {
            devices.retain(|d| {
                let ports: String = d.port_chain().iter().map(|p| format!("{p:02x}")).collect();
                d.bus_id() == id
                    || format!("{}-{ports}", d.bus_id()) == id
                    || d.serial_number() == Some(id.as_str())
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
                timeout: Duration::from_secs(5),
                max_reply_bytes: NonZeroU32::new(1024 * 1024).expect("constant"),
            },
        )
        .await?;
        connection.set_tool("fujimod-ff80-identify".into());
        if reclaim {
            let reclaimed = connection.reclaim_session().await?;
            println!(
                "stale session reclaim status: {}",
                if reclaimed { "0x29 arrived" } else { "none within 500 ms" }
            );
        }
        let mut session: Session = connection.begin_session(None).await?;
        for (name, selector) in SELECTORS {
            match session.device_info(selector).await {
                Ok(info) => println!("{name}: {:?} raw {}", info.text, hex(&info.raw)),
                Err(error) => println!("{name}: error {error}"),
            }
        }
        let close = session.close().await?;
        println!("session closed, reply {}", hex(&close));
        Ok(())
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}