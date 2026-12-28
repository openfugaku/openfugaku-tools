//! Card files over the debug link. All addresses come from a selected capability.
//! The installed-service protocol is shared with the report file service.
use crate::{
    Error, Result,
    ff80::{
        Session,
        commands::{
            info::InfoSelector,
            memory::{Address, DebugMemoryLimits, MemoryRange},
        },
    },
    operations::memory::{read_range, write_range},
};
pub use fujimod_catalog_card::{FirmwareCard, Mechanism};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    num::NonZeroU32,
    time::{Duration, Instant},
};

/// Bound one request while the backend streams through its owned buffer.
pub const MAX_REQUEST_BYTES: u32 = 8 * 1024 * 1024;

/// Caller-qualified buffer transports keep file protocols independent of USB
/// acceleration. Reads bound DMA to an admitted aperture; uploads own their padding.
pub trait BufferIo: Send {
    /// Admit an owned DMA upload. Cached-buffer callers clean/invalidate before
    /// delegation, then synchronize again before the device consumes the data.
    fn admits_write(&self, _address: u32, _size: u32, _capacity: u32) -> bool {
        false
    }

    /// Return true after uploading only within this caller-owned buffer. False
    /// selects bounded CPU writes. Control words always use the CPU writer.
    fn write_owned<'a>(
        &'a mut self,
        _session: &'a mut Session,
        _address: u32,
        _data: &'a [u8],
        _capacity: u32,
    ) -> crate::emulator::EndpointFuture<'a, Result<bool>> {
        Box::pin(async { Ok(false) })
    }
    fn admits(&self, address: u32, size: u32) -> bool;
    fn read<'a>(
        &'a mut self,
        session: &'a mut Session,
        address: u32,
        size: u32,
    ) -> crate::emulator::EndpointFuture<'a, Result<Vec<u8>>>;
}

mod mailbox;
/// A client-owned service entered through a temporarily borrowed query slot.
#[derive(Clone, Copy, Debug)]
pub struct QueryTrigger {
    pub slot: u32,
    pub stock: u32,
    pub outputs: u32,
    pub entry: u32,
    pub argument: u32,
}
#[cfg(test)]
mod protocol_tests;
mod sdk;
mod volume;
pub use volume::Volume;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub bytes: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DirectoryEntry {
    pub name: String,
    pub bytes: u32,
    pub directory: bool,
    pub read_only: bool,
}

/// File contents remain binary and are never serialized into the capability.
pub enum Request {
    List {
        pattern: String,
    },
    Read {
        path: String,
        max_bytes: u32,
        /// The caller knows the exact size: read exactly this many bytes, with no
        /// end-of-file probe. Fewer bytes arriving is an error. `None` reads through EOF.
        expected_bytes: Option<u32>,
    },
    Write {
        path: String,
        data: Vec<u8>,
    },
    Delete {
        path: String,
    },
    ReadDirectory {
        path: String,
    },
    ReadAt {
        path: String,
        offset: u32,
        size: u32,
    },
    WriteAt {
        path: String,
        offset: u32,
        data: Vec<u8>,
    },
    Create {
        path: String,
    },
    /// Close an existing file with a nonzero byte limit.
    Shrink {
        path: String,
        size: u32,
    },
    /// Whole files, each with the most bytes it may have, in as few transfers as they fit.
    ReadMany {
        files: Vec<(String, u32)>,
    },
    /// Whole files, each read back from the card and compared; any failure stops.
    WriteMany {
        files: Vec<(String, Vec<u8>)>,
    },
    /// Single files by exact name, in order; a missing one counts as deleted. Stops at
    /// the first one the camera refuses. All that went are looked for once more.
    DeleteMany {
        paths: Vec<String>,
    },
}
/// One file of `Request::ReadMany`; the stock status when the camera refused it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BatchFile {
    Bytes(Vec<u8>),
    NotOpened(u32),
    NotRead(u32),
    /// Larger than its limit or than the buffer.
    TooLarge,
}
pub enum Response {
    Files(Vec<BatchFile>),
    /// The first `gone` paths are off the card; the stock status of the next one, if any.
    Deleted {
        gone: usize,
        refused: Option<u32>,
    },
    Entries(Vec<Entry>),
    Bytes(Vec<u8>),
    Done,
    Directory(Vec<DirectoryEntry>),
}

fn validate_request(request: &Request) -> Result<()> {
    match request {
        Request::List { pattern } => path(pattern, true),
        Request::ReadDirectory { path: p } => {
            if p == "A:\\" {
                Ok(())
            } else {
                path(p, false)
            }
        }
        Request::Read { path: p, .. }
        | Request::Write { path: p, .. }
        | Request::Delete { path: p }
        | Request::ReadAt { path: p, .. }
        | Request::WriteAt { path: p, .. }
        | Request::Create { path: p }
        | Request::Shrink { path: p, .. } => path(p, false),
        Request::ReadMany { files } => files.iter().try_for_each(|(p, _)| path(p, false)),
        Request::WriteMany { files } => files.iter().try_for_each(|(p, _)| path(p, false)),
        Request::DeleteMany { paths } => paths.iter().try_for_each(|p| path(p, false)),
    }?;
    match request {
        Request::Read {
            max_bytes,
            expected_bytes: Some(expected),
            ..
        } => require(
            (1..=*max_bytes).contains(expected),
            "Expected size must be between 1 and the read limit",
        ),
        Request::Shrink { size, .. } => require(*size != 0, "Use Create to truncate to zero"),
        Request::ReadAt { offset, size, .. } => require(
            *size <= MAX_REQUEST_BYTES && offset.checked_add(*size).is_some(),
            "Invalid bounded card read",
        ),
        Request::WriteAt { offset, data, .. } => require(
            data.len() <= MAX_REQUEST_BYTES as usize
                && u64::from(*offset) + data.len() as u64 <= u64::from(u32::MAX),
            "Invalid bounded card write",
        ),
        Request::WriteMany { files } => {
            let names: BTreeSet<_> = files.iter().map(|(p, _)| p.to_ascii_uppercase()).collect();
            require(names.len() == files.len(), "The same card file twice")
        }
        _ => Ok(()),
    }
}

fn fail(message: impl Into<String>) -> Error {
    Error::Card(message.into())
}
fn require(ok: bool, message: &str) -> Result<()> {
    if ok { Ok(()) } else { Err(fail(message)) }
}
fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("checked field"))
}
fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}
fn range(address: u32, size: u32) -> Result<MemoryRange> {
    MemoryRange::new(
        Address(address),
        NonZeroU32::new(size).ok_or(Error::InvalidLength)?,
    )
}
fn path(value: &str, listing: bool) -> Result<()> {
    let b = value.as_bytes();
    require(
        b.len() >= 4 && b.len() < 48 && b[0] == b'A' && &b[1..3] == b":\\",
        "Only SD0 A-drive paths are allowed",
    )?;
    require(
        b[3..]
            .iter()
            .all(|c| is_short_name_byte(*c) || *c == b'\\' || listing && b"*?".contains(c)),
        "Invalid card path",
    )?;
    require(
        !value[3..]
            .split('\\')
            .any(|s| s.is_empty() || s == "." || s == ".."),
        "Invalid card path component",
    )
}

/// ASCII characters accepted in FAT short names, including generated aliases.
pub fn is_short_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b".$%'-_@~`!(){}^#&".contains(&byte)
}

/// What one operation did and where its time went (host clock).
#[derive(Clone, Debug, Default, Serialize)]
pub struct Receipt {
    /// Large transfers used a block from the stock heap, not only the small pool block.
    pub heap: bool,
    /// The heap handed out a block that could not be identified. It stays allocated
    /// until the camera restarts, and later operations use the pool block.
    pub heap_lost: bool,
    /// File bytes per stock call, at the end of the operation.
    pub buffer_bytes: u32,
    pub file_calls: u32,
    pub polls: u32,
    /// File bytes sent by the caller's `BufferIo`, and by plain memory writes.
    pub uploaded: u64,
    pub cpu_written: u64,
    pub e1_transfers: u32,
    /// Stock file calls, from the request to the seen completion.
    pub file_us: u64,
    /// Directory scans, all steps with their host reads.
    pub scan_us: u64,
    pub upload_us: u64,
    pub e1_us: u64,
    pub total_us: u64,
}

struct Host<'a> {
    session: &'a mut Session,
    limits: DebugMemoryLimits,
    io: Option<&'a mut dyn BufferIo>,
    /// Stock calls through a held query slot overwrite the source pair an E1 reader
    /// publishes, so reads go through the CPU until the slot is given back.
    held: bool,
}
impl<'a> Host<'a> {
    fn new(
        session: &'a mut Session,
        limits: DebugMemoryLimits,
        io: Option<&'a mut dyn BufferIo>,
    ) -> Self {
        Self {
            session,
            limits,
            io,
            held: false,
        }
    }
    async fn read(&mut self, address: u32, size: u32) -> Result<Vec<u8>> {
        if let Some(reader) = self
            .io
            .as_mut()
            .filter(|r| !self.held && r.admits(address, size))
        {
            return reader.read(self.session, address, size).await;
        }
        read_range(self.session, range(address, size)?, self.limits).await
    }
    async fn write(&mut self, address: u32, raw: &[u8]) -> Result<()> {
        write_range(self.session, Address(address), raw, self.limits).await
    }
    /// True when the caller's transport sent the bytes, false after CPU writes.
    async fn write_owned(&mut self, address: u32, raw: &[u8], capacity: u32) -> Result<bool> {
        if let Some(io) = self
            .io
            .as_mut()
            .filter(|io| io.admits_write(address, raw.len() as u32, capacity))
        {
            match io.write_owned(self.session, address, raw, capacity).await {
                Ok(true) => return Ok(true),
                Ok(false) => {}
                // The camera refused the upload, and the transport has put its
                // destination back: memory writes for the rest of this operation.
                Err(Error::DeviceStatus { .. })
                    if self.session.state() == crate::ff80::SessionState::Ready =>
                {
                    self.io = None;
                }
                Err(error) => return Err(error),
            }
        }
        self.write(address, raw).await?;
        Ok(false)
    }
    /// Reads small cells, sharing one read among cells that lie within one packet of
    /// each other. Reads only; the result follows the order of `cells` (address, size).
    async fn read_cells(&mut self, cells: &[(u32, u32)]) -> Result<Vec<Vec<u8>>> {
        let cap = u64::from(
            self.limits
                .read
                .get()
                .min(self.session.info().advertised_packet_bytes.get()),
        );
        let mut order: Vec<usize> = (0..cells.len()).collect();
        order.sort_by_key(|&i| cells[i].0);
        let mut out = vec![Vec::new(); cells.len()];
        let mut i = 0;
        while i < order.len() {
            let start = u64::from(cells[order[i]].0);
            let mut end = start + u64::from(cells[order[i]].1);
            let mut j = i + 1;
            while j < order.len() {
                let e = u64::from(cells[order[j]].0) + u64::from(cells[order[j]].1);
                if e.max(end) - start > cap {
                    break;
                }
                end = end.max(e);
                j += 1;
            }
            let raw = self
                .read(
                    u32::try_from(start).map_err(|_| Error::AddressOverflow)?,
                    u32::try_from(end - start).map_err(|_| Error::InvalidLength)?,
                )
                .await?;
            for &k in &order[i..j] {
                let at = (u64::from(cells[k].0) - start) as usize;
                out[k] = raw[at..at + cells[k].1 as usize].to_vec();
            }
            i = j;
        }
        Ok(out)
    }
    /// Verifies several cells with as few reads as `read_cells` needs.
    async fn check_cells(&mut self, cells: &[(u32, &[u8])]) -> Result<()> {
        let sizes: Vec<(u32, u32)> = cells
            .iter()
            .map(|(a, raw)| {
                Ok((
                    *a,
                    u32::try_from(raw.len()).map_err(|_| Error::InvalidLength)?,
                ))
            })
            .collect::<Result<_>>()?;
        let now = self.read_cells(&sizes).await?;
        require(
            now.iter().zip(cells).all(|(got, (_, raw))| got == raw),
            "Borrowed RAM changed",
        )
    }
    async fn word(&mut self, address: u32) -> Result<u32> {
        Ok(u32_at(&self.read(address, 4).await?, 0))
    }
    async fn put(&mut self, address: u32, value: u32) -> Result<()> {
        self.write(address, &value.to_le_bytes()).await
    }
    async fn check(&mut self, address: u32, raw: &[u8]) -> Result<()> {
        require(
            self.read(
                address,
                raw.len().try_into().map_err(|_| Error::InvalidLength)?,
            )
            .await?
                == raw,
            "Borrowed RAM changed",
        )
    }
}

/// Runs one operation with exclusive session ownership, including preparation
/// and cleanup. Timeouts retain outstanding buffers and fence the session.
pub async fn execute(
    session: &mut Session,
    limits: DebugMemoryLimits,
    capability: &FirmwareCard,
    io: Option<&mut dyn BufferIo>,
    request: Request,
) -> Result<Response> {
    execute_with_receipt(session, limits, capability, io, request)
        .await
        .map(|(response, _)| response)
}

/// `execute`, with counts and times of what it did.
pub async fn execute_with_receipt(
    session: &mut Session,
    limits: DebugMemoryLimits,
    capability: &FirmwareCard,
    io: Option<&mut dyn BufferIo>,
    request: Request,
) -> Result<(Response, Receipt)> {
    let began = Instant::now();
    validate_request(&request)?;
    let expected_read = match &request {
        Request::Read {
            expected_bytes: Some(n),
            ..
        } => Some(*n as usize),
        _ => None,
    };
    let mut receipt = Receipt::default();
    let io = io.map(|io| io as &mut dyn BufferIo);
    let mut host = Host::new(&mut *session, limits, io);
    let result = async {
        verify(&mut host, capability).await?;
        match &capability.mechanism {
            Mechanism::Mailbox {
                search_address,
                search_bytes,
                address_alias,
                build,
            } => {
                mailbox::execute(
                    host,
                    *search_address,
                    *search_bytes,
                    *address_alias,
                    *build,
                    request,
                )
                .await
            }
            Mechanism::StockSdk(profile) => {
                sdk::execute(host, profile, request, &mut receipt).await
            }
            // An installed provider is entered through the stock CMD callback;
            // no host backend drives it yet.
            Mechanism::Xp5Runtime(_) => Err(fail(
                "X-Processor 5 runtime-install card access is not yet executable",
            )),
        }
    }
    .await;
    // The known-size hint makes the SDK path stop at that size; the mailbox path reads
    // through EOF, so a file of another size is refused there.
    let result = result.and_then(|response| match (&response, expected_read) {
        (Response::Bytes(data), Some(n)) if data.len() != n => {
            Err(fail(format!("File has {} bytes, expected {n}", data.len())))
        }
        _ => Ok(response),
    });
    if result.is_err() {
        session.forget_proofs();
    }
    receipt.total_us = began.elapsed().as_micros() as u64;
    result.map(|response| (response, receipt))
}

fn digest(checks: &impl std::fmt::Debug) -> [u8; 32] {
    Sha256::digest(format!("{checks:?}")).into()
}

/// The camera is the capability's firmware and its stock code is unchanged: read once
/// per connection, and again after a failed operation.
async fn verify(host: &mut Host<'_>, capability: &FirmwareCard) -> Result<()> {
    capability.validate().map_err(fail)?;
    let proof = digest(capability);
    if host.session.proof(&proof) == Some(true) {
        return Ok(());
    }
    require(
        host.session
            .device_info(InfoSelector::Product)
            .await?
            .text
            .trim()
            == capability.product
            && host
                .session
                .device_info(InfoSelector::InternalVersion)
                .await?
                .text
                == capability.internal_version,
        "Card capability identifies another firmware",
    )?;
    let checks = capability
        .code_checks
        .iter()
        .map(|check| {
            super::checks::Sha256Check::from_hex(
                check
                    .address
                    .try_into()
                    .map_err(|_| Error::AddressOverflow)?,
                check.size.try_into().map_err(|_| Error::InvalidLength)?,
                &check.sha256,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    super::checks::verify_sha256(
        host.session,
        host.limits,
        &checks,
        host.io.as_mut().map(|io| &mut **io as &mut dyn BufferIo),
    )
    .await?;
    host.session.set_proof(proof, true);
    Ok(())
}

fn decode_entries(raw: &[u8]) -> Result<Vec<Entry>> {
    require(raw.len().is_multiple_of(24), "Malformed directory page")?;
    raw.as_chunks::<24>()
        .0
        .iter()
        .map(|row| {
            let n = row[4..]
                .iter()
                .position(|&v| v == 0)
                .ok_or_else(|| fail("Unterminated directory name"))?;
            let name = &row[4..4 + n];
            require(
                !name.is_empty()
                    && row[4 + n..].iter().all(|&v| v == 0)
                    && name
                        .iter()
                        .all(|b| b.is_ascii_graphic() && !b"\\/:".contains(b))
                    && name != b"."
                    && name != b"..",
                "Invalid directory entry",
            )?;
            Ok(Entry {
                name: String::from_utf8(name.to_vec())
                    .map_err(|_| fail("Invalid directory name"))?,
                bytes: u32_at(row, 0),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn card_paths_cannot_escape_to_another_drive_or_parent() {
        for p in [
            "B:\\X.BIN",
            "A:\\..\\X.BIN",
            "A:\\X\\.\\Y.BIN",
            "A:\\X\0.BIN",
            "A:\\X*.BIN",
        ] {
            assert!(path(p, false).is_err(), "{p}");
        }
        assert!(path("A:\\FUJIMOD\\REPORTS\\R*.TAR", true).is_ok());
    }
    #[test]
    fn directory_records_are_exact_and_have_safe_names() {
        let mut raw = vec![0; 24];
        raw[..4].copy_from_slice(&100u32.to_le_bytes());
        raw[4..9].copy_from_slice(b"X.BIN");
        assert_eq!(
            decode_entries(&raw).unwrap(),
            vec![Entry {
                name: "X.BIN".into(),
                bytes: 100
            }]
        );
        raw[23] = 1;
        assert!(decode_entries(&raw).is_err());
        assert!(decode_entries(&raw[..23]).is_err());
    }
}
