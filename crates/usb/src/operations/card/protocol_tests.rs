use super::*;
use crate::{
    ff80::{SessionState, framing::RequestKind},
    testing::{Peer, peer_session},
};
use fujimod_catalog_card::{CmdCallback, CodeCheck, StockHeap, StockSdk, WordValue, Xp5Runtime};
use futures_lite::future::block_on;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

const TABLE: u32 = 0x2000;
const SLOT: u32 = TABLE + 12;
const REQUEST: u32 = 0x3000;
const OUTPUT: u32 = 0x4000;
const STATUS: u32 = 0x5000;
const VALUE: u32 = 0x5100;
const ERROR: u32 = 0x5200;
const BASE: u32 = 0x10004;
const HEAP_TOP: u32 = 0x6500;
const HEAP: u32 = 0x100000;
const UPLOAD: u32 = 0x6600;
/// Stock allocator routines: the model knows them by address, their code reads as zeros.
const MALLOC: u32 = 0x9200;
const FREE: u32 = 0x9300;
/// The buffer the card operations take from a 64 KiB heap.
const LARGE: usize = 32768;
/// An installed X-Processor 5 runtime: a 64 KiB arena at 0x200000, the stock
/// callback slot (a pointer cell in RAM) and the stock routines the provider
/// borrows, which one code check pins below the arena.
const RUNTIME_ARENA: u32 = 0x200000;
const RUNTIME_ARENA_BYTES: u32 = 0x10000;
const CALLBACK_SLOT: u32 = 0x60000;
const STOCK_CALLBACK: u64 = 0x80010;
const DATA_CACHE_CLEAN: u64 = 0x80040;
const INSTRUCTION_CACHE_SYNC: u64 = 0x800c0;

#[derive(Default)]
struct Camera {
    memory: BTreeMap<u32, u8>,
    files: BTreeMap<String, Vec<u8>>,
    reply: Vec<u8>,
    opened: Option<(String, usize)>,
    allocated: bool,
    /// Where the next allocation lands; `None` is the located pool's `BASE`.
    stray: Option<u32>,
    allocated_base: u32,
    scan: Vec<(String, Vec<u8>, u8)>,
    allocations: usize,
    failure: Option<&'static str>,
    mutations: usize,
    cache_calls: usize,
    reject_update: bool,
    mailbox_operations: Vec<u32>,
    /// Bytes a WriteData envelope announced for the next bulk-out transfer.
    data_out: Option<usize>,
    upload_at: u32,
    heap_block: Option<u32>,
    exchanges: usize,
    /// The X-T4 answers a read at the end of a file with an error, not with zero bytes.
    eof_error: bool,
    /// The stock heap with another task at work in it, instead of the plain model.
    busy_heap: Option<BusyHeap>,
    /// Completions seen half written; counts them.
    half_written: Option<usize>,
    /// Words the camera writes right after they are read.
    after_read: Vec<(u32, u32)>,
}
/// The stock allocator's bookkeeping (dlmalloc as in newlib): size words, previous-size
/// words, merging, splitting, trimming. A header inside a merged chunk stays behind, as
/// in the camera. Another task allocates and frees whenever the Mac sends something.
struct BusyHeap {
    chunks: Vec<(u32, u32, bool)>,
    top: u32,
    end: u32,
    seed: u64,
    theirs: Vec<u32>,
    ours: Option<u32>,
    quiet: bool,
}
impl BusyHeap {
    fn new(camera: &mut Camera, seed: u64) -> Self {
        let mut heap = Self {
            chunks: vec![],
            top: HEAP,
            end: HEAP + 0x1000,
            seed,
            theirs: vec![],
            ours: None,
            quiet: false,
        };
        heap.set_top(camera, HEAP);
        for bytes in [600, 40, 200] {
            heap.malloc(camera, bytes);
        }
        heap
    }
    fn random(&mut self, below: u64) -> u64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        self.seed % below
    }
    fn set_top(&mut self, camera: &mut Camera, at: u32) {
        self.top = at;
        camera.put(HEAP_TOP, at);
        camera.put(at + 4, (self.end - at) | 1);
    }
    fn malloc(&mut self, camera: &mut Camera, bytes: u32) -> u32 {
        let size = ((bytes + 11) & !7).max(16);
        if let Some(i) = self.chunks.iter().position(|c| !c.2 && c.1 >= size) {
            let (at, whole, _) = self.chunks[i];
            if whole - size >= 16 {
                self.chunks[i] = (at, size, true);
                self.chunks.insert(i + 1, (at + size, whole - size, false));
                camera.put(at + 4, size | 1);
                camera.put(at + size + 4, (whole - size) | 1);
                camera.put(at + whole, whole - size);
            } else {
                self.chunks[i].2 = true;
                let next = camera.word(at + whole + 4);
                camera.put(at + whole + 4, next | 1);
            }
            return at + 8;
        }
        let at = self.top;
        if self.end - at < size + 16 {
            self.end = (at + size + 16).next_multiple_of(0x1000);
        }
        self.chunks.push((at, size, true));
        camera.put(at + 4, size | 1);
        self.set_top(camera, at + size);
        at + 8
    }
    fn free(&mut self, camera: &mut Camera, block: u32) {
        let i = self
            .chunks
            .iter()
            .position(|c| c.0 + 8 == block && c.2)
            .expect("free of a block that is not one");
        let (mut at, mut size, _) = self.chunks.remove(i);
        let mut i = i;
        if i > 0 && !self.chunks[i - 1].2 {
            i -= 1;
            let (before, more, _) = self.chunks.remove(i);
            (at, size) = (before, size + more);
        }
        if at + size == self.top {
            if self.end - at >= 0x2000 {
                self.end = (at + 16).next_multiple_of(0x1000);
            }
            self.set_top(camera, at);
            return;
        }
        if !self.chunks[i].2 {
            size += self.chunks.remove(i).1;
        }
        self.chunks.insert(i, (at, size, false));
        camera.put(at + 4, size | 1);
        camera.put(at + size, size);
        let next = camera.word(at + size + 4);
        camera.put(at + size + 4, next & !1);
    }
    fn others(&mut self, camera: &mut Camera) {
        if self.quiet || self.random(3) != 0 {
            return;
        }
        if self.theirs.len() < 4 && self.random(2) == 0 {
            let bytes = [328, 328, 20, 60, 900][self.random(5) as usize];
            let block = self.malloc(camera, bytes);
            self.theirs.push(block);
        } else if !self.theirs.is_empty() {
            let i = self.random(self.theirs.len() as u64) as usize;
            let block = self.theirs.swap_remove(i);
            self.free(camera, block);
        }
    }
}
impl Camera {
    fn with_heap<T>(&mut self, work: impl FnOnce(&mut BusyHeap, &mut Self) -> T) -> Option<T> {
        let mut heap = self.busy_heap.take()?;
        let out = work(&mut heap, self);
        self.busy_heap = Some(heap);
        Some(out)
    }
    fn read(&self, a: u32, n: usize) -> Vec<u8> {
        (0..n)
            .map(|i| *self.memory.get(&(a + i as u32)).unwrap_or(&0))
            .collect()
    }
    fn write(&mut self, a: u32, b: &[u8]) {
        for (i, &v) in b.iter().enumerate() {
            self.memory.insert(a + i as u32, v);
        }
    }
    fn word(&self, a: u32) -> u32 {
        u32_at(&self.read(a, 4), 0)
    }
    fn put(&mut self, a: u32, v: u32) {
        self.write(a, &v.to_le_bytes())
    }
    fn text(&self, a: u32) -> String {
        String::from_utf8(
            (0..48)
                .map(|i| self.read(a + i, 1)[0])
                .take_while(|&b| b != 0)
                .collect(),
        )
        .unwrap()
    }
    fn done(&mut self, status: u32, value: u32) {
        if self.failure == Some("never reports") {
            return;
        }
        self.put(STATUS, status);
        self.put(VALUE, value);
        if let Some(n) = self.half_written.as_mut() {
            // Caught in the middle: the low bytes are still the old ones for one read.
            *n += 1;
            let low = [0xffff, 0xff, 0xffffff][*n / 4 % 3];
            for (address, word, torn) in [(STATUS, status, *n & 1), (VALUE, value, *n & 2)] {
                if torn != 0 {
                    self.put(address, word & !low | 0x713ef11e & low);
                    self.after_read.push((address, word));
                }
            }
        }
    }
    fn mailbox(&mut self) {
        let request = self.word(0x40104);
        let op = request & 255;
        self.mailbox_operations.push(op);
        let size = request >> 8;
        let path = self.text(0x40200);
        let mut count = 0;
        let mut status = 0;
        match op {
            1 | 5 => {
                assert!(self.files.contains_key(&path));
                if op == 5 && self.reject_update {
                    status = 5;
                } else {
                    self.opened = Some((path, 0));
                    self.put(0x4011c, 16)
                }
            }
            9 => {
                self.files.insert(path.clone(), vec![]);
                self.opened = Some((path, 0));
                self.put(0x4011c, 16);
            }
            2 => {
                let (name, offset) = self.opened.clone().unwrap();
                let data = &self.files[&name];
                let n = (size as usize).min(data.len().saturating_sub(offset));
                let raw = data[offset..offset + n].to_vec();
                self.write(0x41000, &raw);
                self.opened = Some((name, offset + n));
                count = n as u32;
            }
            3 | 4 => {
                self.opened = None;
                self.put(0x4011c, u32::MAX)
            }
            6 => {
                assert_eq!(self.word(0x40120), 0);
                let (name, offset) = self.opened.clone().unwrap();
                let raw = self.read(0x41000, size as usize);
                let data = self.files.get_mut(&name).unwrap();
                data.resize(data.len().max(offset + size as usize), 0);
                data[offset..offset + size as usize].copy_from_slice(&raw);
                self.opened = Some((name, offset + size as usize));
                count = size;
            }
            11 => {
                let offset = self.word(0x41000) as usize;
                self.opened.as_mut().unwrap().1 = offset;
            }
            7 => {
                assert!(self.opened.is_none());
                self.files.remove(&path);
            }
            8 => {
                let entries: Vec<_> = self
                    .files
                    .iter()
                    .filter(|(name, _)| path == "A:\\*.*" || **name == path)
                    .skip(size as usize)
                    .take(2)
                    .map(|(name, data)| (name.clone(), data.len()))
                    .collect();
                let mut raw = vec![];
                for (name, n) in entries {
                    let mut row = vec![0; 24];
                    row[..4].copy_from_slice(&(n as u32).to_le_bytes());
                    let name = name.rsplit('\\').next().unwrap().as_bytes();
                    row[4..4 + name.len()].copy_from_slice(name);
                    raw.extend(row)
                }
                count = raw.len() as u32;
                self.write(0x41000, &raw);
            }
            14 => {
                assert!(self.opened.is_none());
                assert_eq!(self.word(0x4011c), u32::MAX);
                let offset = self.word(0x41000) as usize;
                let data = &self.files[&path];
                let n = (size as usize).min(data.len().saturating_sub(offset));
                let raw = if n == 0 {
                    vec![]
                } else {
                    data[offset..offset + n].to_vec()
                };
                self.write(0x41000, &raw);
                count = n as u32;
            }
            _ => panic!("Unexpected mailbox operation {op}"),
        }
        self.put(0x40104, 0);
        self.put(0x40108, if status == 0 { 2 } else { 3 });
        self.put(0x4010c, status);
        self.put(0x40110, count);
        self.put(0x40114, self.word(0x40114).wrapping_add(1));
    }
    fn query(&mut self) -> Result<()> {
        assert_eq!(self.word(SLOT), 0x9000);
        if self.failure == Some("lost") {
            return Err(fail("lost during callback"));
        }
        let target = self.word(REQUEST);
        let a: Vec<_> = (1..7).map(|i| self.word(REQUEST + i * 4)).collect();
        match target {
            1 => {
                assert_eq!(a[0], 9);
                assert_eq!(a[2], OUTPUT);
                self.allocated = true;
                self.allocations += 1;
                self.allocated_base = self.stray.unwrap_or(BASE);
                self.put(OUTPUT, self.allocated_base);
            }
            2 => {
                assert_eq!(&a[..2], &[9, self.allocated_base]);
                assert!(self.opened.is_none());
                self.allocated = false;
            }
            3 => {
                self.cache_calls += 1;
            }
            4 => {
                assert_eq!(a[0], 0x9100);
                let name = self.text(a[1]);
                if a[2] == 1 {
                    self.files.insert(name.clone(), Vec::new());
                }
                if self.files.contains_key(&name) {
                    self.opened = Some((name, 0));
                    self.done(0, 16);
                } else {
                    self.done(6, 0);
                }
            }
            5 => {
                assert_eq!(a[1], 16);
                let (name, offset) = self.opened.clone().unwrap();
                let data = &self.files[&name];
                let n = (a[2] as usize).min(data.len().saturating_sub(offset));
                let raw = data[offset..offset + n].to_vec();
                self.write(a[3], &raw);
                self.opened = Some((name, offset + n));
                if self.failure == Some("read error") {
                    self.done(0x1e, 0);
                } else if self.eof_error && n == 0 {
                    self.done(0x12, 0);
                } else {
                    self.done(0, n as u32);
                }
            }
            6 => {
                assert_eq!(a[1], 16);
                let (name, offset) = self.opened.clone().unwrap();
                let mut n = a[2];
                if self.failure == Some("short") {
                    n = n.saturating_sub(1)
                }
                let mut raw = self.read(a[3], n as usize);
                if self.failure == Some("bad card") {
                    raw[n as usize / 2] ^= 1;
                }
                let data = self.files.get_mut(&name).unwrap();
                data.resize(data.len().max(offset + n as usize), 0);
                data[offset..offset + n as usize].copy_from_slice(&raw);
                self.opened = Some((name, offset + n as usize));
                self.done(0, n);
            }
            7 => {
                assert_eq!(a[1], 16);
                if a[2] != 0 {
                    let (name, _) = self.opened.as_ref().unwrap();
                    self.files.get_mut(name).unwrap().truncate(a[2] as usize);
                }
                self.opened = None;
                if self.failure == Some("close refused") {
                    self.done(14, 0);
                } else {
                    self.done(0, 0);
                }
            }
            8 => {
                assert_eq!(a[0], 0x9100);
                let name = self.text(a[1]);
                if self.failure == Some("unlink refused") && name.contains('3') {
                    self.done(0x1e, 0);
                } else if self.failure == Some("unlink ignored") {
                    self.done(0, 0);
                } else {
                    let found = self.files.remove(&name).is_some();
                    assert!(found, "the stock unlink hangs on a missing file: {name}");
                    if self.failure == Some("unlink takes two") {
                        self.files.remove("A:\\MANY9.BIN");
                    }
                    self.done(0, 0);
                }
            }
            9 => {
                let packet = a[0];
                let code = self.word(packet) & 0xffff;
                let payload = self.word(packet + 8);
                let details = self.word(payload + 4);
                if code == 100 {
                    let pattern = self.text(payload + 40);
                    self.scan = self
                        .files
                        .iter()
                        .filter(|(n, _)| {
                            let name = n.rsplit('\\').next().unwrap();
                            pattern == "*.*"
                                || name.len() == pattern.len()
                                    && name
                                        .bytes()
                                        .zip(pattern.bytes())
                                        .all(|(n, p)| p == b'?' || n == p)
                        })
                        .map(|(n, d)| (n.clone(), d.clone(), 0x20))
                        .collect();
                    self.scan.reverse();
                } else if code == 102 {
                    self.scan = vec![("A:\\DCIM".into(), Vec::new(), 0x10)];
                } else {
                    assert!(code == 101 || code == 103)
                }
                if self.failure == Some("scan refused") && code == 101 {
                    self.done(0x1e, 0);
                } else if let Some((name, data, attributes)) = self.scan.pop() {
                    let mut raw = vec![0; 120];
                    let n = name.rsplit('\\').next().unwrap().as_bytes();
                    raw[..n.len()].copy_from_slice(n);
                    raw[59] = attributes;
                    raw[80..84].copy_from_slice(&(data.len() as u32).to_le_bytes());
                    self.write(details, &raw);
                    self.done(0, 0);
                } else {
                    self.done(6, 0)
                }
            }
            10 => {
                assert_eq!(&a[..2], &[0x9100, 16]);
                let (name, _) = self.opened.clone().unwrap();
                self.opened = Some((name, a[2] as usize));
                self.done(0, 0);
            }
            MALLOC if self.busy_heap.is_some() => {
                self.with_heap(|heap, camera| {
                    heap.others(camera);
                    assert_eq!(heap.ours, None, "the block before was lost");
                    heap.ours = Some(heap.malloc(camera, a[0]));
                });
            }
            FREE if self.busy_heap.is_some() => {
                self.with_heap(|heap, camera| {
                    heap.others(camera);
                    assert_eq!(heap.ours.take(), Some(a[0]), "not the block it was given");
                    heap.free(camera, a[0]);
                });
            }
            MALLOC => {
                let mut at = self.word(HEAP_TOP);
                if self.failure == Some("interposed") {
                    self.put(at + 4, 64 | 1);
                    at += 64;
                }
                if self.failure == Some("came and went") {
                    // Allocated at the old top, then freed: its old header leads nowhere.
                    self.put(at + 4, 0x340 | 1);
                    at += 0x360;
                }
                if self.failure == Some("top came down")
                    || self.failure == Some("came down, went up")
                {
                    // Another task freed the last 640 bytes; the old top is now inside the new block.
                    self.put(at + 4, 0xdead_beef);
                    at -= 640;
                }
                if self.failure != Some("heap refuses") {
                    let chunk = (a[0] + 11) & !7;
                    self.put(at + 4, chunk | 1);
                    self.put(at + chunk + 4, 0x100 | 1);
                    self.put(HEAP_TOP, at + chunk);
                    self.heap_block = Some(at + 8);
                    if self.failure == Some("came down, went up") {
                        self.put(at + chunk + 4, 1200 | 1);
                        self.put(at + chunk + 1204, 0x100 | 1);
                        self.put(HEAP_TOP, at + chunk + 1200);
                    }
                }
            }
            FREE => {
                assert_eq!(self.heap_block.take(), Some(a[0]));
                self.put(HEAP_TOP, a[0] - 8);
            }
            _ => panic!("Unexpected stock call {target}"),
        }
        self.put(REQUEST, 0);
        Ok(())
    }
}
struct Endpoint(Arc<Mutex<Camera>>);
impl Peer for Endpoint {
    fn control(&mut self, kind: RequestKind, envelope: [u8; 12]) -> Result<()> {
        if kind != RequestKind::ReadCommand {
            self.0.lock().unwrap().exchanges += 1;
        }
        if kind == RequestKind::WriteData {
            let n = u32::from_be_bytes(envelope[6..10].try_into().unwrap());
            self.0.lock().unwrap().data_out = Some(n as usize);
        }
        if kind == RequestKind::EmptyResponse {
            self.0.lock().unwrap().reply = vec![0; 4];
        }
        if kind == RequestKind::Open {
            self.0.lock().unwrap().reply = vec![42, 0, 0, 0, 0, 0, 1, 0];
        }
        if kind == RequestKind::ReadData {
            let mut c = self.0.lock().unwrap();
            let offset = u32::from_be_bytes(envelope[2..6].try_into().unwrap());
            let n = u32::from_be_bytes(envelope[6..10].try_into().unwrap());
            assert!(offset + n <= c.word(OUTPUT + 4));
            let address = c.word(OUTPUT) + offset;
            c.reply = c.read(address, n as usize);
        }
        Ok(())
    }
    fn write(&mut self, raw: &[u8]) -> Result<()> {
        let mut c = self.0.lock().unwrap();
        if let Some(n) = c.data_out.take() {
            assert_eq!(raw.len(), n);
            let at = c.upload_at;
            if c.failure != Some("upload lost") {
                c.write(at, raw);
            }
            c.upload_at += n as u32;
            return Ok(());
        }
        let command = u32_at(raw, 0);
        match command {
            0x760001 => {
                assert!(u32_at(raw, 20) <= c.word(UPLOAD + 4));
                c.upload_at = c.word(UPLOAD);
                c.reply = raw.to_vec();
            }
            0x150000 => {
                let text = if u32_at(raw, 16) == 4 { "Model" } else { "1" };
                c.reply = raw[..16].to_vec();
                c.reply.extend(
                    text.encode_utf16()
                        .chain(Some(0))
                        .flat_map(u16::to_le_bytes),
                );
            }
            0x200001 => {
                let function = u32_at(raw, 16);
                let a = u32_at(raw, 28);
                let n = u32_at(raw, 32) as usize;
                c.reply = raw[..36].to_vec();
                match function {
                    2 => {
                        c.with_heap(|heap, camera| heap.others(camera));
                        let data = c.read(a, n);
                        for (address, word) in std::mem::take(&mut c.after_read) {
                            if (a..a + n as u32).contains(&address) {
                                c.put(address, word);
                            } else {
                                c.after_read.push((address, word));
                            }
                        }
                        c.reply.extend(data);
                    }
                    3 => {
                        c.mutations += 1;
                        c.write(a, &raw[36..36 + n]);
                        if a == 0x40104 {
                            c.mailbox();
                        }
                    }
                    _ => panic!("Unexpected function {function}"),
                }
            }
            0x450006 => {
                c.query()?;
                c.reply = raw.to_vec();
            }
            _ => panic!("Unexpected command {command:#x}"),
        }
        Ok(())
    }
    fn read(&mut self, maximum: usize) -> Result<Vec<u8>> {
        let c = self.0.lock().unwrap();
        assert!(c.reply.len() <= maximum);
        Ok(c.reply.clone())
    }
}
fn profile() -> FirmwareCard {
    FirmwareCard {
        schema_uri: fujimod_catalog_card::SCHEMA_URI.into(),
        schema: 1,
        firmware_id: "model-1".into(),
        product: "Model".into(),
        internal_version: "1".into(),
        code_checks: vec![],
        service: None,
        capture_busy: vec![],
        mechanism: Mechanism::StockSdk(Box::new(StockSdk {
            callback_table_pointer: 0x1000,
            callback_offset: 12,
            stock_callback: 0x8000,
            table_bytes: 16,
            table_sha256: format!("{:x}", Sha256::digest(words(&[0, 0, 0, 0x8000]))),
            query_output: OUTPUT,
            bulk_source: Some(OUTPUT),
            heap: None,
            dispatcher: 0x9000,
            request: REQUEST,
            completion: 0x9100,
            status: STATUS,
            value: VALUE,
            error: ERROR,
            pool_id: 0x6000,
            pool_begin: 0x10000,
            pool_bytes: 0x10000,
            allocate: 1,
            release: 2,
            cache: 3,
            sdk_table_cell: 0x6100,
            sdk_table: 0x7000,
            drive_map: 0x6200,
            ui_address: 0x6300,
            normal_ui: 3,
            ui_mode_bytes: 4,
            open: 4,
            read: 5,
            write: 6,
            close: 7,
            seek: 10,
            unlink: 8,
            send: 9,
            list_first_code: 100,
            list_next_code: 101,
            directory_first_code: 102,
            directory_next_code: 103,
            receiver_cell: 0x6400,
            directory_context_bytes: 120,
            directory_attribute_offset: 59,
            directory_size_offset: 80,
            directory_size_bytes: 8,
            chunk_bytes: 64,
            end_of_directory_status: 6,
        })),
    }
}
/// A code check with a stand-in hash: the geometry checks never read code bytes.
fn code_check(name: &str, address: u32, size: u64) -> CodeCheck {
    CodeCheck {
        name: name.into(),
        address: u64::from(address),
        size,
        sha256: format!("{:x}", Sha256::digest([0; 32])),
    }
}
/// The model with an installed X-Processor 5 runtime provider whose arena sits
/// above the stock callback slot and the code the installer borrows. The slot
/// is a RAM pointer cell, so no code check covers it.
fn runtime_profile() -> FirmwareCard {
    let mut card = profile();
    card.mechanism = Mechanism::Xp5Runtime(Box::new(Xp5Runtime {
        arena_address: RUNTIME_ARENA,
        arena_bytes: RUNTIME_ARENA_BYTES,
        build: 0x1234,
        callback: CmdCallback {
            slot: u64::from(CALLBACK_SLOT),
            stock_callback: STOCK_CALLBACK,
            stub_area: 0x80080,
            stub_bytes: 0x40,
            translation: vec![WordValue {
                address: 0x80090,
                size: 4,
                value: 0,
            }],
            ready_words: vec![WordValue {
                address: 0x800a0,
                size: 4,
                value: 0,
            }],
            data_cache_clean: DATA_CACHE_CLEAN,
            instruction_cache_sync: INSTRUCTION_CACHE_SYNC,
        },
        code_checks: vec![code_check("callback_routines", 0x80000, 0x100)],
    }));
    card
}
fn runtime(card: &mut FirmwareCard) -> &mut Xp5Runtime {
    let Mechanism::Xp5Runtime(runtime) = &mut card.mechanism else {
        panic!()
    };
    runtime
}
#[test]
fn an_xp5_runtime_arena_is_accepted_and_refused_by_geometry() {
    // A 64 KiB arena outside the stock code the provider borrows is accepted.
    runtime_profile().validate().unwrap();

    // A zero address names no arena.
    let mut zero = runtime_profile();
    runtime(&mut zero).arena_address = 0;
    assert!(zero.validate().is_err());

    // An arena too small to hold a provider image is refused.
    let mut small = runtime_profile();
    runtime(&mut small).arena_bytes = 4096;
    assert!(small.validate().is_err());

    // Stock code the installer relies on cannot sit inside the arena.
    let mut in_arena = runtime_profile();
    runtime(&mut in_arena)
        .code_checks
        .push(code_check("over_arena", RUNTIME_ARENA, 0x20));
    assert!(in_arena.validate().is_err());

    // Every stock routine the provider borrows must sit inside a code check.
    let mut unpinned = runtime_profile();
    runtime(&mut unpinned).callback.stock_callback = 0x30000;
    assert!(unpinned.validate().is_err());

    // The borrowed callback slot cannot sit inside the arena either; nothing
    // pins it, so the overlap check has to catch it.
    let mut slot_in_arena = runtime_profile();
    runtime(&mut slot_in_arena).callback.slot = u64::from(RUNTIME_ARENA);
    assert!(slot_in_arena.validate().is_err());

    // The callback slot shares the restart's 8-byte alignment; 4-byte alignment
    // is not enough for the pointer the console calls.
    let mut four_byte_slot = runtime_profile();
    runtime(&mut four_byte_slot).callback.slot = u64::from(CALLBACK_SLOT + 4);
    assert!(four_byte_slot.validate().is_err());

    // The stub area must hold the stub with the same 16-byte alignment.
    let mut small_stub = runtime_profile();
    runtime(&mut small_stub).callback.stub_bytes = 8;
    assert!(small_stub.validate().is_err());

    // A zero callback slot names no pointer cell.
    let mut zero_slot = runtime_profile();
    runtime(&mut zero_slot).callback.slot = 0;
    assert!(zero_slot.validate().is_err());

    // The slot is a 32-bit RAM pointer cell; a wider value names no address.
    let mut wide_slot = runtime_profile();
    runtime(&mut wide_slot).callback.slot = 1u64 << 32;
    assert!(wide_slot.validate().is_err());

    // The host writes the stub into `stub_area`, so the arena cannot cover it.
    let mut stub_in_arena = runtime_profile();
    runtime(&mut stub_in_arena).callback.stub_area = u64::from(RUNTIME_ARENA);
    assert!(stub_in_arena.validate().is_err());
}

#[test]
fn a_verified_xp5_runtime_card_is_reported_not_yet_executable() {
    block_on(async {
        // Both card entry points verify the capability against the camera and
        // only then report that no host backend drives an installed provider.
        const MESSAGE: &str = "X-Processor 5 runtime-install card access is not yet executable";
        let runtime = runtime_profile();
        let mut session = peer_session(Endpoint(camera()), 8192, None).await.unwrap();
        let result = execute(
            &mut session,
            limits(),
            &runtime,
            None,
            Request::List {
                pattern: "A:\\*.*".into(),
            },
        )
        .await;
        assert!(matches!(result, Err(Error::Card(reason)) if reason == MESSAGE));

        let mut session = peer_session(Endpoint(camera()), 8192, None).await.unwrap();
        let result = Volume::attach(&mut session, limits(), &runtime, None, None).await;
        assert!(matches!(result, Err(Error::Card(reason)) if reason == MESSAGE));
    });
}
fn camera() -> Arc<Mutex<Camera>> {
    let mut c = Camera::default();
    for (a, v) in [
        (0x1000, TABLE),
        (SLOT, 0x8000),
        (0x6000, 9),
        (0x6100, 0x7000),
        (0x6300, 3),
        (0x6400, 20),
        (STATUS, 12),
        (VALUE, 34),
        (ERROR, 56),
    ] {
        c.put(a, v)
    }
    c.files.insert("A:\\OLD.BIN".into(), vec![1, 2]);
    Arc::new(Mutex::new(c))
}
fn limits() -> DebugMemoryLimits {
    DebugMemoryLimits {
        read: NonZeroU32::new(256).unwrap(),
        write: NonZeroU32::new(256).unwrap(),
    }
}

#[test]
fn installed_report_service_uses_the_same_file_operations_and_preserves_source_pointer() {
    block_on(async {
        let camera = camera();
        {
            let mut c = camera.lock().unwrap();
            let descriptor = words(&[
                0x314c4946, 2, 123, 0x40100, 0x40104, 0x40108, 0x4010c, 0x40110, 0x40200, 0x41000,
                0x40114, 0x40118, 0x4011c, 0x40120, 0, 0,
            ]);
            c.write(0x40000, &descriptor);
            c.put(0x40100, 64);
            c.put(0x4011c, u32::MAX);
            c.put(0x40120, 0x1234);
        }
        let mut p = profile();
        p.mechanism = Mechanism::Mailbox {
            search_address: 0x40000,
            search_bytes: 0x4000,
            address_alias: 0,
            build: Some(123),
        };
        let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
            .await
            .unwrap();
        let Response::Entries(entries) = execute(
            &mut session,
            limits(),
            &p,
            None,
            Request::List {
                pattern: "A:\\*.*".into(),
            },
        )
        .await
        .unwrap() else {
            panic!()
        };
        assert_eq!(entries.len(), 1);
        execute(
            &mut session,
            limits(),
            &p,
            None,
            Request::Write {
                path: "A:\\OLD.BIN".into(),
                data: vec![8, 9],
            },
        )
        .await
        .unwrap();
        assert_eq!(camera.lock().unwrap().word(0x40120), 0x1234);
        let Response::Bytes(data) = execute(
            &mut session,
            limits(),
            &p,
            None,
            Request::Read {
                path: "A:\\OLD.BIN".into(),
                max_bytes: 2,
                expected_bytes: None,
            },
        )
        .await
        .unwrap() else {
            panic!()
        };
        assert_eq!(data, vec![8, 9]);
        execute(
            &mut session,
            limits(),
            &p,
            None,
            Request::Delete {
                path: "A:\\OLD.BIN".into(),
            },
        )
        .await
        .unwrap();
        assert!(camera.lock().unwrap().files.is_empty());
    })
}

#[test]
fn camera_without_installed_file_service_reports_no_file_service() {
    block_on(async {
        let camera = camera();
        let mut p = profile();
        p.mechanism = Mechanism::Mailbox {
            search_address: 0x40000,
            search_bytes: 0x4000,
            address_alias: 0,
            build: Some(123),
        };
        let mut session = peer_session(Endpoint(camera), 8192, None).await.unwrap();
        let result = execute(
            &mut session,
            limits(),
            &p,
            None,
            Request::List {
                pattern: "A:\\*.*".into(),
            },
        )
        .await;
        assert!(matches!(result, Err(Error::NoFileService)));
    });
}

#[test]
fn owned_range_read_is_one_operation_and_preserves_eof_and_closed_handles() {
    block_on(async {
        let camera = camera();
        {
            let mut c = camera.lock().unwrap();
            c.write(
                0x40000,
                &words(&[
                    0x314c4946, 3, 123, 0x40100, 0x40104, 0x40108, 0x4010c, 0x40110, 0x40200,
                    0x41000, 0x40114, 0x40118, 0x4011c, 0x40120, 1, 0,
                ]),
            );
            c.put(0x40100, 64);
            c.put(0x4011c, u32::MAX);
        }
        let mut p = profile();
        p.mechanism = Mechanism::Mailbox {
            search_address: 0x40000,
            search_bytes: 0x4000,
            address_alias: 0,
            build: Some(123),
        };
        let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
            .await
            .unwrap();
        for (offset, expected) in [(1, vec![2]), (2, vec![])] {
            let Response::Bytes(bytes) = execute(
                &mut session,
                limits(),
                &p,
                None,
                Request::ReadAt {
                    path: "A:\\OLD.BIN".into(),
                    offset,
                    size: 16,
                },
            )
            .await
            .unwrap() else {
                panic!()
            };
            assert_eq!(bytes, expected);
            assert!(camera.lock().unwrap().opened.is_none());
        }
        assert_eq!(camera.lock().unwrap().word(0x40114), 2);
    })
}

#[test]
fn refused_update_recreates_only_a_confirmed_empty_file() {
    block_on(async {
        for initial in [vec![], vec![7, 8]] {
            let camera = camera();
            {
                let mut c = camera.lock().unwrap();
                c.files.insert("A:\\NEW.BIN".into(), initial.clone());
                c.reject_update = true;
                c.write(
                    0x40000,
                    &words(&[
                        0x314c4946, 3, 123, 0x40100, 0x40104, 0x40108, 0x4010c, 0x40110, 0x40200,
                        0x41000, 0x40114, 0x40118, 0x4011c, 0x40120, 1, 0,
                    ]),
                );
                c.put(0x40100, 64);
                c.put(0x4011c, u32::MAX);
            }
            let mut p = profile();
            p.mechanism = Mechanism::Mailbox {
                search_address: 0x40000,
                search_bytes: 0x4000,
                address_alias: 0,
                build: Some(123),
            };
            let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
                .await
                .unwrap();
            let result = execute(
                &mut session,
                limits(),
                &p,
                None,
                Request::WriteAt {
                    path: "A:\\NEW.BIN".into(),
                    offset: 0,
                    data: vec![4, 5, 6],
                },
            )
            .await;
            assert_eq!(result.is_ok(), initial.is_empty());
            let c = camera.lock().unwrap();
            assert_eq!(
                c.files["A:\\NEW.BIN"],
                if initial.is_empty() {
                    vec![4, 5, 6]
                } else {
                    initial.clone()
                }
            );
            assert_eq!(c.files["A:\\OLD.BIN"], vec![1, 2]);
            assert!(c.opened.is_none());
            if initial.is_empty() {
                assert!(c.mailbox_operations.contains(&9));
                assert!(!c.mailbox_operations.contains(&5));
            } else {
                assert!(c.mailbox_operations.contains(&5));
                assert!(!c.mailbox_operations.contains(&9));
            }
        }
    })
}

#[test]
fn shrink_rewrites_a_bounded_prefix_instead_of_leaving_tail_clusters() {
    block_on(async {
        let camera = camera();
        {
            let mut c = camera.lock().unwrap();
            c.files.insert("A:\\OLD.BIN".into(), vec![1, 2]);
            c.write(
                0x40000,
                &words(&[
                    0x314c4946, 3, 123, 0x40100, 0x40104, 0x40108, 0x4010c, 0x40110, 0x40200,
                    0x41000, 0x40114, 0x40118, 0x4011c, 0x40120, 1, 0,
                ]),
            );
            c.put(0x40100, 64);
            c.put(0x4011c, u32::MAX);
        }
        let mut p = profile();
        p.mechanism = Mechanism::Mailbox {
            search_address: 0x40000,
            search_bytes: 0x4000,
            address_alias: 0,
            build: Some(123),
        };
        let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
            .await
            .unwrap();
        execute(
            &mut session,
            limits(),
            &p,
            None,
            Request::Shrink {
                path: "A:\\OLD.BIN".into(),
                size: 1,
            },
        )
        .await
        .unwrap();
        let c = camera.lock().unwrap();
        assert_eq!(c.files["A:\\OLD.BIN"], vec![1]);
        assert!(c.opened.is_none());
        for operation in [1, 2, 3, 7, 9, 6] {
            assert!(c.mailbox_operations.contains(&operation));
        }
        assert!(!c.mailbox_operations.contains(&12));
    })
}
fn restored(c: &Camera) {
    assert_eq!(c.word(SLOT), 0x8000);
    assert_eq!(c.read(REQUEST, 36), vec![0; 36]);
    assert_eq!(c.word(STATUS), 12);
    assert_eq!(c.word(VALUE), 34);
    assert_eq!(c.word(ERROR), 56);
    assert!(!c.allocated);
    assert!(c.opened.is_none())
}

#[test]
fn stock_sdk_replaces_reads_lists_and_deletes_with_restoration() {
    block_on(async {
        let camera = camera();
        let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
            .await
            .unwrap();
        let profile = profile();
        let data: Vec<_> = (0..513).map(|n| (n * 37) as u8).collect();
        execute(
            &mut session,
            limits(),
            &profile,
            None,
            Request::Write {
                path: "A:\\NEW.BIN".into(),
                data: data.clone(),
            },
        )
        .await
        .unwrap();
        restored(&camera.lock().unwrap());
        let Response::Bytes(got) = execute(
            &mut session,
            limits(),
            &profile,
            None,
            Request::Read {
                path: "A:\\NEW.BIN".into(),
                max_bytes: 513,
                expected_bytes: None,
            },
        )
        .await
        .unwrap() else {
            panic!()
        };
        assert_eq!(got, data);
        restored(&camera.lock().unwrap());
        // A known size reads exactly that much; a longer expectation is an error.
        let Response::Bytes(got) = execute(
            &mut session,
            limits(),
            &profile,
            None,
            Request::Read {
                path: "A:\\NEW.BIN".into(),
                max_bytes: 600,
                expected_bytes: Some(513),
            },
        )
        .await
        .unwrap() else {
            panic!()
        };
        assert_eq!(got, data);
        restored(&camera.lock().unwrap());
        assert!(
            execute(
                &mut session,
                limits(),
                &profile,
                None,
                Request::Read {
                    path: "A:\\NEW.BIN".into(),
                    max_bytes: 600,
                    expected_bytes: Some(514),
                },
            )
            .await
            .is_err()
        );
        restored(&camera.lock().unwrap());
        let Response::Entries(entries) = execute(
            &mut session,
            limits(),
            &profile,
            None,
            Request::List {
                pattern: "A:\\*.*".into(),
            },
        )
        .await
        .unwrap() else {
            panic!()
        };
        assert_eq!(entries.len(), 2);
        assert!(entries.contains(&Entry {
            name: "NEW.BIN".into(),
            bytes: 513
        }));
        restored(&camera.lock().unwrap());
        execute(
            &mut session,
            limits(),
            &profile,
            None,
            Request::Delete {
                path: "A:\\OLD.BIN".into(),
            },
        )
        .await
        .unwrap();
        assert!(!camera.lock().unwrap().files.contains_key("A:\\OLD.BIN"));
        restored(&camera.lock().unwrap());
        execute(
            &mut session,
            limits(),
            &profile,
            None,
            Request::Delete {
                path: "A:\\MISSING.BIN".into(),
            },
        )
        .await
        .unwrap();
        restored(&camera.lock().unwrap());
    })
}

#[test]
fn short_write_closes_and_releases_but_uncertain_callback_fences() {
    block_on(async {
        for failure in ["short", "lost"] {
            let camera = camera();
            camera.lock().unwrap().failure = Some(failure);
            let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
                .await
                .unwrap();
            assert!(
                execute(
                    &mut session,
                    limits(),
                    &profile(),
                    None,
                    Request::Write {
                        path: "A:\\NEW.BIN".into(),
                        data: vec![3; 9]
                    }
                )
                .await
                .is_err()
            );
            if failure == "short" {
                restored(&camera.lock().unwrap());
                assert_eq!(session.state(), SessionState::Ready)
            } else {
                assert_eq!(session.state(), SessionState::CompletionUnknown);
                assert_eq!(camera.lock().unwrap().word(SLOT), 0x9000)
            }
        }
    })
}

#[test]
fn a_one_byte_mode_ignores_the_rest_of_its_word() {
    block_on(async {
        // The X-T4 REC word is 0x10303: the mode is byte 0, byte 1 and the
        // upper half belong to other state.
        let mut narrow = profile();
        let Mechanism::StockSdk(sdk) = &mut narrow.mechanism else {
            panic!()
        };
        sdk.ui_mode_bytes = 1;
        narrow.validate().unwrap();
        for (word, narrow_ok, wide_ok) in [
            (0x10303, true, false),
            (0x0303, true, false),
            (0x10309, false, false),
            (3, true, true),
        ] {
            for (card, expected) in [(&narrow, narrow_ok), (&profile(), wide_ok)] {
                let camera = camera();
                camera.lock().unwrap().put(0x6300, word);
                let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
                    .await
                    .unwrap();
                let result = execute(
                    &mut session,
                    limits(),
                    card,
                    None,
                    Request::Read {
                        path: "A:\\OLD.BIN".into(),
                        max_bytes: 1,
                        expected_bytes: None,
                    },
                )
                .await;
                let refused = result
                    .err()
                    .is_some_and(|e| e.to_string().contains("normal REC"));
                assert_eq!(!refused, expected, "word {word:#x}");
            }
        }
        let mut invalid = narrow.clone();
        let Mechanism::StockSdk(sdk) = &mut invalid.mechanism else {
            panic!()
        };
        sdk.ui_mode_bytes = 3;
        assert!(invalid.validate().is_err());
    })
}

#[test]
fn wrong_mode_and_oversize_read_fail_without_success_receipts() {
    block_on(async {
        let camera = camera();
        camera.lock().unwrap().put(0x6300, 9);
        let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
            .await
            .unwrap();
        assert!(
            execute(
                &mut session,
                limits(),
                &profile(),
                None,
                Request::Delete {
                    path: "A:\\OLD.BIN".into()
                }
            )
            .await
            .is_err()
        );
        assert_eq!(camera.lock().unwrap().mutations, 0);
        camera.lock().unwrap().put(0x6300, 3);
        assert!(
            execute(
                &mut session,
                limits(),
                &profile(),
                None,
                Request::Read {
                    path: "A:\\OLD.BIN".into(),
                    max_bytes: 1,
                    expected_bytes: None,
                }
            )
            .await
            .is_err()
        );
        restored(&camera.lock().unwrap());
    })
}

#[test]
fn mounted_sdk_amortizes_reservation_and_random_io_preserves_file_tail() {
    block_on(async {
        let camera = camera();
        camera
            .lock()
            .unwrap()
            .files
            .insert("A:\\OLD.BIN".into(), (0..=255).cycle().take(4096).collect());
        let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
            .await
            .unwrap();
        let profile = profile();
        let mut volume = Volume::attach(&mut session, limits(), &profile, None, None)
            .await
            .unwrap();
        assert_eq!(camera.lock().unwrap().allocations, 1);
        for offset in [77, 203, 12] {
            let Response::Bytes(data) = volume
                .execute(Request::ReadAt {
                    path: "A:\\OLD.BIN".into(),
                    offset,
                    size: 3,
                })
                .await
                .unwrap()
            else {
                panic!()
            };
            assert_eq!(data, [offset as u8, (offset + 1) as u8, (offset + 2) as u8]);
        }
        volume
            .execute(Request::WriteAt {
                path: "A:\\OLD.BIN".into(),
                offset: 19,
                data: b"new".to_vec(),
            })
            .await
            .unwrap();
        {
            let c = camera.lock().unwrap();
            assert_eq!(&c.files["A:\\OLD.BIN"][19..22], b"new");
            assert_eq!(c.files["A:\\OLD.BIN"].len(), 4096);
            assert_eq!(c.files["A:\\OLD.BIN"][22], 22);
            assert_eq!(c.allocations, 1);
            assert!(c.allocated);
        }
        let Response::Directory(entries) = volume
            .execute(Request::ReadDirectory {
                path: "A:\\".into(),
            })
            .await
            .unwrap()
        else {
            panic!()
        };
        assert!(entries.iter().any(|e| e.name == "DCIM" && e.directory));
        assert!(entries.iter().any(|e| e.name == "OLD.BIN" && !e.directory));
        volume
            .execute(Request::Shrink {
                path: "A:\\OLD.BIN".into(),
                size: 23,
            })
            .await
            .unwrap();
        assert_eq!(camera.lock().unwrap().files["A:\\OLD.BIN"].len(), 23);
        volume.close().await.unwrap();
        restored(&camera.lock().unwrap());
    });
}

#[test]
fn an_allocation_outside_the_located_pool_is_refused_and_given_back() {
    block_on(async {
        let camera = camera();
        camera.lock().unwrap().stray = Some(0x30004);
        let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
            .await
            .unwrap();
        let Err(error) = execute(
            &mut session,
            limits(),
            &profile(),
            None,
            Request::Read {
                path: "A:\\OLD.BIN".into(),
                max_bytes: 2,
                expected_bytes: None,
            },
        )
        .await
        else {
            panic!("an allocation outside the located pool was accepted");
        };
        assert!(
            error
                .to_string()
                .contains("Allocation outside the located RAM pool")
        );
        let c = camera.lock().unwrap();
        assert_eq!(c.allocations, 1);
        restored(&c);
    })
}

#[test]
fn mounted_sdk_retains_uncertain_allocation_and_refuses_further_work() {
    block_on(async {
        let camera = camera();
        let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
            .await
            .unwrap();
        let profile = profile();
        let mut volume = Volume::attach(&mut session, limits(), &profile, None, None)
            .await
            .unwrap();
        camera.lock().unwrap().failure = Some("lost");
        assert!(
            volume
                .execute(Request::ReadAt {
                    path: "A:\\OLD.BIN".into(),
                    offset: 0,
                    size: 1
                })
                .await
                .is_err()
        );
        assert!(volume.read_memory(0x1000, 4).await.is_err());
        assert!(volume.close().await.is_err());
        assert!(camera.lock().unwrap().allocated);
        assert_eq!(session.state(), SessionState::CompletionUnknown);
    });
}

#[test]
fn sdk_delegates_only_owned_file_payloads_to_the_upload_accelerator() {
    struct UploadBuffer {
        camera: Arc<Mutex<Camera>>,
        writes: Arc<Mutex<Vec<(u32, u32)>>>,
    }
    impl BufferIo for UploadBuffer {
        fn admits_write(&self, _: u32, _: u32, _: u32) -> bool {
            true
        }
        fn admits(&self, _: u32, _: u32) -> bool {
            false
        }
        fn read<'a>(
            &'a mut self,
            _: &'a mut Session,
            _: u32,
            _: u32,
        ) -> crate::emulator::EndpointFuture<'a, Result<Vec<u8>>> {
            Box::pin(async { unreachable!() })
        }
        fn write_owned<'a>(
            &'a mut self,
            _: &'a mut Session,
            address: u32,
            data: &'a [u8],
            capacity: u32,
        ) -> crate::emulator::EndpointFuture<'a, Result<bool>> {
            Box::pin(async move {
                assert_eq!(address % 32, 0);
                assert!(data.len() <= capacity as usize);
                self.writes.lock().unwrap().push((address, capacity));
                let mut camera = self.camera.lock().unwrap();
                assert_eq!(
                    camera.cache_calls, 1,
                    "cached aliases must be cleaned before DMA"
                );
                camera.write(address, data);
                Ok(true)
            })
        }
    }
    block_on(async {
        let camera = camera();
        let writes = Arc::new(Mutex::new(Vec::new()));
        let mut upload = UploadBuffer {
            camera: camera.clone(),
            writes: writes.clone(),
        };
        let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
            .await
            .unwrap();
        let profile = profile();
        let mut volume = Volume::attach(&mut session, limits(), &profile, Some(&mut upload), None)
            .await
            .unwrap();
        volume
            .execute(Request::WriteAt {
                path: "A:\\OLD.BIN".into(),
                offset: 1,
                data: b"XYZ".to_vec(),
            })
            .await
            .unwrap();
        volume.close().await.unwrap();
        assert_eq!(
            &camera.lock().unwrap().files["A:\\OLD.BIN"],
            &[1, b'X', b'Y', b'Z']
        );
        assert_eq!(
            writes.lock().unwrap().len(),
            1,
            "control publications never use the payload uploader"
        );
        assert_eq!(
            camera.lock().unwrap().cache_calls,
            2,
            "post-transfer sync precedes SDK consumption"
        );
        restored(&camera.lock().unwrap());
    });
}

#[test]
fn bounded_requests_accept_the_mount_transfer_size_and_refuse_larger_or_overflowing_ranges() {
    for size in [1, MAX_REQUEST_BYTES] {
        assert!(
            validate_request(&Request::ReadAt {
                path: "A:\\F.BIN".into(),
                offset: 0,
                size
            })
            .is_ok()
        );
        assert!(
            validate_request(&Request::WriteAt {
                path: "A:\\F.BIN".into(),
                offset: 0,
                data: vec![0; size as usize]
            })
            .is_ok()
        );
    }
    for (offset, size) in [(0, MAX_REQUEST_BYTES + 1), (u32::MAX, 1)] {
        assert!(
            validate_request(&Request::ReadAt {
                path: "A:\\F.BIN".into(),
                offset,
                size
            })
            .is_err()
        );
    }
}
#[test]
fn directory_size_width_is_explicit_and_geometry_is_checked() {
    let mut p = profile();
    let Mechanism::StockSdk(sdk) = &mut p.mechanism else {
        panic!()
    };
    let mut value = serde_json::to_value(&**sdk).unwrap();
    value
        .as_object_mut()
        .unwrap()
        .remove("directory_size_bytes");
    assert!(serde_json::from_value::<StockSdk>(value).is_err());
    sdk.directory_size_bytes = 4;
    p.validate().unwrap();
    let Mechanism::StockSdk(sdk) = &mut p.mechanism else {
        panic!()
    };
    sdk.directory_size_bytes = 3;
    assert!(p.validate().is_err());
    let Mechanism::StockSdk(sdk) = &mut p.mechanism else {
        panic!()
    };
    sdk.directory_size_bytes = 4;
    sdk.directory_size_offset = u32::MAX;
    assert!(p.validate().is_err());
}

/// The model with a located heap.
fn copy_profile() -> FirmwareCard {
    let mut p = profile();
    let check = |name: &str, address: u32| fujimod_catalog_card::CodeCheck {
        name: name.into(),
        address: u64::from(address),
        size: 32,
        sha256: format!("{:x}", Sha256::digest([0; 32])),
    };
    heap(&mut p, |heap| {
        *heap = Some(StockHeap {
            malloc: MALLOC,
            free: FREE,
            top_cell: HEAP_TOP,
            begin: HEAP,
            end: HEAP + 0x10000,
            code_checks: vec![check("heap_malloc", MALLOC), check("heap_free", FREE)],
        })
    });
    p.validate().unwrap();
    p
}
fn heap(p: &mut FirmwareCard, change: impl FnOnce(&mut Option<StockHeap>)) {
    let Mechanism::StockSdk(sdk) = &mut p.mechanism else {
        panic!()
    };
    change(&mut sdk.heap);
}
fn copy_camera() -> Arc<Mutex<Camera>> {
    let camera = camera();
    {
        let mut c = camera.lock().unwrap();
        c.put(HEAP_TOP, HEAP + 0x400);
        c.put(UPLOAD, 0x80000);
        c.put(UPLOAD + 4, 0x20000);
        c.eof_error = true;
    }
    camera
}
/// A stock E0 upload in 512-byte pieces, as the buffer transport of the workflows does it.
struct E0;
impl BufferIo for E0 {
    fn admits_write(&self, _: u32, size: u32, capacity: u32) -> bool {
        size > 4096 && size.next_multiple_of(512) <= capacity
    }
    fn write_owned<'a>(
        &'a mut self,
        session: &'a mut Session,
        address: u32,
        data: &'a [u8],
        _: u32,
    ) -> crate::emulator::EndpointFuture<'a, Result<bool>> {
        Box::pin(async move {
            let pointer = read_range(session, range(UPLOAD, 4)?, limits()).await?;
            write_range(session, Address(UPLOAD), &address.to_le_bytes(), limits()).await?;
            let mut padded = data.to_vec();
            padded.resize(data.len().next_multiple_of(512), 0);
            crate::operations::data::upload(
                session,
                &padded,
                NonZeroU32::new(512).unwrap(),
                crate::ff80::commands::diagnostic::DataWriteMode::Preserve,
            )
            .await?;
            write_range(session, Address(UPLOAD), &pointer, limits()).await?;
            Ok(true)
        })
    }
    fn admits(&self, _: u32, _: u32) -> bool {
        false
    }
    fn read<'a>(
        &'a mut self,
        _: &'a mut Session,
        _: u32,
        _: u32,
    ) -> crate::emulator::EndpointFuture<'a, Result<Vec<u8>>> {
        unreachable!("no bulk mapping")
    }
}
async fn copy(
    session: &mut Session,
    profile: &FirmwareCard,
    request: Request,
) -> Result<(Response, Receipt)> {
    execute_with_receipt(session, limits(), profile, Some(&mut E0), request).await
}
/// Write then read one file; returns both receipts.
async fn copy_round_trip(
    camera: &Arc<Mutex<Camera>>,
    profile: &FirmwareCard,
    data: &[u8],
) -> Result<(Receipt, Receipt)> {
    let mut session = peer_session(Endpoint(camera.clone()), 8192, None).await?;
    let path = || "A:\\COPY.BIN".to_string();
    let write = Request::Write {
        path: path(),
        data: data.to_vec(),
    };
    let (_, wrote) = copy(&mut session, profile, write).await?;
    assert_eq!(camera.lock().unwrap().files[&path()], data);
    let read = Request::Read {
        path: path(),
        max_bytes: 1 << 20,
        expected_bytes: None,
    };
    let (Response::Bytes(got), read) = copy(&mut session, profile, read).await? else {
        panic!()
    };
    assert_eq!(got, data);
    Ok((wrote, read))
}
fn copy_restored(c: &Camera) {
    restored(c);
    assert_eq!(c.word(UPLOAD), 0x80000);
    assert_eq!(c.word(UPLOAD + 4), 0x20000);
    assert_eq!(c.heap_block, None);
}
fn payload(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i * 31 + i / 251) as u8).collect()
}

#[test]
fn large_files_use_one_heap_block_and_everything_is_put_back() {
    block_on(async {
        // Sizes around the pool block (64 bytes), the heap block and the control-read
        // windows; twice the heap block ends exactly on a stock call.
        let sizes = [0, 1, 64, 128, 129, 255, 4096, 4097];
        let around = [LARGE - 1, LARGE, LARGE + 1, 2 * LARGE, 2 * LARGE + 3617];
        for size in sizes.into_iter().chain(around) {
            let camera = copy_camera();
            let (wrote, read) = copy_round_trip(&camera, &copy_profile(), &payload(size))
                .await
                .unwrap_or_else(|e| panic!("{size}: {e}"));
            assert_eq!(wrote.heap, size > 128, "{size}");
            // How long the file is shows only when it fills the pool block.
            assert_eq!(read.heap, size >= 64, "{size}");
            let rest = size % LARGE;
            let by_cpu = if rest > 4096 { 0 } else { rest };
            assert_eq!(wrote.cpu_written, by_cpu as u64, "{size}");
            assert_eq!(wrote.uploaded, (size - by_cpu) as u64, "{size}");
            let c = camera.lock().unwrap();
            assert_eq!(c.word(HEAP_TOP), HEAP + 0x400);
            copy_restored(&c);
        }
    })
}

#[test]
fn a_located_heap_and_an_upload_transport_save_most_exchanges() {
    block_on(async {
        let write = || Request::Write {
            path: "A:\\COPY.BIN".into(),
            data: payload(16384),
        };
        let camera = copy_camera();
        let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
            .await
            .unwrap();
        copy(&mut session, &copy_profile(), write()).await.unwrap();
        let large = std::mem::take(&mut camera.lock().unwrap().exchanges);
        execute(&mut session, limits(), &profile(), None, write())
            .await
            .unwrap();
        let small = camera.lock().unwrap().exchanges;
        assert!(large * 5 < small, "{large} against {small}");
    })
}

#[test]
fn a_mounted_volume_takes_the_heap_block_once_and_gives_it_back() {
    block_on(async {
        let camera = copy_camera();
        let data = payload(5000);
        camera
            .lock()
            .unwrap()
            .files
            .insert("A:\\OLD.BIN".into(), data.clone());
        let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
            .await
            .unwrap();
        let profile = copy_profile();
        let mut upload = E0;
        let mut volume = Volume::attach(&mut session, limits(), &profile, Some(&mut upload), None)
            .await
            .unwrap();
        let read = |offset, size| Request::ReadAt {
            path: "A:\\OLD.BIN".into(),
            offset,
            size,
        };
        volume.execute(read(7, 60)).await.unwrap();
        assert_eq!(camera.lock().unwrap().heap_block, None, "small reads");
        let block = {
            let Response::Bytes(got) = volume.execute(read(100, 4000)).await.unwrap() else {
                panic!()
            };
            assert_eq!(got, data[100..4100]);
            camera.lock().unwrap().heap_block
        };
        assert!(block.is_some());
        let write = Request::WriteAt {
            path: "A:\\OLD.BIN".into(),
            offset: 50,
            data: payload(6000),
        };
        volume.execute(write).await.unwrap();
        assert_eq!(camera.lock().unwrap().heap_block, block, "the same block");
        assert_eq!(
            camera.lock().unwrap().files["A:\\OLD.BIN"][50..],
            payload(6000)
        );
        // Memory reads borrow the E1 source pair, so the query slot goes back for them.
        volume.read_memory(0x1000, 4).await.unwrap();
        volume.execute(read(0, 60)).await.unwrap();
        volume.close().await.unwrap();
        copy_restored(&camera.lock().unwrap());
    })
}

#[test]
fn copy_finds_its_block_after_another_task_allocates() {
    block_on(async {
        let camera = copy_camera();
        camera.lock().unwrap().failure = Some("interposed");
        let (wrote, _) = copy_round_trip(&camera, &copy_profile(), &payload(9000))
            .await
            .unwrap();
        assert!(wrote.heap);
        copy_restored(&camera.lock().unwrap());
    })
}

#[test]
fn copy_finds_its_block_after_another_task_frees() {
    block_on(async {
        for failure in ["top came down", "came down, went up", "came and went"] {
            let camera = copy_camera();
            {
                let mut c = camera.lock().unwrap();
                // Something that looks like the block, but nothing in use follows it.
                let chunk = (LARGE as u32 + 32 + 11) & !7;
                c.put(HEAP + 0x200 + 4, chunk | 1);
                c.put(HEAP_TOP, HEAP + 0x1000);
                c.failure = Some(failure);
            }
            let (wrote, read) = copy_round_trip(&camera, &copy_profile(), &payload(9000))
                .await
                .unwrap();
            assert!(wrote.heap && read.heap, "{failure}");
            assert!(camera.lock().unwrap().heap_block.is_none());
        }
    })
}

#[test]
fn copy_finds_its_block_in_a_busy_heap() {
    block_on(async {
        let (mut heap, mut pool, mut lost) = (0, 0, 0);
        let profile = copy_profile();
        for seed in 1..=20_u64 {
            let camera = copy_camera();
            {
                let mut c = camera.lock().unwrap();
                c.files.insert("A:\\COPY.BIN".into(), payload(700));
                let busy = BusyHeap::new(&mut c, seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
                c.busy_heap = Some(busy);
            }
            let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
                .await
                .unwrap();
            for _ in 0..50 {
                let request = Request::Read {
                    path: "A:\\COPY.BIN".into(),
                    max_bytes: 1000,
                    expected_bytes: None,
                };
                let (response, receipt) = copy(&mut session, &profile, request).await.unwrap();
                assert!(matches!(response, Response::Bytes(data) if data == payload(700)));
                if receipt.heap_lost {
                    lost += 1;
                    break;
                }
                if receipt.heap { heap += 1 } else { pool += 1 }
            }
        }
        println!(
            "busy heap: {heap} copies in the heap block, {pool} in the pool, {lost} blocks lost"
        );
        // This heap is far busier, and has 1,024 request sizes instead of 16,384. A wrong
        // block fails in `free` above; a lost one has to stay rare.
        assert!(lost * 200 < heap, "{lost} of {heap}");
        assert!(pool * 5 < heap, "{pool} against {heap}");
    })
}

#[test]
fn without_heap_room_or_an_upload_transport_the_pool_block_does_the_work() {
    block_on(async {
        let data = payload(9000);
        // The heap is nearly full, already larger than the request, or refuses.
        for (top, failure) in [
            (HEAP + 0x6000, None),
            (HEAP + 0xb000, None),
            (HEAP + 0x400, Some("heap refuses")),
        ] {
            let camera = copy_camera();
            {
                let mut c = camera.lock().unwrap();
                c.put(HEAP_TOP, top);
                c.failure = failure;
            }
            let (wrote, read) = copy_round_trip(&camera, &copy_profile(), &data)
                .await
                .unwrap();
            assert!(!wrote.heap && !read.heap && !wrote.heap_lost);
            assert_eq!(wrote.buffer_bytes, 64);
            copy_restored(&camera.lock().unwrap());
        }
        // Another allocator than the located one is never called.
        let mut other = copy_profile();
        heap(&mut other, |heap| {
            heap.as_mut().unwrap().code_checks[0].sha256 = "0".repeat(64);
        });
        let camera = copy_camera();
        camera.lock().unwrap().busy_heap = None;
        let (wrote, read) = copy_round_trip(&camera, &other, &data).await.unwrap();
        assert!(!wrote.heap && !read.heap);
        copy_restored(&camera.lock().unwrap());
        // No transport: the file goes as memory writes, still in large calls.
        let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
            .await
            .unwrap();
        let write = Request::Write {
            path: "A:\\COPY.BIN".into(),
            data: data.clone(),
        };
        let (_, wrote) = execute_with_receipt(&mut session, limits(), &copy_profile(), None, write)
            .await
            .unwrap();
        assert!(wrote.heap);
        assert_eq!((wrote.uploaded, wrote.cpu_written), (0, 9000));
        assert_eq!(camera.lock().unwrap().files["A:\\COPY.BIN"], data);
        copy_restored(&camera.lock().unwrap());
    })
}

#[test]
fn upload_bytes_lost_on_the_way_never_reach_a_file() {
    block_on(async {
        let camera = copy_camera();
        camera.lock().unwrap().failure = Some("upload lost");
        let error = copy_round_trip(&camera, &copy_profile(), &payload(9000))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("control read"), "{error}");
        copy_restored(&camera.lock().unwrap());
    })
}

#[test]
fn heap_facts_need_pinned_routines_and_a_top_cell_outside_the_heap() {
    type Change = fn(&mut StockHeap);
    let changes: [Change; 6] = [
        |h| h.end = h.begin,
        |h| h.top_cell = h.begin + 4,
        |h| h.top_cell += 1,
        |h| h.malloc = 0x9240,
        |h| h.code_checks.clear(),
        |h| h.code_checks[1].sha256.truncate(63),
    ];
    for (i, change) in changes.into_iter().enumerate() {
        let mut p = copy_profile();
        heap(&mut p, |heap| change(heap.as_mut().unwrap()));
        assert!(p.validate().is_err(), "{i}");
    }
}

/// Start a call that never reports back, and let the client disappear while it waits.
async fn abandon(camera: &Arc<Mutex<Camera>>) {
    let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
        .await
        .unwrap();
    camera.lock().unwrap().failure = Some("never reports");
    let profile = copy_profile();
    let request = Request::Read {
        path: "A:\\OLD.BIN".into(),
        max_bytes: 10,
        expected_bytes: None,
    };
    let running = copy(&mut session, &profile, request);
    assert!(futures_lite::future::poll_once(running).await.is_none());
    // Dropped between two exchanges: nothing may follow on this connection.
    assert_eq!(
        session.state(),
        crate::ff80::SessionState::CompletionUnknown
    );
    drop(session);
    let mut c = camera.lock().unwrap();
    c.failure = None;
    c.opened = None;
    assert_eq!(c.word(SLOT), 0x9000, "the slot stays borrowed");
    assert_eq!(c.word(REQUEST), 0);
}

#[test]
fn the_next_client_gives_back_a_slot_its_predecessor_left_borrowed() {
    block_on(async {
        for late in [false, true] {
            let camera = copy_camera();
            abandon(&camera).await;
            // The call reports while the next client is already looking, or before.
            let reporting = camera.clone();
            let report = move || reporting.lock().unwrap().put(STATUS, 6);
            let thread = if late {
                Some(std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(60));
                    report()
                }))
            } else {
                report();
                None
            };
            copy_round_trip(&camera, &copy_profile(), &payload(9000))
                .await
                .unwrap();
            assert!(thread.is_none_or(|thread| thread.join().is_ok()));
            let c = camera.lock().unwrap();
            assert_eq!(c.word(SLOT), 0x8000);
            assert_eq!(c.word(STATUS), 6, "its answer was awaited");
            assert_eq!(c.heap_block, None);
        }
        // Anything but exactly that state is not ours to repair.
        let changes: [(&str, u32, u32); 4] = [
            ("the last request was not taken", REQUEST, 5),
            ("a call is under way", REQUEST + 32, 1),
            ("another callback changed too", TABLE, 0x1234),
            ("another owner's callback", SLOT, 0x9004),
        ];
        for (why, address, word) in changes {
            let camera = copy_camera();
            abandon(&camera).await;
            {
                let mut c = camera.lock().unwrap();
                c.put(STATUS, 0);
                c.put(address, word);
                c.mutations = 0;
            }
            let error = copy_round_trip(&camera, &copy_profile(), &payload(10))
                .await
                .expect_err(why)
                .to_string();
            assert!(error.contains("Service callback table differs"), "{error}");
            assert_eq!(camera.lock().unwrap().mutations, 0, "{why}");
        }
    })
}

fn batch_files(sizes: &[usize]) -> Vec<(String, Vec<u8>)> {
    sizes
        .iter()
        .enumerate()
        .map(|(i, &n)| {
            let data = payload(n + i).split_off(i);
            (format!("A:\\MANY{i}.BIN"), data)
        })
        .collect()
}
async fn batch(camera: &Arc<Mutex<Camera>>, request: Request) -> Result<(Response, Receipt)> {
    let mut session = peer_session(Endpoint(camera.clone()), 8192, None).await?;
    copy(&mut session, &copy_profile(), request).await
}

#[test]
fn many_files_share_one_borrow_and_few_transfers() {
    block_on(async {
        // The buffer holds 8192 bytes: several rounds, empty and tiny files, a file that
        // ends on a cache line, and the largest one a batch takes (8064 + 1 + shift).
        let files = batch_files(&[0, 1, 63, 64, 65, 3000, 4097, 0, 2000, 8063, 5, 700]);
        let camera = copy_camera();
        let (response, wrote) = batch(
            &camera,
            Request::WriteMany {
                files: files.clone(),
            },
        )
        .await
        .unwrap();
        assert!(matches!(response, Response::Done) && wrote.heap);
        {
            let c = camera.lock().unwrap();
            for (path, data) in &files {
                assert_eq!(&c.files[path], data, "{path}");
            }
            copy_restored(&c);
        }
        let mut wanted: Vec<_> = files.iter().map(|(p, _)| (p.clone(), 1 << 20)).collect();
        wanted.insert(3, ("A:\\NONE.BIN".into(), 100)); // not on the card
        wanted.push((files[5].0.clone(), 2999)); // one byte over its limit
        wanted.push((files[5].0.clone(), 3000)); // exactly at its limit
        let (response, read) = batch(&camera, Request::ReadMany { files: wanted })
            .await
            .unwrap();
        let Response::Files(mut got) = response else {
            panic!()
        };
        assert!(read.heap);
        assert_eq!(got.pop(), Some(BatchFile::Bytes(files[5].1.clone())));
        assert_eq!(got.pop(), Some(BatchFile::TooLarge));
        assert_eq!(got.remove(3), BatchFile::NotOpened(6));
        assert_eq!(got.len(), files.len());
        for (got, (path, data)) in got.iter().zip(&files) {
            assert_eq!(got, &BatchFile::Bytes(data.clone()), "{path}");
        }
        copy_restored(&camera.lock().unwrap());
    })
}

#[test]
fn an_empty_file_reads_as_empty_and_a_failing_card_does_not() {
    block_on(async {
        let camera = copy_camera();
        {
            let mut c = camera.lock().unwrap();
            c.files.insert("A:\\EMPTY.BIN".into(), Vec::new());
            c.files.insert("A:\\DATA.BIN".into(), payload(500));
        }
        let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
            .await
            .unwrap();
        for (path, data) in [
            ("A:\\EMPTY.BIN", Vec::new()),
            ("A:\\DATA.BIN", payload(500)),
        ] {
            for failure in [None, Some("read error"), None] {
                camera.lock().unwrap().failure = failure;
                let request = Request::Read {
                    path: path.into(),
                    max_bytes: 1000,
                    expected_bytes: None,
                };
                let got = copy(&mut session, &copy_profile(), request).await;
                if failure.is_some() && !data.is_empty() {
                    let error = got.err().unwrap().to_string();
                    assert!(
                        error.contains("SDK read failed") && error.contains("0x1e"),
                        "{error}"
                    );
                    assert!(!error.contains("cleanup"), "{error}");
                } else {
                    let (Response::Bytes(got), _) = got.unwrap() else {
                        panic!()
                    };
                    assert_eq!(got, data);
                }
            }
        }
        camera.lock().unwrap().failure = Some("read error");
        let files = ["A:\\DATA.BIN", "A:\\EMPTY.BIN"].map(|p| (p.to_string(), 1000));
        let (response, _) = batch(
            &camera,
            Request::ReadMany {
                files: files.into(),
            },
        )
        .await
        .unwrap();
        let Response::Files(got) = response else {
            panic!()
        };
        assert_eq!(
            got,
            [BatchFile::NotRead(0x1e), BatchFile::Bytes(Vec::new())]
        );
        copy_restored(&camera.lock().unwrap());
    })
}

#[test]
fn completions_read_while_the_camera_writes_them_are_read_again() {
    block_on(async {
        let files = batch_files(&[0, 1, 700, 3000, 0x1e, 2000]);
        let camera = copy_camera();
        camera.lock().unwrap().half_written = Some(0);
        let write = Request::WriteMany {
            files: files.clone(),
        };
        batch(&camera, write).await.unwrap();
        let wanted = files.iter().map(|(p, _)| (p.clone(), 1 << 20)).collect();
        let (response, _) = batch(&camera, Request::ReadMany { files: wanted })
            .await
            .unwrap();
        let Response::Files(got) = response else {
            panic!()
        };
        for (got, (path, data)) in got.iter().zip(&files) {
            assert_eq!(got, &BatchFile::Bytes(data.clone()), "{path}");
        }
        copy_restored(&camera.lock().unwrap());
        for _ in 0..8 {
            copy_round_trip(&camera, &copy_profile(), &payload(9000))
                .await
                .unwrap();
        }
        // The plain path waits for the same words.
        let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
            .await
            .unwrap();
        for (path, data) in files.iter().filter(|(_, data)| data.len() > 64) {
            let read = Request::Read {
                path: path.clone(),
                max_bytes: 1 << 20,
                expected_bytes: Some(data.len() as u32),
            };
            let got = execute(&mut session, limits(), &profile(), None, read)
                .await
                .unwrap();
            assert!(
                matches!(got, Response::Bytes(got) if got == *data),
                "{path}"
            );
        }
        assert!(camera.lock().unwrap().half_written > Some(100));
    })
}

#[test]
fn a_refused_close_is_reported_and_everything_is_given_back() {
    block_on(async {
        let files = batch_files(&[700, 700]);
        let wanted = files.iter().map(|(p, _)| (p.clone(), 1000)).collect();
        let single = Request::Write {
            path: "A:\\ONE.BIN".into(),
            data: payload(700),
        };
        let camera = copy_camera();
        for (path, data) in &files {
            let mut c = camera.lock().unwrap();
            c.files.insert(path.clone(), data.clone());
        }
        for request in [
            Request::ReadMany { files: wanted },
            Request::WriteMany {
                files: files.clone(),
            },
            single,
        ] {
            camera.lock().unwrap().failure = Some("close refused");
            let error = batch(&camera, request).await.err().unwrap();
            assert!(
                error.to_string().contains("Card close failed: 0xe"),
                "{error}"
            );
            let mut c = camera.lock().unwrap();
            copy_restored(&c);
            c.failure = None;
        }
        let wanted = files.iter().map(|(p, _)| (p.clone(), 1000)).collect();
        batch(&camera, Request::ReadMany { files: wanted })
            .await
            .unwrap();
    })
}

#[test]
fn many_files_take_a_fraction_of_the_exchanges() {
    block_on(async {
        let files = batch_files(&[600; 12]);
        let camera = copy_camera();
        batch(
            &camera,
            Request::WriteMany {
                files: files.clone(),
            },
        )
        .await
        .unwrap();
        let wanted: Vec<_> = files.iter().map(|(p, _)| (p.clone(), 1 << 20)).collect();
        camera.lock().unwrap().exchanges = 0;
        batch(
            &camera,
            Request::ReadMany {
                files: wanted.clone(),
            },
        )
        .await
        .unwrap();
        let together = std::mem::take(&mut camera.lock().unwrap().exchanges);
        let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
            .await
            .unwrap();
        let request = |(path, max_bytes): &(String, u32)| Request::Read {
            path: path.clone(),
            max_bytes: *max_bytes,
            expected_bytes: None,
        };
        for file in &wanted {
            copy(&mut session, &copy_profile(), request(file))
                .await
                .unwrap();
        }
        let single = std::mem::take(&mut camera.lock().unwrap().exchanges);
        for file in &wanted {
            execute(&mut session, limits(), &profile(), None, request(file))
                .await
                .unwrap();
        }
        let plain = camera.lock().unwrap().exchanges;
        println!("12 files: {together} exchanges together, {single} one by one, {plain} plain");
        assert!(together * 2 < single, "{together} against {single}");
        assert!(together * 5 < plain, "{together} against {plain}");
    })
}

#[test]
fn a_failed_batch_gives_everything_back_or_fences() {
    block_on(async {
        let files = batch_files(&[3000, 3000, 3000]);
        let write = || Request::WriteMany {
            files: files.clone(),
        };
        // Bytes lost on the way up: no file has been touched yet.
        let camera = copy_camera();
        camera.lock().unwrap().failure = Some("upload lost");
        let error = batch(&camera, write()).await.err().unwrap();
        assert!(error.to_string().contains("control read"), "{error}");
        {
            let c = camera.lock().unwrap();
            assert!(!c.files.contains_key(&files[0].0));
            copy_restored(&c);
        }
        let camera = copy_camera();
        camera.lock().unwrap().failure = Some("short");
        let error = batch(&camera, write()).await.err().unwrap();
        assert!(error.to_string().contains("short/error write"), "{error}");
        copy_restored(&camera.lock().unwrap());
        // The card keeps other bytes than it was given.
        let camera = copy_camera();
        camera.lock().unwrap().failure = Some("bad card");
        let error = batch(&camera, write()).await.err().unwrap();
        assert!(
            error.to_string().contains("reads back differently"),
            "{error}"
        );
        copy_restored(&camera.lock().unwrap());
        // Also a file that goes by itself is compared with the card.
        let camera = copy_camera();
        camera.lock().unwrap().failure = Some("bad card");
        let large = Request::WriteMany {
            files: batch_files(&[LARGE]),
        };
        let error = batch(&camera, large).await.err().unwrap();
        assert!(
            error.to_string().contains("reads back differently"),
            "{error}"
        );
        copy_restored(&camera.lock().unwrap());
    })
}

#[test]
fn a_listing_takes_few_exchanges_per_entry() {
    block_on(async {
        let camera = copy_camera();
        for (path, data) in batch_files(&[10; 20]) {
            camera.lock().unwrap().files.insert(path, data);
        }
        let list = Request::List {
            pattern: "A:\\*.*".into(),
        };
        let (Response::Entries(entries), _) = batch(&camera, list).await.unwrap() else {
            panic!()
        };
        assert_eq!(entries.len(), 21);
        let c = camera.lock().unwrap();
        assert!(c.exchanges < 9 * 21, "{}", c.exchanges);
        copy_restored(&c);
    })
}

#[test]
fn many_deletes_share_one_borrow() {
    block_on(async {
        let files = batch_files(&[10; 12]);
        let paths: Vec<_> = files.iter().map(|(p, _)| p.clone()).collect();
        let camera = copy_camera();
        let fill = |failure| {
            let mut c = camera.lock().unwrap();
            c.files.extend(files.iter().cloned());
            c.failure = failure;
            c.exchanges = 0;
        };
        let delete = |paths: &[String]| Request::DeleteMany {
            paths: paths.to_vec(),
        };
        // Missing names count as deleted, also one given twice; other files stay.
        fill(None);
        let mut with_missing = paths.clone();
        with_missing.insert(4, "A:\\NONE.BIN".into());
        with_missing.push(paths[0].clone());
        let (response, receipt) = batch(&camera, delete(&with_missing)).await.unwrap();
        assert!(matches!(
            response,
            Response::Deleted {
                gone: 14,
                refused: None
            }
        ));
        assert!(!receipt.heap, "no large block for a delete");
        let together = {
            let c = camera.lock().unwrap();
            assert!(c.files.keys().eq(["A:\\OLD.BIN"]), "{:?}", c.files.keys());
            copy_restored(&c);
            c.exchanges
        };
        fill(None);
        for path in &paths {
            batch(&camera, Request::Delete { path: path.clone() })
                .await
                .unwrap();
        }
        let single = camera.lock().unwrap().exchanges;
        println!("12 deletes: {together} exchanges together, {single} one by one");
        assert!(together * 3 < single, "{together} against {single}");
        // The camera refuses the fourth file: three are gone, nothing after it is touched.
        fill(Some("unlink refused"));
        let (response, _) = batch(&camera, delete(&paths)).await.unwrap();
        assert!(matches!(
            response,
            Response::Deleted {
                gone: 3,
                refused: Some(0x1e)
            }
        ));
        {
            let c = camera.lock().unwrap();
            assert_eq!(c.files.len(), 1 + 9);
            copy_restored(&c);
        }
        // Success reported, but the file is still there.
        fill(Some("unlink ignored"));
        let error = batch(&camera, delete(&paths)).await.err().unwrap();
        assert!(error.to_string().contains("remains visible"), "{error}");
        copy_restored(&camera.lock().unwrap());
        // A neighbour nobody named goes with it: never a quiet success.
        fill(Some("unlink takes two"));
        let error = batch(&camera, delete(&paths[..5])).await.err().unwrap();
        assert!(
            error.to_string().contains("disappeared (A:\\MANY9.BIN)"),
            "{error}"
        );
        copy_restored(&camera.lock().unwrap());
        // No wildcards, no folder tricks.
        fill(None);
        for bad in [
            "A:\\*.BIN",
            "A:\\MANY?.BIN",
            "A:\\DCIM\\",
            "B:\\X.BIN",
            "A:\\..\\X.BIN",
        ] {
            assert!(batch(&camera, delete(&[bad.to_owned()])).await.is_err());
        }
        assert_eq!(camera.lock().unwrap().files.len(), 1 + 12);
    })
}

#[test]
fn a_lost_callback_in_a_held_operation_fences() {
    block_on(async {
        let camera = copy_camera();
        let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
            .await
            .unwrap();
        camera.lock().unwrap().failure = Some("lost");
        let request = Request::ReadMany {
            files: vec![("A:\\OLD.BIN".into(), 10)],
        };
        let failed = copy(&mut session, &copy_profile(), request).await.is_err();
        assert!(failed);
        let again = execute(
            &mut session,
            limits(),
            &profile(),
            None,
            Request::List {
                pattern: "A:\\*.*".into(),
            },
        )
        .await;
        assert!(again.is_err(), "no further work on an uncertain session");
    })
}

#[test]
fn the_x_t4_catalog_has_the_heap_facts() {
    let mut capability: FirmwareCard = serde_json::from_str(include_str!(
        "../../../../../catalog/firmware/xt4/2.12/card-files.generated.json"
    ))
    .unwrap();
    capability.validate().unwrap();
    heap(&mut capability, |heap| {
        let heap = heap.as_ref().expect("located heap");
        assert_eq!(heap.end - heap.begin, 2 << 20);
    });
}

#[test]
fn a_fenced_volume_gives_back_the_slot_and_the_heap_block() {
    block_on(async {
        // A scan that fails leaves the stock cursor open; a refused close does not.
        for (failure, pool_kept) in [("scan refused", true), ("close refused", false)] {
            let camera = copy_camera();
            {
                let mut c = camera.lock().unwrap();
                c.files.insert("A:\\COPY.BIN".into(), payload(9000));
                c.files.insert("A:\\OTHER.BIN".into(), payload(9));
            }
            let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
                .await
                .unwrap();
            let profile = copy_profile();
            let mut volume = Volume::attach(&mut session, limits(), &profile, None, None)
                .await
                .unwrap();
            let read = Request::ReadAt {
                path: "A:\\COPY.BIN".into(),
                offset: 0,
                size: 9000,
            };
            volume.execute(read).await.unwrap();
            assert!(camera.lock().unwrap().heap_block.is_some());
            camera.lock().unwrap().failure = Some(failure);
            let list = || Request::ReadDirectory {
                path: "A:\\".into(),
            };
            assert!(volume.execute(list()).await.is_err());
            let error = volume.execute(list()).await.err().unwrap().to_string();
            assert!(error.contains("fenced"), "{error}");
            volume.close().await.unwrap_err();
            let c = camera.lock().unwrap();
            assert_eq!(c.word(SLOT), 0x8000, "{failure}");
            assert_eq!(c.heap_block, None, "{failure}");
            assert_eq!(c.allocated, pool_kept, "{failure}");
        }
    })
}

/// An upload the camera refuses after some of it arrived.
struct Refusing(Option<Error>);
impl BufferIo for Refusing {
    fn admits_write(&self, _: u32, size: u32, _: u32) -> bool {
        size > 0
    }
    fn write_owned<'a>(
        &'a mut self,
        session: &'a mut Session,
        address: u32,
        data: &'a [u8],
        _: u32,
    ) -> crate::emulator::EndpointFuture<'a, Result<bool>> {
        Box::pin(async move {
            let some = &data[..data.len().min(8)];
            write_range(session, Address(address), some, limits()).await?;
            Err(self.0.take().expect("tried once"))
        })
    }
    fn admits(&self, _: u32, _: u32) -> bool {
        false
    }
    fn read<'a>(
        &'a mut self,
        _: &'a mut Session,
        _: u32,
        _: u32,
    ) -> crate::emulator::EndpointFuture<'a, Result<Vec<u8>>> {
        unreachable!("no reads admitted")
    }
}

#[test]
fn a_refused_upload_falls_back_to_memory_writes_and_touches_no_file_before() {
    block_on(async {
        let camera = copy_camera();
        let old = payload(77);
        camera
            .lock()
            .unwrap()
            .files
            .insert("A:\\COPY.BIN".into(), old.clone());
        let data = payload(2 * LARGE + 5);
        for refused in [false, true] {
            let mut io = Refusing(Some(if refused {
                Error::DeviceStatus {
                    command: 0x760001,
                    primary: 9,
                    secondary: 3,
                }
            } else {
                fail("Upload destination changed owner")
            }));
            let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
                .await
                .unwrap();
            let write = Request::Write {
                path: "A:\\COPY.BIN".into(),
                data: data.clone(),
            };
            let result = execute_with_receipt(
                &mut session,
                limits(),
                &copy_profile(),
                Some(&mut io),
                write,
            )
            .await;
            let c = camera.lock().unwrap();
            if refused {
                let (_, receipt) = result.unwrap();
                assert_eq!(
                    (receipt.uploaded, receipt.cpu_written),
                    (0, data.len() as u64)
                );
                assert_eq!(c.files["A:\\COPY.BIN"], data);
            } else {
                assert!(result.is_err());
                assert_eq!(c.files["A:\\COPY.BIN"], old, "not touched yet");
            }
            copy_restored(&c);
        }
    })
}

#[test]
fn a_group_takes_files_larger_than_its_buffer() {
    block_on(async {
        for heap_facts in [true, false] {
            let camera = copy_camera();
            let mut profile = copy_profile();
            if !heap_facts {
                heap(&mut profile, |heap| *heap = None);
            }
            // The buffer holds 32768 or 64 bytes.
            let files = batch_files(&[5, 40_000, 64, 63, 65, 128, 0, 70_000]);
            for request in [
                Request::WriteMany {
                    files: files.clone(),
                },
                Request::ReadMany {
                    files: files
                        .iter()
                        .map(|(p, d)| (p.clone(), d.len() as u32))
                        .collect(),
                },
            ] {
                let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
                    .await
                    .unwrap();
                let (response, receipt) = copy(&mut session, &profile, request).await.unwrap();
                assert_eq!(receipt.heap, heap_facts);
                if let Response::Files(got) = response {
                    for (got, (path, data)) in got.iter().zip(&files) {
                        assert!(matches!(got, BatchFile::Bytes(b) if b == data), "{path}");
                    }
                } else {
                    let c = camera.lock().unwrap();
                    assert!(files.iter().all(|(path, data)| c.files[path] == *data));
                }
                copy_restored(&camera.lock().unwrap());
            }
            // One byte less than the file has is still too large.
            let request = Request::ReadMany {
                files: files
                    .iter()
                    .map(|(p, d)| (p.clone(), (d.len() as u32).max(1) - 1))
                    .collect(),
            };
            let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
                .await
                .unwrap();
            let (response, _) = copy(&mut session, &profile, request).await.unwrap();
            let Response::Files(got) = response else {
                panic!("files")
            };
            for (got, (path, data)) in got.iter().zip(&files) {
                assert_eq!(
                    matches!(got, BatchFile::TooLarge),
                    !data.is_empty(),
                    "{path}"
                );
            }
            copy_restored(&camera.lock().unwrap());
        }
        let twice = vec![
            ("A:\\ONE.BIN".to_string(), payload(3)),
            ("A:\\one.bin".to_string(), payload(4)),
        ];
        let camera = copy_camera();
        let error = batch(&camera, Request::WriteMany { files: twice }).await;
        assert!(error.err().unwrap().to_string().contains("twice"));
    })
}

#[test]
fn a_name_the_listing_cannot_give_costs_nothing_but_the_listing() {
    block_on(async {
        let camera = copy_camera();
        for name in ["A:\\AAA.BIN", "A:\\BAD\u{1}.BIN", "A:\\ZZZ.BIN"] {
            camera.lock().unwrap().files.insert(name.into(), payload(9));
        }
        let mut session = peer_session(Endpoint(camera.clone()), 8192, None)
            .await
            .unwrap();
        let profile = copy_profile();
        let mut volume = Volume::attach(&mut session, limits(), &profile, None, None)
            .await
            .unwrap();
        let list = Request::ReadDirectory {
            path: "A:\\".into(),
        };
        let error = volume.execute(list).await.err().unwrap().to_string();
        assert!(error.contains("Invalid SDK directory name"), "{error}");
        // The same transaction goes on, and ends as if nothing had happened.
        let read = Request::ReadAt {
            path: "A:\\ZZZ.BIN".into(),
            offset: 0,
            size: 9,
        };
        assert!(
            matches!(volume.execute(read).await.unwrap(), Response::Bytes(b) if b == payload(9))
        );
        volume.close().await.unwrap();
        copy_restored(&camera.lock().unwrap());
    })
}
