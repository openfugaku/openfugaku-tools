//! Optional, located card access. A missing document means unavailable.
pub use fujimod_catalog_bulk::{CmdCallback, CodeCheck, WordValue};
use serde::{Deserialize, Serialize};

pub const SCHEMA_URI: &str = "https://fujimod.com/schemas/card-files.generated.schema.json";

/// The smallest provider arena the runtime-install mechanism places: a provider
/// image needs room for the stub and its own state, so a smaller arena is
/// refused as too small.
const MINIMUM_RUNTIME_ARENA_BYTES: u32 = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    all(target_arch = "wasm32", not(target_os = "emscripten")),
    derive(tsify::Tsify),
    tsify(missing_as_null)
)]
#[serde(deny_unknown_fields)]
pub struct FirmwareCard {
    #[serde(rename = "$schema")]
    pub schema_uri: String,
    pub schema: u32,
    pub firmware_id: String,
    pub product: String,
    pub internal_version: String,
    pub code_checks: Vec<CodeCheck>,
    pub mechanism: Mechanism,
    /// Optional owned service used when the stock interface cannot implement
    /// the complete file namespace. The client supplies its compiled helper.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<QueryService>,
    /// Stock RAM that is nonzero from the shutter press until the photo files
    /// are written, or while a UI mode change is pending. Clients wait for
    /// every byte to read zero before starting card work; an empty list means
    /// the body declares no such state.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capture_busy: Vec<BusyRange>,
}

/// Stock RAM that is busy while any byte reads nonzero.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    all(target_arch = "wasm32", not(target_os = "emscripten")),
    derive(tsify::Tsify)
)]
#[serde(deny_unknown_fields)]
pub struct BusyRange {
    pub name: String,
    pub address: u32,
    pub size: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    all(target_arch = "wasm32", not(target_os = "emscripten")),
    derive(tsify::Tsify)
)]
#[serde(deny_unknown_fields)]
pub struct QueryService {
    pub allocate: u32,
    pub release: u32,
    /// Stock code that holds the 32-byte allocation call stub during setup:
    /// a routine only the diagnostic query selector calls, so it never runs
    /// while setup borrows the selector's callback slot. Its bytes are
    /// checked before the stub replaces them and restored afterwards.
    pub bootstrap: CodeCheck,
    pub cache_clean: u32,
    pub instruction_invalidate: u32,
    pub barrier: u32,
    pub instruction_barrier: u32,
    pub worker_slots: u32,
    /// Stock file, dispatch, and cursor entrypoints in the helper ABI's order.
    pub functions: Vec<u32>,
    pub checks: Vec<CodeCheck>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    all(target_arch = "wasm32", not(target_os = "emscripten")),
    derive(tsify::Tsify)
)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Mechanism {
    /// An installed file service, discovered by its FIL1 descriptor. The
    /// descriptor, pointers and build identity are checked on every operation.
    Mailbox {
        search_address: u32,
        search_bytes: u32,
        address_alias: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        build: Option<u32>,
    },
    /// Existing asynchronous file SDK, invoked through a stock dispatcher.
    StockSdk(Box<StockSdk>),
    /// An installed AArch64 provider (a runtime-install image) drives the stock
    /// file layer through the guarded stock CMD callback. The arena is the
    /// reserved RAM the provider owns; the callback, its data-cache clean and
    /// the checked stock code around it come from the body's runtime facts.
    Xp5Runtime(Box<Xp5Runtime>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    all(target_arch = "wasm32", not(target_os = "emscripten")),
    derive(tsify::Tsify)
)]
#[serde(deny_unknown_fields)]
pub struct StockSdk {
    pub callback_table_pointer: u32,
    pub callback_offset: u32,
    pub stock_callback: u32,
    pub table_bytes: u32,
    pub table_sha256: String,
    pub query_output: u32,
    /// Optional checked E1 source pair. Each read borrows and restores it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bulk_source: Option<u32>,
    /// The stock C heap, when it was located: large transfers borrow a buffer there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heap: Option<StockHeap>,
    pub dispatcher: u32,
    pub request: u32,
    pub completion: u32,
    pub status: u32,
    pub value: u32,
    pub error: u32,
    pub pool_id: u32,
    pub pool_begin: u32,
    pub pool_bytes: u32,
    pub allocate: u32,
    pub release: u32,
    pub cache: u32,
    pub sdk_table_cell: u32,
    pub sdk_table: u32,
    pub drive_map: u32,
    pub ui_address: u32,
    pub normal_ui: u32,
    /// Width in bytes of the mode value at `ui_address` (1, 2 or 4); the word
    /// read there is masked to it, since a narrow mode shares its word with
    /// other state. Absent means 4.
    #[serde(
        default = "default_ui_mode_bytes",
        skip_serializing_if = "is_default_ui_mode_bytes"
    )]
    pub ui_mode_bytes: u32,
    pub open: u32,
    pub read: u32,
    pub write: u32,
    pub close: u32,
    pub seek: u32,
    pub unlink: u32,
    /// The SDK request sender takes a persistent command descriptor in RAM.
    pub send: u32,
    pub list_first_code: u16,
    pub list_next_code: u16,
    pub directory_first_code: u16,
    pub directory_next_code: u16,
    pub receiver_cell: u32,
    pub directory_context_bytes: u32,
    pub directory_attribute_offset: u32,
    pub directory_size_offset: u32,
    /// Width of the checked SDK size field, independent of adjacent metadata.
    pub directory_size_bytes: u32,
    pub chunk_bytes: u32,
    pub end_of_directory_status: u32,
}

/// The stock C heap: its `malloc(bytes)` and `free(pointer)`, and where the allocator
/// (dlmalloc, as in newlib) keeps its top chunk. A chunk's size word lies 4 bytes in,
/// with bit 0 set while the chunk before it is in use; its bytes start 8 bytes in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    all(target_arch = "wasm32", not(target_os = "emscripten")),
    derive(tsify::Tsify)
)]
#[serde(deny_unknown_fields)]
pub struct StockHeap {
    pub malloc: u32,
    pub free: u32,
    /// Address of the word that points at the top chunk.
    pub top_cell: u32,
    pub begin: u32,
    pub end: u32,
    /// The allocator's routines and what they call. A camera where these differ keeps
    /// the pool buffer.
    pub code_checks: Vec<CodeCheck>,
}

/// X-Processor 5 card access through an installed runtime-install provider. The
/// provider owns `arena_bytes` of reserved RAM at `arena_address`. The host
/// enters it through the shared stock command-callback contract, which the
/// installer wraps and restores around each operation. `build` identifies the
/// installed image; the checks pin the stock code the installer relies on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    all(target_arch = "wasm32", not(target_os = "emscripten")),
    derive(tsify::Tsify)
)]
#[serde(deny_unknown_fields)]
pub struct Xp5Runtime {
    pub arena_address: u32,
    pub arena_bytes: u32,
    pub build: u32,
    pub callback: CmdCallback,
    pub code_checks: Vec<CodeCheck>,
}

fn default_ui_mode_bytes() -> u32 {
    4
}
fn is_default_ui_mode_bytes(bytes: &u32) -> bool {
    *bytes == 4
}

impl StockSdk {
    /// Mask selecting the mode value within the word at `ui_address`.
    pub fn ui_mode_mask(&self) -> u32 {
        match self.ui_mode_bytes {
            1 => 0xff,
            2 => 0xffff,
            _ => u32::MAX,
        }
    }
}

impl FirmwareCard {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_uri != SCHEMA_URI
            || self.schema != 1
            || self.firmware_id.is_empty()
            || self.product.trim().is_empty()
            || self.internal_version.is_empty()
        {
            return Err("Invalid card capability identity".into());
        }
        let heap = match &self.mechanism {
            Mechanism::StockSdk(p) => p.heap.as_ref(),
            Mechanism::Mailbox { .. } | Mechanism::Xp5Runtime(_) => None,
        };
        let mechanism_checks: &[CodeCheck] = match &self.mechanism {
            Mechanism::Xp5Runtime(runtime) => &runtime.code_checks,
            _ => &[],
        };
        for c in self
            .code_checks
            .iter()
            .chain(mechanism_checks)
            .chain(heap.into_iter().flat_map(|heap| &heap.code_checks))
        {
            if c.size == 0
                || c.address
                    .checked_add(c.size)
                    .is_none_or(|end| end > 1u64 << 32)
                || c.sha256.len() != 64
                || !c.sha256.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err("Invalid card code check".into());
            }
        }
        if let Some(heap) = heap {
            let pinned = |routine: u32| {
                heap.code_checks
                    .iter()
                    .any(|c| (c.address..c.address + c.size).contains(&u64::from(routine)))
            };
            if heap.begin >= heap.end
                || heap.top_cell % 4 != 0
                || (heap.begin..heap.end).contains(&heap.top_cell)
                || !pinned(heap.malloc)
                || !pinned(heap.free)
            {
                return Err("Invalid stock heap".into());
            }
        }
        if let Some(service) = &self.service {
            if service.checks.iter().any(|c| {
                c.size == 0
                    || c.address
                        .checked_add(c.size)
                        .is_none_or(|end| end > 1u64 << 32)
                    || c.sha256.len() != 64
                    || !c.sha256.bytes().all(|b| b.is_ascii_hexdigit())
            }) {
                return Err("Invalid owned file-service code check".into());
            }
            if !matches!(
                self.mechanism,
                Mechanism::Mailbox {
                    address_alias: 0x40000000,
                    ..
                }
            ) || service.functions.len() != 20
                || service.functions.iter().any(|n| *n == 0 || n % 4 != 0)
                || service.bootstrap.address % 4 != 0
                || service.bootstrap.size < 32
                || service
                    .bootstrap
                    .address
                    .checked_add(service.bootstrap.size)
                    .is_none_or(|end| end > 1u64 << 32)
                || service.bootstrap.sha256.len() != 64
                || !service
                    .bootstrap
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit())
                || service.worker_slots == 0
                || service.worker_slots % 4 != 0
            {
                return Err("Invalid owned file-service contract".into());
            }
            for address in [
                service.allocate,
                service.release,
                service.cache_clean,
                service.instruction_invalidate,
                service.barrier,
                service.instruction_barrier,
            ]
            .into_iter()
            .chain(
                service
                    .functions
                    .iter()
                    .copied()
                    .enumerate()
                    .filter(|(i, _)| *i != 15)
                    .map(|(_, a)| a),
            ) {
                if address == 0
                    || address % 4 != 0
                    || !service.checks.iter().any(|c| {
                        c.size > 0
                            && u64::from(address) >= c.address
                            && u64::from(address) < c.address + c.size
                            && c.sha256.len() == 64
                            && c.sha256.bytes().all(|b| b.is_ascii_hexdigit())
                    })
                {
                    return Err("Unpinned owned file-service primitive".into());
                }
            }
        }
        for (i, busy) in self.capture_busy.iter().enumerate() {
            if busy.name.is_empty()
                || busy.size == 0
                || busy.size > 256
                || u64::from(busy.address) + u64::from(busy.size) > 1u64 << 32
                || self.capture_busy[..i].iter().any(|b| b.name == busy.name)
            {
                return Err("Invalid capture busy range".into());
            }
        }
        match &self.mechanism {
            Mechanism::Mailbox {
                search_address,
                search_bytes,
                address_alias,
                ..
            } => {
                if search_address % 32 != 0
                    || *search_bytes < 64
                    || *search_bytes > 16 * 1024 * 1024
                    || *address_alias != 0 && !address_alias.is_power_of_two()
                    || search_address & address_alias != 0
                    || u64::from(*search_address | *address_alias) + u64::from(*search_bytes)
                        > 1u64 << 32
                {
                    return Err("Invalid file-service reservation".into());
                }
            }
            Mechanism::StockSdk(p) => {
                if p.bulk_source
                    .is_some_and(|source| source != p.query_output || p.chunk_bytes % 32 != 0)
                {
                    return Err(
                        "E1 card source does not match the checked query output pair".into(),
                    );
                }
                let capacity = u64::from(p.chunk_bytes) + 544;
                if p.chunk_bytes == 0
                    || p.chunk_bytes > 1024 * 1024
                    || u64::from(p.pool_bytes) < capacity
                    || u64::from(p.pool_begin) + u64::from(p.pool_bytes) > u64::from(u32::MAX)
                    || p.table_bytes < 4
                    || p.table_bytes > 4096
                    || u64::from(p.callback_offset) + 4 > u64::from(p.table_bytes)
                    || !matches!(p.ui_mode_bytes, 1 | 2 | 4)
                    || p.normal_ui & !p.ui_mode_mask() != 0
                    || p.directory_context_bytes < 48
                    || p.directory_context_bytes > 256
                    || p.directory_attribute_offset >= p.directory_context_bytes
                    || !matches!(p.directory_size_bytes, 4 | 8)
                    || u64::from(p.directory_size_offset) + u64::from(p.directory_size_bytes)
                        > u64::from(p.directory_context_bytes)
                {
                    return Err("Invalid stock card SDK geometry".into());
                }
                let ranges = [
                    (p.request, 36u64),
                    (p.query_output, 8),
                    (p.status, 4),
                    (p.value, 4),
                    (p.error, 4),
                ];
                for (i, &(a, n)) in ranges.iter().enumerate() {
                    if a % 4 != 0 || u64::from(a) + n > 1u64 << 32 {
                        return Err("Invalid stock card RAM range".into());
                    }
                    for &(b, m) in &ranges[i + 1..] {
                        if u64::from(a) < u64::from(b) + m && u64::from(b) < u64::from(a) + n {
                            return Err("Stock card RAM ranges overlap".into());
                        }
                    }
                    if u64::from(a) < u64::from(p.pool_begin) + u64::from(p.pool_bytes)
                        && u64::from(p.pool_begin) < u64::from(a) + n
                    {
                        return Err("Stock card control range overlaps its pool".into());
                    }
                }
            }
            Mechanism::Xp5Runtime(runtime) => {
                let callback = &runtime.callback;
                // The same callback facts a debug-console restart requires, so the
                // two records cannot disagree on one borrowed command callback.
                if let Err(reason) = callback.validate(0) {
                    return Err(format!(
                        "Invalid X-Processor 5 runtime card geometry: {reason}"
                    ));
                }
                let arena_start = u64::from(runtime.arena_address);
                let arena_end = arena_start + u64::from(runtime.arena_bytes);
                let pinned = |routine: u64| {
                    runtime
                        .code_checks
                        .iter()
                        .any(|c| routine >= c.address && routine < c.address + c.size)
                };
                if runtime.arena_address == 0
                    || runtime.arena_address % 4096 != 0
                    || runtime.arena_bytes < MINIMUM_RUNTIME_ARENA_BYTES
                    || arena_end > 1u64 << 32
                    || runtime.build == 0
                    || callback.data_cache_clean % 4 != 0
                    || callback.slot >= 1u64 << 32
                    || !pinned(callback.stock_callback)
                    || !pinned(callback.data_cache_clean)
                    || !pinned(callback.instruction_cache_sync)
                {
                    return Err("Invalid X-Processor 5 runtime card geometry".into());
                }
                let overlaps =
                    |address: u64, size: u64| address < arena_end && arena_start < address + size;
                if runtime
                    .code_checks
                    .iter()
                    .any(|check| overlaps(check.address, check.size))
                    || overlaps(callback.slot, 8)
                    || overlaps(callback.stub_area, u64::from(callback.stub_bytes))
                {
                    return Err(
                        "X-Processor 5 runtime arena overlaps the code checks, the callback slot or the stub area"
                            .into(),
                    );
                }
            }
        }
        Ok(())
    }
}
