//! Existing code only: borrow a stock call request, allocate data RAM, and
//! wait for the stock SDK's own callbacks. No executable bytes are uploaded.
use super::*;
use crate::ff80::{SessionState, sequence::SequenceCommand};
use fujimod_catalog_card::StockSdk;
use std::collections::BTreeSet;

mod batch;
mod heap;
mod held;

const SENTINEL: u32 = 0x713ef11e;
const REQUEST_BYTES: u32 = 36;
const DATA_OFFSET: u32 = 512;
const DATA_RESERVATION: u32 = DATA_OFFSET + 32;
/// Bytes compared by the CPU where a bulk transfer begins, ends, or is in the middle.
const WINDOW: usize = 256;

/// The camera's card task writes the completion words while they are being read. A word
/// can then be part sentinel, part new (camera, 2026-12-22: status 0xf11e for 0).
fn half_written(word: u32) -> bool {
    let sentinel = SENTINEL.to_le_bytes();
    word != SENTINEL
        && word
            .to_le_bytes()
            .iter()
            .zip(sentinel)
            .any(|(a, b)| *a == b)
}

fn write(address: u32, bytes: Vec<u8>) -> SequenceCommand {
    SequenceCommand::Write {
        address: Address(address),
        bytes,
    }
}
fn read(address: u32, size: u32, expected: Option<Vec<u8>>) -> Result<SequenceCommand> {
    Ok(SequenceCommand::Read {
        range: range(address, size)?,
        expected,
    })
}

pub(super) struct Sdk<'a, 'p> {
    pub(super) host: Host<'a>,
    p: &'p StockSdk,
    slot: u32,
    table: u32,
    originals: Vec<(u32, Vec<u8>)>,
    /// The pool block: paths, directory commands, and file bytes up to its size.
    base: Option<u32>,
    pool: u32,
    /// The large block from the stock heap, once an operation needed it.
    block: Option<u32>,
    heap_tried: bool,
    /// File bytes per stock call: the pool block's, or the large block's.
    chunk: u32,
    handle: Option<u32>,
    active: Option<(String, u32)>,
    position: Option<u32>,
    pending: bool,
    cursor: bool,
    /// The query output cell as it was when the slot was borrowed.
    outputs: Vec<u8>,
    /// What the request area holds: the original, or the last request the dispatcher took.
    request: Vec<u8>,
    pub(super) receipt: Receipt,
}
impl Sdk<'_, '_> {
    fn base(&self) -> Result<u32> {
        self.base.ok_or_else(|| fail("No allocated card buffer"))
    }
    fn buffer(&self) -> Result<u32> {
        Ok(match self.block {
            Some(block) => (block + 31) & !31,
            None => (self.base()? + DATA_OFFSET + 31) & !31,
        })
    }

    async fn read_buffer(&mut self, address: u32, size: u32) -> Result<Vec<u8>> {
        // Borrowing E1's publication pair costs eight control exchanges. A
        // small CPU read is cheaper and also avoids padding a tiny transfer.
        let cpu = self
            .host
            .limits
            .read
            .get()
            .min(self.host.session.info().advertised_packet_bytes.get());
        if size <= cpu.saturating_mul(8) {
            return self.host.read(address, size).await;
        }
        let Some(source) = self.p.bulk_source else {
            return self.host.read(address, size).await;
        };
        let padded = size.checked_add(31).ok_or(Error::AddressOverflow)? & !31;
        require(
            address.is_multiple_of(32) && padded <= self.chunk,
            "Invalid owned E1 range",
        )?;
        let original = self.host.read(source, 8).await?;
        let control = self.host.read(address, size.min(WINDOW as u32)).await?;
        let selected = words(&[address, padded]);
        self.host.write(source, &selected).await?;
        self.host.check(source, &selected).await?;
        let result = self.read_published(padded).await;
        if self.host.session.state() == SessionState::Ready {
            self.host.check(source, &selected).await?;
            self.host.write(source, &original).await?;
            self.host.check(source, &original).await?;
        }
        let mut raw = result?;
        raw.truncate(size as usize);
        // The tail shows that the whole block had left the CPU caches when E1 fetched it.
        let tail = size.saturating_sub(WINDOW as u32);
        let last = self.host.read(address + tail, size - tail).await?;
        require(
            raw.starts_with(&control) && raw.ends_with(&last),
            "E1 file bytes differ from the CPU control read",
        )?;
        Ok(raw)
    }

    /// E1 from the published source, in transfers the session accepts.
    async fn read_published(&mut self, padded: u32) -> Result<Vec<u8>> {
        let most = self.host.session.max_reply_bytes().get();
        let began = Instant::now();
        let mut raw = Vec::with_capacity(padded as usize);
        while (raw.len() as u32) < padded {
            let offset = raw.len() as u32;
            let n = NonZeroU32::new(most.min(padded - offset)).ok_or(Error::InvalidLength)?;
            raw.extend(self.host.session.read_data(offset, n).await?);
            self.receipt.e1_transfers += 1;
        }
        self.receipt.e1_us += began.elapsed().as_micros() as u64;
        Ok(raw)
    }

    /// Fill the buffer for the device, which reads it from RAM, not from the CPU caches.
    async fn write_buffer(&mut self, address: u32, raw: &[u8]) -> Result<()> {
        let length = u32::try_from(raw.len()).map_err(|_| Error::InvalidLength)?;
        let admitted = self
            .host
            .io
            .as_ref()
            .is_some_and(|io| io.admits_write(address, length, self.chunk));
        if admitted {
            // Discard dirty cached aliases before DMA. Afterward no CPU access
            // touches the payload until the existing post-transfer sync.
            self.call(self.p.cache, &[]).await?;
        }
        let began = Instant::now();
        let uploaded = self.host.write_owned(address, raw, self.chunk).await?;
        self.receipt.upload_us += began.elapsed().as_micros() as u64;
        self.call(self.p.cache, &[]).await?;
        if !uploaded {
            self.receipt.cpu_written += u64::from(length);
            if !admitted {
                return Ok(());
            }
        } else {
            self.receipt.uploaded += u64::from(length);
        }
        // The upload as the CPU sees it after the sync, before the card gets it. The
        // X-T4's stock driver copies the first and last packet of a 64 KiB piece with
        // the CPU and lets DMA place the rest, so the middle window lies inside a piece.
        let last = raw.len().saturating_sub(WINDOW);
        let middle = (raw.len() / 2 / 65536 * 65536 + 2048).min(last);
        for at in BTreeSet::from([0, middle, last]) {
            let expected = &raw[at..raw.len().min(at + WINDOW)];
            require(
                self.host
                    .read(address + at as u32, expected.len() as u32)
                    .await?
                    == expected,
                "Uploaded file bytes differ from the CPU control read",
            )?;
        }
        Ok(())
    }

    async fn allocate(&mut self) -> Result<()> {
        let before = vec![
            write(self.p.error, words(&[SENTINEL])),
            write(self.p.query_output, vec![0; 8]),
        ];
        let arguments = [
            self.pool,
            self.p.chunk_bytes + DATA_RESERVATION,
            self.p.query_output,
            0,
        ];
        let result = self
            .call_with(
                self.p.allocate,
                &arguments,
                before,
                Some((self.p.query_output, 8)),
            )
            .await?;
        let base = u32_at(&result, 0);
        require(
            self.host.word(self.p.error).await? == SENTINEL,
            "RAM allocation failed",
        )?;
        // The stock allocator handed this block out, so cleanup gives it back even when it lies outside the located
        // pool and is never used: otherwise every refused attempt holds one more block until the camera restarts.
        if base != 0 {
            self.base = Some(base);
        }
        require(
            base >= self.p.pool_begin + 4
                && u64::from(base) + u64::from(self.p.chunk_bytes) + u64::from(DATA_RESERVATION)
                    <= u64::from(self.p.pool_begin) + u64::from(self.p.pool_bytes)
                && base.is_multiple_of(4),
            "Allocation outside the located RAM pool",
        )?;
        Ok(())
    }
    async fn io(&mut self, target: u32, args: &[u32], value_required: bool) -> Result<(u32, u32)> {
        self.io_after(Vec::new(), target, args, value_required)
            .await
    }
    /// One file call, with `before` written ahead of it in the same sequence.
    async fn io_after(
        &mut self,
        before: Vec<SequenceCommand>,
        target: u32,
        args: &[u32],
        value_required: bool,
    ) -> Result<(u32, u32)> {
        let mut arguments = vec![self.p.completion];
        arguments.extend(args);
        let began = Instant::now();
        let result = self.run(before, target, &arguments, value_required).await;
        self.receipt.file_us += began.elapsed().as_micros() as u64;
        result
    }
    /// The path argument of a stock call, in the pool block.
    fn path(&self, path: &str) -> Result<SequenceCommand> {
        Ok(write(self.base()?, [path.as_bytes(), b"\0"].concat()))
    }
    /// Open a file with nothing else open; the stock status when the camera refuses it.
    async fn try_open(&mut self, path: &str, mode: u32) -> Result<Option<u32>> {
        let name = self.path(path)?;
        let (status, handle) = self
            .io_after(vec![name], self.p.open, &[self.base()?, mode], true)
            .await?;
        if status != 0 {
            return Ok(Some(status));
        }
        require(
            handle > 0 && handle <= 0x0fffffff,
            "Invalid SD0 file handle",
        )?;
        self.handle = Some(handle);
        self.active = Some((path.to_owned(), mode));
        self.position = if mode == 2 { None } else { Some(0) };
        Ok(None)
    }
    async fn open(&mut self, path: &str, mode: u32) -> Result<()> {
        if self
            .active
            .as_ref()
            .is_some_and(|(p, m)| p == path && *m == mode)
            && self.handle.is_some()
        {
            return Ok(());
        }
        self.close().await?;
        match self.try_open(path, mode).await? {
            Some(status) => Err(fail(format!("Card open failed: {status:#x} ({path})"))),
            None => Ok(()),
        }
    }
    async fn seek(&mut self, offset: u32) -> Result<()> {
        if self.position == Some(offset) {
            return Ok(());
        }
        let (status, _) = self
            .io(
                self.p.seek,
                &[self.handle.expect("opened"), offset, 0, 0],
                false,
            )
            .await?;
        require(status == 0, "SDK seek failed")?;
        self.position = Some(offset);
        Ok(())
    }
    pub(super) fn idle(&self) -> bool {
        !self.pending && !self.cursor
    }

    pub(super) async fn close(&mut self) -> Result<()> {
        if let Some(handle) = self.handle {
            let (status, _) = self.io(self.p.close, &[handle, 0], false).await?;
            require(status == 0, &format!("Card close failed: {status:#x}"))?;
            self.handle = None;
            self.active = None;
            self.position = None;
        }
        Ok(())
    }
    async fn scan(&mut self, pattern: &str, directories: bool) -> Result<Vec<DirectoryEntry>> {
        let began = Instant::now();
        let entries = self.scan_all(pattern, directories).await;
        self.receipt.scan_us += began.elapsed().as_micros() as u64;
        entries
    }
    async fn scan_all(&mut self, pattern: &str, directories: bool) -> Result<Vec<DirectoryEntry>> {
        self.close().await?;
        require(
            !self.cursor && self.handle.is_none(),
            "SDK directory cursor already held",
        )?;
        let (folder, pattern) = pattern.rsplit_once('\\').ok_or(Error::InvalidToken)?;
        require(
            folder.len() < 32 && pattern.len() <= 12,
            "SDK directory pattern too long",
        )?;
        let base = self.base()?;
        let mut payload = vec![0; 60];
        payload[..8].copy_from_slice(&words(&[self.p.completion, base + 256]));
        payload[8..8 + folder.len()].copy_from_slice(folder.as_bytes());
        payload[40..40 + pattern.len()].copy_from_slice(pattern.as_bytes());
        payload[56..60].copy_from_slice(&0u32.to_le_bytes());
        let mut entries = Vec::new();
        let mut code = if directories {
            self.p.directory_first_code
        } else {
            self.p.list_first_code
        };
        let mut size = 60;
        // The receiver task id is fixed while the card SDK runs, so read it once per scan.
        let receiver = self.host.read(self.p.receiver_cell, 1).await?[0];
        require(receiver != 0, "SDK task is unavailable")?;
        let mut refused = None;
        self.cursor = true;
        loop {
            // Persistent command and payload survive the asynchronous workers. One
            // write refreshes the payload at +64 and the command at +128 (the four
            // bytes between are zero); the first command reads 60 payload bytes and
            // later ones only the first 8.
            let command = words(&[u32::from(code) | u32::from(receiver) << 24, size, base + 64]);
            let mut block = payload.clone();
            block.extend_from_slice(&[0; 4]);
            block.extend_from_slice(&command);
            let (status, _) = self
                .run(
                    vec![write(base + 64, block)],
                    self.p.send,
                    &[base + 128],
                    false,
                )
                .await?;
            if status != 0 {
                require(
                    status == self.p.end_of_directory_status,
                    &format!("Directory scan failed: {status:#x}"),
                )?;
                self.cursor = false;
                return refused.map_or(Ok(entries), Err);
            }
            let raw = self
                .host
                .read(base + 256, self.p.directory_context_bytes)
                .await?;
            // One entry this cannot name must not stop the scan: only its end closes the
            // stock cursor, and an open one keeps the pool block until a restart.
            match directory_entry(&raw, self.p, directories) {
                Ok(entry) => entries.extend(entry),
                Err(error) => {
                    refused.get_or_insert(error);
                }
            }
            code = if directories {
                self.p.directory_next_code
            } else {
                self.p.list_next_code
            };
            size = 8;
            require(entries.len() < 1_000_000, "Directory scan limit exceeded")?;
        }
    }
    pub(super) async fn transfer(&mut self, request: Request) -> Result<Response> {
        match request {
            Request::List { pattern } => Ok(Response::Entries(
                self.scan(&pattern, false)
                    .await?
                    .into_iter()
                    .map(|e| Entry {
                        name: e.name,
                        bytes: e.bytes,
                    })
                    .collect(),
            )),
            Request::ReadDirectory { path } => {
                let pattern = format!("{}\\*.*", path.trim_end_matches('\\'));
                let mut entries = self.scan(&pattern, false).await?;
                entries.extend(self.scan(&pattern, true).await?);
                Ok(Response::Directory(entries))
            }
            Request::Shrink { path, size } => {
                self.open(&path, 2).await?;
                let (status, _) = self
                    .io(
                        self.p.close,
                        &[self.handle.expect("opened"), size, 0],
                        false,
                    )
                    .await?;
                require(status == 0, "SDK truncate failed")?;
                self.handle = None;
                self.active = None;
                self.position = None;
                Ok(Response::Done)
            }
            Request::Create { path } => {
                self.close().await?;
                self.open(&path, 1).await?;
                self.close().await?;
                Ok(Response::Done)
            }
            Request::ReadAt { path, offset, size } => {
                if size == 0 {
                    return Ok(Response::Bytes(Vec::new()));
                }
                self.open(&path, 0).await?;
                self.seek(offset).await?;
                self.make_room(u64::from(size), 0).await?;
                let mut data = Vec::with_capacity(size as usize);
                while data.len() < size as usize {
                    let count = self.chunk.min(size - data.len() as u32);
                    let buffer = self.buffer()?;
                    let (status, n) = self
                        .io(
                            self.p.read,
                            &[self.handle.expect("opened"), count, buffer],
                            true,
                        )
                        .await?;
                    require(status == 0 && n <= count, "SDK ranged read failed")?;
                    if n > 0 {
                        self.call(self.p.cache, &[]).await?;
                        data.extend(self.read_buffer(buffer, n).await?);
                    }
                    self.position = self.position.and_then(|p| p.checked_add(n));
                    if n < count {
                        break;
                    }
                }
                Ok(Response::Bytes(data))
            }
            Request::WriteAt { path, offset, data } => {
                self.open(&path, 2).await?;
                self.seek(offset).await?;
                self.make_room(data.len() as u64, 0).await?;
                for raw in data.chunks(self.chunk as usize) {
                    let buffer = self.buffer()?;
                    self.write_buffer(buffer, raw).await?;
                    let (status, n) = self
                        .io(
                            self.p.write,
                            &[self.handle.expect("opened"), raw.len() as u32, buffer],
                            true,
                        )
                        .await?;
                    require(
                        status == 0 && n as usize == raw.len(),
                        "SDK ranged write failed",
                    )?;
                    self.position = self.position.and_then(|p| p.checked_add(n));
                }
                Ok(Response::Done)
            }
            Request::Delete { path } => {
                if !self.scan(&path, false).await?.is_empty() {
                    let name = self.path(&path)?;
                    let (status, _) = self
                        .io_after(vec![name], self.p.unlink, &[self.base()?], false)
                        .await?;
                    require(status == 0, &format!("Card unlink failed: {status:#x}"))?;
                }
                require(
                    self.scan(&path, false).await?.is_empty(),
                    "Deleted card file remains visible",
                )?;
                Ok(Response::Done)
            }
            Request::Read {
                path,
                max_bytes,
                expected_bytes,
            } => match self.read_file(&path, max_bytes, expected_bytes).await? {
                Some(data) => Ok(Response::Bytes(data)),
                None => Err(fail("File exceeds requested limit")),
            },
            Request::Write { path, data } => {
                self.write_file(&path, &data).await?;
                Ok(Response::Done)
            }
            Request::ReadMany { files } => Ok(Response::Files(self.read_many(&files).await?)),
            Request::WriteMany { files } => {
                self.write_many(&files).await?;
                Ok(Response::Done)
            }
            Request::DeleteMany { paths } => self.delete_many(&paths).await,
        }
    }
    /// A whole file, or nothing when it is larger than `max_bytes`.
    async fn read_file(
        &mut self,
        path: &str,
        max_bytes: u32,
        expected_bytes: Option<u32>,
    ) -> Result<Option<Vec<u8>>> {
        self.close().await?;
        self.open(path, 0).await?;
        self.make_room(u64::from(expected_bytes.unwrap_or(0)), 0)
            .await?;
        let mut data = Vec::new();
        // The X-T4 2.12 stock read returns a nonzero status, not a zero count, when it is called at the end
        // of a file: after its last full chunk, or at once for an empty file (emulator, 2026-12-02). A refused
        // read is therefore accepted as the end only if the directory entry confirms the size read.
        let mut boundary_error = None;
        loop {
            let size = match expected_bytes {
                // Known size: ask for exactly what is missing; no probe past the end.
                Some(expected) => self.chunk.min(expected - data.len() as u32),
                None => self.chunk.min(
                    max_bytes
                        .saturating_sub(data.len() as u32)
                        .saturating_add(1),
                ),
            };
            let buffer = self.buffer()?;
            let (status, n) = self
                .io(
                    self.p.read,
                    &[self.handle.expect("opened"), size, buffer],
                    true,
                )
                .await?;
            if expected_bytes.is_none() && status != 0 {
                boundary_error = Some(status);
                break;
            }
            require(
                status == 0 && n <= size,
                &format!(
                    "SDK read failed or returned an invalid count (status {status:#x}, \
                     {n} of {size} bytes at {})",
                    data.len()
                ),
            )?;
            if data.len() as u64 + u64::from(n) > u64::from(max_bytes) {
                self.close().await?;
                return Ok(None);
            }
            if n > 0 {
                self.call(self.p.cache, &[]).await?;
                data.extend(self.read_buffer(buffer, n).await?);
            }
            if let Some(expected) = expected_bytes {
                require(
                    n == size,
                    &format!(
                        "File is shorter than the expected {expected} bytes ({} read)",
                        data.len()
                    ),
                )?;
                if data.len() as u32 == expected {
                    break;
                }
            } else if n < size {
                break;
            } else {
                // The file goes on, for all we know up to the limit.
                self.make_room(u64::from(max_bytes) - data.len() as u64, 0)
                    .await?;
            }
        }
        self.close().await?;
        if let Some(status) = boundary_error {
            let entries = self.scan(path, false).await?;
            require(
                entries.len() == 1 && entries[0].bytes as usize == data.len(),
                &format!(
                    "SDK read failed or returned an invalid count (status {status:#x} at {})",
                    data.len()
                ),
            )?;
        }
        Ok(Some(data))
    }

    /// Create or replace a whole file. Its first bytes are in the camera, and checked,
    /// before a file of that name is touched.
    async fn write_file(&mut self, path: &str, data: &[u8]) -> Result<()> {
        self.close().await?;
        self.make_room(data.len() as u64, 0).await?;
        for raw in data.chunks(self.chunk as usize) {
            let buffer = self.buffer()?;
            self.write_buffer(buffer, raw).await?;
            self.open(path, 1).await?;
            let (status, n) = self
                .io(
                    self.p.write,
                    &[self.handle.expect("opened"), raw.len() as u32, buffer],
                    true,
                )
                .await?;
            require(
                status == 0 && n as usize == raw.len(),
                "SDK short/error write",
            )?;
        }
        self.open(path, 1).await?;
        self.close().await
    }

    pub(super) async fn cleanup(&mut self) -> Result<()> {
        let result = self.give_back().await;
        if result.is_err() && self.host.session.state() == SessionState::Ready {
            // Whatever went wrong, the firmware gets its query slot back.
            self.release().await?;
        }
        result
    }
    async fn give_back(&mut self) -> Result<()> {
        if self.host.session.state() == SessionState::Ready && !self.idle() {
            // The buffer stays with an uncertain call; the query slot need not, nor the
            // heap block when only a directory scan was cut short.
            if !self.pending {
                self.free_block().await?;
            }
            self.release().await?;
        }
        require(
            self.host.session.state() == SessionState::Ready && !self.pending && !self.cursor,
            "Uncertain card operation; retain RAM",
        )?;
        let closed = self.close().await;
        if closed.is_err() {
            if self.host.session.state() != SessionState::Ready || self.pending {
                return closed;
            }
            // The close came back and was refused, so no transfer is under way: report
            // it, but give everything else back first.
            self.handle = None;
            self.active = None;
            self.position = None;
        }
        self.free_block().await?;
        if let Some(base) = self.base {
            self.host.put(self.p.error, SENTINEL).await?;
            self.call(self.p.release, &[self.pool, base]).await?;
            require(
                self.host.word(self.p.error).await? == SENTINEL,
                "RAM pool release failed",
            )?;
            self.base = None;
        }
        self.release().await?;
        for (address, raw) in &self.originals {
            self.host.write(*address, raw).await?;
        }
        // Verify after all writes; cells close together are read back together.
        let cells: Vec<(u32, &[u8])> = self.originals.iter().map(|(a, r)| (*a, &r[..])).collect();
        self.host.check_cells(&cells).await?;
        require(
            self.host.word(self.p.callback_table_pointer).await? == self.table,
            "Service table pointer changed",
        )?;
        require(
            format!(
                "{:x}",
                Sha256::digest(self.host.read(self.table, self.p.table_bytes).await?)
            ) == self.p.table_sha256,
            "Service callbacks were not restored",
        )?;
        closed
    }
}

/// One record of the stock directory scan, or nothing for a volume label and for a folder
/// that the file scan reports.
fn directory_entry(raw: &[u8], p: &StockSdk, directories: bool) -> Result<Option<DirectoryEntry>> {
    let attributes = raw[p.directory_attribute_offset as usize];
    if attributes & 8 != 0 || !directories && attributes & 0x10 != 0 {
        return Ok(None);
    }
    let mut end = raw[..48].iter().position(|&v| v == 0).unwrap_or(48);
    // The folder scan reports a subfolder as its full path with a trailing backslash ("A:\\FFDB\\")
    // and attribute byte 0 (emulator, X-T4 2.12, 2026-12-03).
    let slash_dir = directories && end > 0 && raw[end - 1] == b'\\';
    if slash_dir {
        end -= 1;
    }
    let tail = raw[..end]
        .rsplit(|&v| v == b'\\' || v == b':')
        .next()
        .unwrap_or(&[]);
    let mut name = Vec::new();
    let dotted = tail.contains(&b'.');
    for (i, &byte) in tail.iter().enumerate() {
        if !dotted && i == 8 {
            name.push(b'.')
        }
        if byte != b' ' {
            name.push(byte)
        }
    }
    if name.last() == Some(&b'.') {
        name.pop();
    }
    require(
        !name.is_empty()
            && name.len() <= 12
            && name
                .iter()
                .all(|b| b.is_ascii_graphic() && !b"\\/:".contains(b)),
        "Invalid SDK directory name",
    )?;
    let bytes = directory_size(
        raw,
        p.directory_size_offset as usize,
        p.directory_size_bytes,
    )?;
    Ok(Some(DirectoryEntry {
        directory: slash_dir || attributes & 0x10 != 0,
        read_only: attributes & 1 != 0,
        name: String::from_utf8(name).map_err(|_| Error::InvalidToken)?,
        bytes,
    }))
}

pub(super) async fn prepare<'a, 'p>(mut host: Host<'a>, p: &'p StockSdk) -> Result<Sdk<'a, 'p>> {
    require(
        p.chunk_bytes > 0
            && p.chunk_bytes <= 1024 * 1024
            && p.pool_bytes >= p.chunk_bytes + DATA_RESERVATION
            && p.table_bytes >= p.callback_offset + 4,
        "Invalid stock SDK geometry",
    )?;
    require(
        p.directory_context_bytes >= 48
            && p.directory_context_bytes <= 256
            && p.directory_attribute_offset < p.directory_context_bytes
            && matches!(p.directory_size_bytes, 4 | 8)
            && u64::from(p.directory_size_offset) + u64::from(p.directory_size_bytes)
                <= u64::from(p.directory_context_bytes),
        "Invalid directory layout",
    )?;
    // Reads only: one pass over every small cell, sharing a read where cells are close.
    let mut cells = host
        .read_cells(&[
            (p.ui_address, 4),
            (p.sdk_table_cell, 4),
            (p.drive_map, 4),
            (p.callback_table_pointer, 4),
            (p.request, REQUEST_BYTES),
            (p.status, 4),
            (p.value, 4),
            (p.error, 4),
            (p.pool_id, 4),
        ])
        .await?
        .into_iter();
    let mut next = || cells.next().expect("one result per cell");
    let ui = u32_at(&next(), 0);
    let sdk_table_cell = u32_at(&next(), 0);
    let drive_map = u32_at(&next(), 0);
    let table = u32_at(&next(), 0);
    let mut originals: Vec<(u32, Vec<u8>)> = [p.request, p.status, p.value, p.error]
        .into_iter()
        .map(|address| (address, next()))
        .collect();
    let pool = u32_at(&next(), 0);
    require(
        matches!(p.ui_mode_bytes, 1 | 2 | 4) && ui & p.ui_mode_mask() == p.normal_ui,
        "Card access requires normal REC",
    )?;
    require(
        sdk_table_cell == p.sdk_table && drive_map == 0,
        "SD0 SDK unavailable",
    )?;
    require(table.is_multiple_of(4), "Service callback table differs")?;
    let slot = table
        .checked_add(p.callback_offset)
        .ok_or(Error::AddressOverflow)?;
    let mut table_raw = host.read(table, p.table_bytes).await?;
    if held::recover_slot(&mut host, p, slot, &mut table_raw, &originals[0].1).await? {
        for (address, raw) in &mut originals {
            *raw = host.read(*address, raw.len() as u32).await?;
        }
    }
    require(
        format!("{:x}", Sha256::digest(&table_raw)) == p.table_sha256,
        "Service callback table differs",
    )?;
    require(
        table_bytes_word(&table_raw, p.callback_offset)? == p.stock_callback,
        "Query callback differs",
    )?;
    require(
        u32_at(&originals[0].1, 0) == 0 && u32_at(&originals[0].1, 32) == 0,
        "Stock dispatcher has outstanding callbacks",
    )?;
    require(pool > 0 && pool < 0x8000, "Stock pool unavailable")?;
    let request = originals[0].1.clone();
    let mut sdk = Sdk {
        host,
        p,
        slot,
        table,
        originals,
        base: None,
        pool,
        block: None,
        heap_tried: false,
        chunk: p.chunk_bytes,
        handle: None,
        active: None,
        position: None,
        pending: false,
        cursor: false,
        outputs: Vec::new(),
        request,
        receipt: Receipt::default(),
    };
    let ready = match sdk.hold().await {
        Ok(()) => sdk.allocate().await,
        refused => refused,
    };
    if let Err(error) = ready {
        return match sdk.cleanup().await {
            Ok(()) => Err(error),
            Err(cleanup) => {
                sdk.host.session.invalidate_completion();
                Err(fail(format!("{error}; cleanup: {cleanup}")))
            }
        };
    }
    Ok(sdk)
}

pub(super) async fn execute(
    host: Host<'_>,
    p: &StockSdk,
    request: Request,
    receipt: &mut Receipt,
) -> Result<Response> {
    let mut sdk = prepare(host, p).await?;
    let result = sdk.transfer(request).await;
    sdk.receipt.buffer_bytes = sdk.chunk;
    let cleanup = sdk.cleanup().await;
    *receipt = sdk.receipt.clone();
    match (result, cleanup) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) => Err(error),
        (result, Err(cleanup)) => Err(fail(format!(
            "{}; cleanup: {cleanup}",
            result
                .err()
                .map(|e| e.to_string())
                .unwrap_or_else(|| "Card transfer completed".into())
        ))),
    }
}

fn table_bytes_word(raw: &[u8], offset: u32) -> Result<u32> {
    // the slot must lie inside the hashed table bytes (a profile with it outside would otherwise panic here)
    require(
        (offset as usize)
            .checked_add(4)
            .is_some_and(|end| end <= raw.len()),
        "Query callback outside the hashed table",
    )?;
    Ok(u32_at(raw, offset as usize))
}

fn directory_size(raw: &[u8], offset: usize, width: u32) -> Result<u32> {
    require(matches!(width, 4 | 8), "Invalid directory size width")?;
    require(
        offset
            .checked_add(width as usize)
            .is_some_and(|end| end <= raw.len()),
        "Truncated directory size field",
    )?;
    if width == 8 {
        require(
            u32_at(raw, offset + 4) == 0,
            "Directory file size exceeds 32 bits",
        )?;
    }
    Ok(u32_at(raw, offset))
}

#[cfg(test)]
mod directory_size_tests {
    use super::directory_size;

    #[test]
    fn allocation_word_is_not_part_of_a_four_byte_size() {
        let raw = [42, 0, 0, 0, 0, 16, 0, 0];
        assert_eq!(directory_size(&raw, 0, 4).unwrap(), 42);
        assert!(directory_size(&raw, 0, 8).is_err());
        assert_eq!(directory_size(&raw[..4], 0, 4).unwrap(), 42);
    }

    #[test]
    fn eight_byte_sizes_and_bounds_remain_checked() {
        assert_eq!(
            directory_size(&[42, 0, 0, 0, 0, 0, 0, 0], 0, 8).unwrap(),
            42
        );
        assert!(directory_size(&[0; 4], 0, 8).is_err());
        assert!(directory_size(&[0; 8], 0, 3).is_err());
        assert!(directory_size(&[0; 8], usize::MAX, 4).is_err());
    }
}
