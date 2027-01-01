//! The read-only PTP checks a real X-Pro2 5.11 went through over WebUSB
//! (research/xpro2/usb-service-entry.md, "Other PTP features on a real
//! X-Pro2"), run against the emulated camera in its current PC connection
//! mode. Each result is one `FUJIMOD ptp check NAME: ...` line, so that a run
//! can be compared with the camera's answers line by line.
//!
//! - USB tether shooting: the focus area descriptor `d395`, the battery
//!   `5001` and histogram `d22f` values, `Tether::autofocus`, three live
//!   view frames, and InitiateCapture after each advertised gesture while
//!   live view runs.
//! - USB RAW CONV./BACKUP RESTORE: `backup::download` (object 0).
//! - USB card reader: the card walked folder by folder from its root.
//!
//! Nothing is written to the camera beyond what those features send:
//! host priority (returned at the end), the gesture property and
//! InitiateCapture.
use fujimod_fuji_ptp::controls::{self, UsbMode};
use fujimod_fuji_ptp::tether::{Tether, Timing};
use fujimod_ptp::{Error, Session, Transport};

/// Fujifilm's gesture property; InitiateCapture performs its value.
const ACTION: u16 = 0xd208;
const AF_STATUS: u16 = 0xd209;
const FOCUS_POSITION: u16 = 0xd171;
const FOCUS_MODE: u16 = 0x500a;
const FOCUS_AREA: u16 = 0xd395;
const BATTERY_LEVEL: u16 = 0x5001;
const HISTOGRAM: u16 = 0xd22f;
/// The gestures a real X-Pro2 refused with 0x2002 during live view, each
/// followed by its unlock.
const LIVE_VIEW_GESTURES: [(u16, u16); 3] = [(0x0200, 4), (0x9100, 1), (0x9000, 2)];
/// Live view frames read, as on the camera.
const FRAMES: usize = 3;
/// Guest milliseconds allowed for one live view frame.
const FRAME_WAIT_MS: u64 = 2_000;
/// Host idles allowed while the camera answers busy.
const BUSY_WAIT_MS: u32 = 3_000;
/// Folder levels walked down from the card's root.
const CARD_DEPTH: usize = 4;
/// PTP's object format for a folder, and the parent of root objects.
const ASSOCIATION: u16 = 0x3001;
const ROOT: u32 = 0xffff_ffff;

/// A check after which the camera left a transaction unanswered.
struct Abandoned;

impl std::fmt::Display for Abandoned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the camera left a transaction unanswered")
    }
}

impl From<Abandoned> for String {
    fn from(abandoned: Abandoned) -> Self {
        abandoned.to_string()
    }
}

/// Stops the checks when the camera left a transaction unanswered: the
/// session cannot go on, and the run reports what was seen.
fn unanswered<R>(result: &fujimod_ptp::Result<R>) -> Result<(), Abandoned> {
    if matches!(result, Err(Error::Transport(_) | Error::Protocol(_))) {
        line("session", "abandoned");
        return Err(Abandoned);
    }
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A PTP reply as a check line shows it: `ok` or the response code.
fn answer<R>(result: &fujimod_ptp::Result<R>) -> String {
    match result {
        Ok(_) => "ok".into(),
        Err(Error::Response { code, .. }) => format!("{code:#06x}"),
        Err(error) => format!("error {error}"),
    }
}

fn line(name: &str, text: impl std::fmt::Display) {
    eprintln!("FUJIMOD ptp check {name}: {text}");
}

/// The width and height in a baseline or progressive JPEG's frame header.
pub(crate) fn jpeg_size(jpeg: &[u8]) -> Option<(u16, u16)> {
    if jpeg.get(..2)? != [0xff, 0xd8] {
        return None;
    }
    let mut at = 2;
    loop {
        while *jpeg.get(at)? == 0xff && *jpeg.get(at + 1)? == 0xff {
            at += 1;
        }
        if *jpeg.get(at)? != 0xff {
            return None;
        }
        let marker = *jpeg.get(at + 1)?;
        let length = usize::from(u16::from_be_bytes([*jpeg.get(at + 2)?, *jpeg.get(at + 3)?]));
        if matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
            let height = u16::from_be_bytes([*jpeg.get(at + 5)?, *jpeg.get(at + 6)?]);
            let width = u16::from_be_bytes([*jpeg.get(at + 7)?, *jpeg.get(at + 8)?]);
            return Some((width, height));
        }
        if marker == 0xda || length < 2 {
            return None;
        }
        at += 2 + length;
    }
}

async fn read_u16<T: Transport>(session: &mut Session<T>, code: u16) -> fujimod_ptp::Result<u16> {
    let data = session
        .call(fujimod_ptp::GET_DEVICE_PROP_VALUE, &[code.into()], None)
        .await?
        .data;
    match data.as_slice() {
        [a, b] => Ok(u16::from_le_bytes([*a, *b])),
        _ => Err(Error::Protocol(format!("{code:#06x} is not 16 bits"))),
    }
}

async fn write_u16<T: Transport>(
    session: &mut Session<T>,
    code: u16,
    value: u16,
) -> fujimod_ptp::Result<()> {
    session
        .call(
            fujimod_ptp::SET_DEVICE_PROP_VALUE,
            &[code.into()],
            Some(&value.to_le_bytes()),
        )
        .await
        .map(drop)
}

/// Guest time passes with each transaction, not with host sleeps.
fn timing() -> Timing {
    Timing {
        settle: std::time::Duration::ZERO,
        poll: std::time::Duration::ZERO,
        attempts: 4000,
    }
}

/// How the checks let guest time pass and read it.
pub(crate) struct Clock<'a> {
    /// Let a short slice of guest time pass.
    pub idle: &'a mut dyn FnMut() -> Result<(), String>,
    /// The guest's virtual tick.
    pub now: &'a dyn Fn() -> u64,
    pub ticks_per_second: u64,
}

impl Clock<'_> {
    fn idle(&mut self) -> Result<(), String> {
        (self.idle)()
    }

    /// Guest milliseconds since `start`.
    fn since(&self, start: u64) -> u64 {
        (self.now)().saturating_sub(start) * 1000 / self.ticks_per_second.max(1)
    }
}

pub(crate) async fn run<T: Transport>(transport: T, mut clock: Clock<'_>) -> Result<(), String> {
    let text = |e: Error| e.to_string();
    let mut session = Session::open(transport).await.map_err(text)?;
    // In USB CARD READER the camera refuses the USB mode property (0x200a),
    // as a real X-Pro2 did.
    let mode = controls::usb_mode(&mut session).await;
    match &mode {
        Ok(mode) => line("usb mode", format!("{mode:?}")),
        Err(Error::Response { .. }) => line("usb mode", answer(&mode)),
        Err(error) => return Err(error.to_string()),
    }
    let checked = match mode {
        Ok(UsbMode::Tether) => tether(&mut session, &mut clock).await,
        Ok(UsbMode::RawConversion) => backup(&mut session).await,
        _ => card(&mut session).await,
    };
    match checked {
        // A check the camera never answered is a result, reported above.
        Err(error) if error == Abandoned.to_string() => return Ok(()),
        result => result?,
    }
    session.close().await.map_err(text)?;
    line("session", "closed");
    Ok(())
}

async fn tether<T: Transport>(
    session: &mut Session<T>,
    clock: &mut Clock<'_>,
) -> Result<(), String> {
    let text = |e: Error| e.to_string();
    let descriptor = session
        .call(
            fujimod_ptp::GET_DEVICE_PROP_DESC,
            &[FOCUS_AREA.into()],
            None,
        )
        .await;
    match &descriptor {
        Ok(reply) => line("d395 descriptor", hex(&reply.data)),
        Err(_) => line("d395 descriptor", answer(&descriptor)),
    }
    for (name, code) in [("5001 value", BATTERY_LEVEL), ("d22f value", HISTOGRAM)] {
        let reply = session
            .call(fujimod_ptp::GET_DEVICE_PROP_VALUE, &[code.into()], None)
            .await;
        match &reply {
            Ok(reply) => line(name, hex(&reply.data)),
            Err(_) => line(name, answer(&reply)),
        }
    }
    let focus_mode = read_u16(session, FOCUS_MODE).await.map_err(text)?;
    line("focus mode", format!("{focus_mode:#06x}"));

    focus_position(session, "focus position").await;
    let mut tether = Tether::usb(session, timing()).await.map_err(text)?;
    let focused = tether.autofocus().await;
    line("autofocus", format!("{focused:?}"));
    drop(tether);
    focus_position(session, "focus position after autofocus").await;
    let mut tether = Tether::usb(session, timing()).await.map_err(text)?;
    let result = live_view(&mut tether, clock).await;
    let live = matches!(result, Ok(true));
    if let Err(error) = &result {
        line("live view", format!("error {error}"));
    }
    if !live {
        tether
            .release()
            .await
            .map_err(|e| format!("release: {e}"))?;
        line("priority", "returned");
        return result.map(drop);
    }
    // Live view is on. fuji-ptp refuses autofocus here on an X-Pro2 without
    // sending anything; the gestures below go out raw, as on the camera.
    line(
        "autofocus in live view",
        format!("{:?}", tether.autofocus().await),
    );
    drop(tether);
    for (press, unlock) in LIVE_VIEW_GESTURES {
        for code in [press, unlock] {
            let set = write_u16(session, ACTION, code).await;
            let capture = match set {
                Ok(()) => session.capture(0, 0).await,
                Err(error) => Err(error),
            };
            line(
                &format!("live view gesture {code:#06x}"),
                format!("capture {}", answer(&capture)),
            );
            unanswered(&capture)?;
        }
    }
    match read_u16(session, AF_STATUS).await {
        Ok(status) => line("af status after gestures", status),
        Err(error) => line("af status after gestures", answer::<()>(&Err(error))),
    }
    let stopped = session.stop_capture(0).await;
    line("live view stop", answer(&stopped));
    unanswered(&stopped)?;
    let mut tether = Tether::usb(session, timing()).await.map_err(text)?;
    tether
        .release()
        .await
        .map_err(|e| format!("release: {e}"))?;
    line("priority", "returned");
    Ok(())
}

/// The lens focus position `d171`, signed: the camera read -4 in M, 0 in
/// AF-S and 354 while a half press held focus.
async fn focus_position<T: Transport>(session: &mut Session<T>, name: &str) {
    match read_u16(session, FOCUS_POSITION).await {
        Ok(position) => line(name, position as i16),
        Err(error) => line(name, answer::<()>(&Err(error))),
    }
}

/// Three live view frames through fuji-ptp. Ok(true) leaves live view on.
async fn live_view<T: Transport>(
    tether: &mut Tether<'_, T>,
    clock: &mut Clock<'_>,
) -> Result<bool, String> {
    let text = |e: Error| e.to_string();
    // After a failed focus a real X-Pro2 answered 0x2019 (busy) to
    // InitiateOpenCapture for about 480 ms; wait it out, counting.
    let (mut busy, mut waited) = (0, 0);
    let start = (clock.now)();
    loop {
        match tether.start_live_view().await {
            Ok(()) => break,
            Err(Error::Response {
                code: fujimod_ptp::DEVICE_BUSY,
                ..
            }) if waited < BUSY_WAIT_MS => {
                busy += 1;
                clock.idle()?;
                waited += 1;
            }
            Err(error) => {
                line("live view start", answer::<()>(&Err(error)));
                return Ok(false);
            }
        }
    }
    line(
        "live view start",
        format!(
            "ok after {busy} busy answers over {} guest ms",
            clock.since(start)
        ),
    );
    for frame in 0..FRAMES {
        let start = (clock.now)();
        let jpeg = loop {
            if let Some(jpeg) = tether.preview().await.map_err(text)? {
                break jpeg;
            }
            if clock.since(start) >= FRAME_WAIT_MS {
                line(&format!("live view frame {frame}"), "none");
                return Ok(true);
            }
            clock.idle()?;
        };
        let size = jpeg_size(&jpeg)
            .map(|(width, height)| format!("{width}x{height}"))
            .unwrap_or_else(|| "not a JPEG".into());
        line(
            &format!("live view frame {frame}"),
            format!(
                "{size} {} bytes after {} guest ms",
                jpeg.len(),
                clock.since(start)
            ),
        );
    }
    Ok(true)
}

async fn backup<T: Transport>(session: &mut Session<T>) -> Result<(), String> {
    let info = session.device_info().await.map_err(|e| e.to_string())?;
    let capability = fujimod_fuji_ptp::backup::BackupCapability {
        identity: fujimod_fuji_ptp::settings::Identity {
            model: info.model.clone(),
            firmware: info.device_version.clone(),
            serial: info.serial_number.clone(),
        },
        maximum_bytes: 1 << 20,
        qualification: "emulator check".into(),
    };
    match fujimod_fuji_ptp::backup::download(session, &capability).await {
        Ok(backup) => line(
            "backup",
            format!(
                "object 0, {} bytes, model {:?}",
                backup.file().bytes().len(),
                backup.file().model()
            ),
        ),
        Err(error) => line("backup", format!("error {error}")),
    }
    Ok(())
}

/// The card folder by folder: each level lists the root (or the folder
/// found one level up) and descends into its last folder.
async fn card<T: Transport>(session: &mut Session<T>) -> Result<(), String> {
    let text = |e: Error| e.to_string();
    let storages = session.storage_ids().await.map_err(text)?;
    line("storages", format!("{storages:08x?}"));
    for storage in storages {
        let mut parent = ROOT;
        let mut path = String::new();
        for _ in 0..CARD_DEPTH {
            let handles = session.handles(storage, 0, parent).await;
            let Ok(handles) = handles else {
                line(&format!("card {storage:#010x} {path}/"), answer(&handles));
                break;
            };
            let mut names = Vec::new();
            let mut last_folder = None;
            for handle in handles {
                let info = session.object_info(handle).await.map_err(text)?;
                if info.format == ASSOCIATION {
                    last_folder = Some((handle, info.filename.clone()));
                    names.push(format!("{}/", info.filename));
                } else {
                    names.push(info.filename);
                }
            }
            line(&format!("card {storage:#010x} {path}/"), names.join(","));
            let Some((handle, name)) = last_folder else {
                break;
            };
            parent = handle;
            path = format!("{path}/{name}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_header_gives_the_jpeg_size() {
        // SOI, an APP0 segment of 4 bytes, then SOF0 with 480 lines of 640.
        let jpeg = [
            0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 0x00, 0x00, 0xff, 0xc0, 0x00, 0x11, 0x08, 0x01,
            0xe0, 0x02, 0x80, 0x03,
        ];
        assert_eq!(jpeg_size(&jpeg), Some((640, 480)));
        assert_eq!(jpeg_size(&jpeg[..12]), None);
        assert_eq!(jpeg_size(b"not a jpeg"), None);
    }
}
