//! A large buffer from the stock heap, for transfers that would take many calls through
//! the small pool block. Only stock code runs: the firmware's own `malloc` and `free`.
use super::*;
use fujimod_catalog_card::StockHeap;

/// Room to align the file bytes to a cache line.
const SLACK: u32 = 32;

/// File bytes per stock call: at most half of the heap, a power of two, and no more than
/// one E1 transfer moves. An eighth of the heap stays available to the firmware.
fn buffer_bytes(heap: &StockHeap) -> u32 {
    match (heap.end - heap.begin) / 2 {
        0 => 0,
        half => (1 << half.ilog2()).min(1 << 20),
    }
}
/// How many different request sizes there are, 8 bytes apart: a power of two, and for a
/// 1 MiB buffer up to an eighth more than the buffer.
fn sizes(buffer: u32) -> u32 {
    1 << (buffer / 64).max(1024).ilog2()
}

/// A number below `count` (a power of two): no repeat for `count` calls, neighbours in
/// time far apart, and a start that differs between runs.
fn request_number(count: u32) -> u32 {
    use std::sync::{
        OnceLock,
        atomic::{AtomicU32, Ordering},
    };
    static START: OnceLock<u32> = OnceLock::new();
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let start = START.get_or_init(|| {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        now.map_or(0, |now| {
            (now.as_micros() as u32).wrapping_mul(0x9e37_79b9) >> 8
        })
    });
    let step = (count as u64 * 5 / 8) as u32 | 1;
    let calls = NEXT.fetch_add(1, Ordering::Relaxed);
    start.wrapping_add(calls.wrapping_mul(step)) % count
}

impl Sdk<'_, '_> {
    /// Before moving `bytes` file bytes, of which `at_once` must fit the buffer together:
    /// take a large block when it saves calls and the firmware has one to give. Without
    /// it everything works the same through the pool block, in more calls.
    pub(super) async fn make_room(&mut self, bytes: u64, at_once: u64) -> Result<()> {
        let chunk = u64::from(self.chunk);
        let Some(heap) = &self.p.heap else {
            return Ok(());
        };
        let buffer = buffer_bytes(heap);
        // Finding and returning a block costs about as much as two pool-sized calls.
        if self.heap_tried || buffer <= self.chunk || bytes <= 2 * chunk && at_once <= chunk {
            return Ok(());
        }
        self.heap_tried = true;
        // A camera whose allocator is not the stock one keeps the pool block.
        if self.stock_heap(heap).await? {
            self.take_block(heap, buffer).await?;
        }
        Ok(())
    }

    /// Whether the allocator's code is unchanged; read once per connection.
    async fn stock_heap(&mut self, heap: &StockHeap) -> Result<bool> {
        let proof = digest(heap);
        if let Some(passed) = self.host.session.proof(&proof) {
            return Ok(passed);
        }
        let mut passed = true;
        for check in &heap.code_checks {
            let code = self
                .host
                .read(
                    check
                        .address
                        .try_into()
                        .map_err(|_| Error::AddressOverflow)?,
                    check.size.try_into().map_err(|_| Error::InvalidLength)?,
                )
                .await?;
            if format!("{:x}", Sha256::digest(code)) != check.sha256 {
                passed = false;
                break;
            }
        }
        self.host.session.set_proof(proof, passed);
        Ok(passed)
    }

    /// The dispatcher drops return values, so the block is looked for in the heap, while
    /// other tasks go on allocating and freeing between any two exchanges. Size words of
    /// earlier blocks stay behind in free memory and look like live ones, so each request
    /// has its own size.
    async fn take_block(&mut self, heap: &StockHeap, buffer: u32) -> Result<()> {
        let reserve = (heap.end - heap.begin) / 8;
        let bytes = buffer + SLACK + 8 * request_number(sizes(buffer));
        let chunk = (bytes + 11) & !7;
        let mut tries = 0;
        loop {
            let top = self.host.word(heap.top_cell).await?;
            if top.is_multiple_of(8)
                && top >= heap.begin
                && top - heap.begin < chunk
                && u64::from(top) + u64::from(chunk) + u64::from(reserve) <= u64::from(heap.end)
            {
                break;
            }
            // Something of another task may sit above the block just freed: it goes soon.
            tries += 1;
            if tries == 3 {
                return Ok(());
            }
            futures_timer::Delay::new(Duration::from_millis(20)).await;
        }
        self.call(heap.malloc, &[bytes]).await?;
        for near in [true, true, true, true, false] {
            let top = self.host.word(heap.top_cell).await?;
            // The block fits below the top from now on, or there is none.
            if top < heap.begin || top - heap.begin < chunk {
                return Ok(());
            }
            if let Some(at) = self.find_block(heap, chunk, top, near).await? {
                self.block = Some(at + 8);
                self.chunk = buffer;
                self.receipt.heap = true;
                return Ok(());
            }
        }
        self.receipt.heap_lost = true;
        Ok(())
    }

    /// The chunk with this request's size below the new top. The heap in use before was
    /// smaller than the request, so no free bin could hold it: it was cut at the top.
    /// Usually it ends right there; what other tasks allocated since then lies above it.
    async fn find_block(
        &mut self,
        heap: &StockHeap,
        chunk: u32,
        top: u32,
        near: bool,
    ) -> Result<Option<u32>> {
        let last = top - chunk;
        let begin = (heap.begin + 7) & !7;
        let low = if near {
            last.saturating_sub(4096).max(begin)
        } else {
            begin
        };
        let mut high = last + 8;
        let mut found: Option<(u32, u32, u32)> = None;
        while high > found.map_or(low, |(at, ..)| at.saturating_sub(1024).max(begin)) {
            let from = high.saturating_sub(256).max(begin);
            let raw = self.host.read(from, high - from).await?;
            for offset in (0..high - from).step_by(8).rev() {
                let at = from + offset;
                let head = u32_at(&raw, offset as usize + 4);
                if head & !3 != chunk {
                    continue;
                }
                // A word left behind can lie above the block's own, inside the block, or
                // below it. Never guess between two: a lost block costs speed, a wrong
                // one the heap.
                if found.is_some() {
                    return Ok(None);
                }
                found = Some((at, head, u32_at(&raw, offset as usize)));
            }
            high = from;
        }
        Ok(match found {
            Some((at, head, before)) if self.is_live(heap, at, head, before).await? => Some(at),
            _ => None,
        })
    }

    /// The bookkeeping around a block in use: the size word behind it says so, and its
    /// own says whether the chunk before it is in use, or free with the size noted here.
    async fn is_live(&mut self, heap: &StockHeap, at: u32, head: u32, before: u32) -> Result<bool> {
        let behind = at + (head & !3);
        let next = self.host.word(behind + 4).await?;
        let size = next & !3;
        if next & 1 == 0 || size < 16 || size > heap.end.saturating_sub(behind) {
            return Ok(false);
        }
        match head & 3 {
            1 => Ok(true),
            0 if before >= 16 && before.is_multiple_of(8) && before <= at - heap.begin => {
                Ok(self.host.word(at - before + 4).await? == before | 1)
            }
            _ => Ok(false),
        }
    }

    pub(super) async fn free_block(&mut self) -> Result<()> {
        if let (Some(block), Some(heap)) = (self.block, &self.p.heap) {
            self.call(heap.free, &[block]).await?;
            self.block = None;
        }
        Ok(())
    }
}
