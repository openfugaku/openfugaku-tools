//! Read-only check of the ff80 cfgdata USB-debug flag byte (offset 0xf7).
//! No memory commands, no configuration writes, no flag changes: geometry,
//! one configuration read, close.

//! ff80_flag_check [--device BUS-OR-SERIAL]

use fujimod_usb::{
    connection::{self, Connection, DeviceFilter, TransferOptions},
    ff80::{
        Session,
        commands::{
            configuration::{ConfigurationLocation, ConfigurationView, ReadConfiguration},
            info::InfoSelector,
        },
    },
};
use futures_lite::future::block_on;
use std::{num::NonZeroU32, time::Duration};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let mut device_id = std::env::var("FUJIMOD_USB_DEVICE").ok();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--device" => device_id = Some(args.next().ok_or("--device needs a value")?),
            _ => return Err("usage: ff80_flag_check [--device BUS-OR-SERIAL]".into()),
        }
    }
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
        connection.set_tool("fujimod-ff80-flag-check".into());
        let reclaimed = connection.reclaim_session().await?;
        println!(
            "stale session reclaim status: {}",
            if reclaimed { "0x29 arrived" } else { "none within 500 ms" }
        );
        let mut session: Session = connection.begin_session(None).await?;
        let product = session.device_info(InfoSelector::Product).await?.text;
        let version = session.device_info(InfoSelector::InternalVersion).await?.text;
        println!("body: {} internal {}", product.trim(), version.trim());
        let geometry = session.configuration_geometry(ConfigurationView::Ram).await?;
        println!(
            "cfgdata Ram view: capacity {}, page bytes {}",
            geometry.capacity,
            geometry.page_bytes.get()
        );
        let flag = ConfigurationLocation { view: ConfigurationView::Ram, page: 0, offset: 0xf7 };
        let value = session
            .read_configuration(ReadConfiguration::new(
                flag,
                NonZeroU32::new(1).expect("constant"),
                geometry.page_bytes,
            )?)
            .await?;
        println!(
            "debug flag 0xf7 (Ram view): {}",
            value.iter().map(|b| format!("{b:02x}")).collect::<String>()
        );
        let close = session.close().await?;
        println!("session closed, reply {} {:02x}", close[0], close[1]);
        Ok(())
    })
}