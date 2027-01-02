#![cfg(all(
    feature = "jit",
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]

#[cfg(feature = "a64-system")]
pub mod a64;
mod athumb;
mod ffi;
mod loops;
mod mprofile;
mod rprofile;
mod snapshot;
mod status;

pub use rprofile::Config as RProfileConfig;

use fujimod_emulator_cpu::{
    code::{CodeTracker, Invalidations, TranslatedCodeMegabytes},
    memory::Backing,
    *,
};
use std::any::Any;
use std::cell::{Cell, RefCell, UnsafeCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::Ordering;

#[derive(Clone, Copy)]
enum Mapping {
    Backing {
        bytes: usize,
        permissions: u32,
        ptr: NonNull<u8>,
        canonical_base: u64,
    },
    Mmio {
        bytes: usize,
        callbacks: Mmio,
        project: Option<DeviceReadProjection>,
        shared_id: Option<u16>,
        /// Device offset of the mapping's first byte: nonzero for the part of
        /// a window above a page that `unmap` took out of it.
        bias: u64,
    },
}

impl Mapping {
    fn bytes(self) -> usize {
        match self {
            Self::Backing { bytes, .. } | Self::Mmio { bytes, .. } => bytes,
        }
    }
    /// The same mapping from `delta` bytes in, `bytes` long.
    fn slice(self, delta: usize, bytes: usize) -> Self {
        match self {
            Self::Backing {
                permissions,
                ptr,
                canonical_base,
                ..
            } => Self::Backing {
                bytes,
                permissions,
                // SAFETY: `delta` lies inside the mapped backing.
                ptr: unsafe { NonNull::new_unchecked(ptr.as_ptr().add(delta)) },
                canonical_base: canonical_base + delta as u64,
            },
            Self::Mmio {
                callbacks,
                project,
                shared_id,
                bias,
                ..
            } => Self::Mmio {
                bytes,
                callbacks,
                project,
                shared_id,
                bias: bias + delta as u64,
            },
        }
    }
    fn permissions(self) -> u32 {
        match self {
            Self::Backing { permissions, .. } => permissions,
            Self::Mmio { .. } => 3,
        }
    }
}

const CORTEX_A7_PHYSICAL_LIMIT: u64 = 1u64 << 40;

fn ram_window_end(model: Model, address: u64, physical: u64, bytes: usize) -> Result<u64, String> {
    let limit = if model == Model::CortexA7 {
        CORTEX_A7_PHYSICAL_LIMIT
    } else {
        1u64 << 32
    };
    let end = address
        .checked_add(bytes as u64)
        .ok_or("Dynarmic mapping overflows")?;
    let physical_end = physical
        .checked_add(bytes as u64)
        .ok_or("Dynarmic physical mapping overflows")?;
    if bytes == 0
        || end > limit
        || physical_end > limit
        || !address.is_multiple_of(4096)
        || !bytes.is_multiple_of(4096)
    {
        return Err(if model == Model::CortexA7 {
            "Dynarmic requires a nonempty page-aligned 40-bit Cortex-A7 mapping".into()
        } else {
            "Dynarmic requires a nonempty page-aligned 32-bit mapping".into()
        });
    }
    Ok(end)
}

/// Compiled code and translation tables are found again by the host word
/// that holds them, so a guest word has to be one host word.
fn word_aligned(backing: NonNull<u8>) -> Result<(), String> {
    if backing.addr().get().is_multiple_of(4) {
        Ok(())
    } else {
        Err(format!(
            "Dynarmic requires a RAM backing aligned to 4 bytes, not {backing:p}"
        ))
    }
}

/// Whether the JIT's coprocessor model has no answer for this ARM-encoded
/// coprocessor instruction: CDP, LDC and STC, the unconditional forms, any
/// coprocessor but CP15, and the 64-bit CP15 transfers Unicorn's Cortex-A7
/// core lacks. Unicorn's core refuses these as invalid instructions, which a
/// translation cannot report, so the host step refuses them before the JIT
/// sees them. Conditional CP10/CP11 words (VFP) are the JIT's own; the
/// unconditional ones arrived with ARMv8.
fn coprocessor_unanswered(word: u32, rprofile: bool) -> bool {
    let space = word & 0x0e00_0000 == 0x0c00_0000 || word & 0x0f00_0000 == 0x0e00_0000;
    let coprocessor = (word >> 8) & 15;
    if !space {
        return false;
    }
    if word >> 28 == 15 {
        return true;
    }
    if coprocessor == 10 || coprocessor == 11 {
        return false;
    }
    if coprocessor != 15 {
        return true;
    }
    if word & 0x0f00_0010 == 0x0e00_0010 {
        return false; // MCR, MRC
    }
    if word & 0x0fe0_0000 == 0x0c40_0000 {
        // MCRR, MRRC: TTBR0, TTBR1, PAR, HTTBR; CNTVOFF and the comparators;
        // MRRC: CNTPCT, CNTVCT.
        let (opc1, crm, read) = ((word >> 4) & 15, word & 15, word & (1 << 20) != 0);
        let answered = match crm {
            2 => matches!(opc1, 0 | 1 | 4),
            7 => opc1 == 0,
            14 => matches!(opc1, 2 | 3 | 4 | 6) || read && opc1 <= 1,
            _ => false,
        };
        return rprofile || !answered;
    }
    true
}

extern "C" fn batch_instruction(word: u32) -> u32 {
    let body = word & 0x0fff_ffff;
    if matches!(word & !15, 0xf57ff040 | 0xf57ff050 | 0xf57ff060) {
        return 1;
    }
    if armv7a::data_cache_set_way(word) {
        return 4;
    }
    if armv7a::data_cache_by_address(word) {
        return 14;
    }
    // CPSIE and CPSID without a mode change never switch register banks.
    if matches!(word & !0x1c0, 0xf108_0000 | 0xf10c_0000) && word & 0x1c0 != 0 {
        return 5;
    }
    if word >> 28 != 15
        && (armv7a::mpidr_read(word)
            || (armv7a::cbar_read(word) && word >> 28 == 14)
            || ((word >> 12) & 15 != 15
                && (body & 0x0fff_0fff == 0x0e11_0f10
                    || (body & 0x0fef_0f1f == 0x0e0d_0f10 && matches!((word >> 5) & 7, 1..=4)))))
    {
        return 6;
    }
    if word >> 28 != 15 && body == 0x0320_f000 {
        return 1;
    }
    if armv7a::exclusive_instruction(word) {
        if word == armv7a::CLREX {
            return 12;
        }
        let cond = word >> 28;
        let load = word & (1 << 20) != 0;
        let size_bits = (word >> 21) & 3;
        let rn = (word >> 16) & 15;
        let rd = (word >> 12) & 15;
        let rt = word & 15;
        if cond != 15
            && size_bits != 1
            && rn != 15
            && rd != 15
            && (load || (rt != 15 && rd != rn && rd != rt))
        {
            return 12;
        }
        return 0;
    }
    if word >> 28 != 15 && body == 0x0320_f004 {
        return 15;
    }
    if word >> 28 != 15 && body == 0x0320_f002 {
        return 16;
    }
    if word >> 28 == 15 || armv7a::framework_instruction(word) || loops::is_self_branch(word) {
        return 0;
    }
    if body & 0x0fff_fff0 == 0x0121_f000 && body & 15 != 15 {
        return 13;
    }
    if body & 0x0f00_0e00 == 0x0e00_0a00 {
        if body & 0x0fe0_0f10 == 0x0ee0_0a10
            && (body >> 16) & 15 == 8
            && (word >> 12) & 15 != 15
            && body & 0x00ef_0fff == 0x00e8_0a10
        {
            return 17;
        }
        // VFP data processing. The host step checks FPEXC and the CPACR
        // privilege, so a translation never depends on whether VFP is on.
        return 0;
    }
    if (body & 0x0fff_0fff == 0x010f_0000 && (body >> 12) & 15 != 15)
        || (body & 0x0fff_fff0 == 0x0128_f000 && body & 15 != 15)
        || body & 0x0fff_f000 == 0x0328_f000
    {
        return 1;
    }
    if matches!(
        body & 0x0ff0_03f0,
        0x06e0_0070 | 0x06f0_0070 | 0x06a0_0070 | 0x06b0_0070
    ) || matches!(
        body & 0x0fe0_00f0,
        0x0000_0090 | 0x0020_0090 | 0x0080_0090 | 0x00a0_0090 | 0x00c0_0090 | 0x00e0_0090
    ) || body & 0x0ff0_00f0 == 0x0060_0090
        || matches!(body & 0x0fe0_0070, 0x07e0_0050 | 0x07a0_0050 | 0x07c0_0010)
        || (body & 0x0fd0_f0f0 == 0x0710_f010 && (body >> 16) & 15 != 15)
        || (matches!(body & 0x0fff_0ff0, 0x06bf_0f30 | 0x06bf_0fb0 | 0x06ff_0f30)
            && (body >> 12) & 15 != 15)
    {
        return 1;
    }
    let rn = (word >> 16) & 15;
    let rd = (word >> 12) & 15;
    let pre = body & (1 << 24) != 0;
    let writeback = body & (1 << 21) != 0;
    let unconditional = word >> 28 == 14;
    match (body >> 25) & 7 {
        5 => {
            if word == 0x1aff_fffd {
                7 // A two-instruction BNE loop, subject to the runtime proof.
            } else if loops::is_shift_count_branch(word) {
                9 // A branch that may close a shift-counting loop.
            } else if loops::is_word_fill_branch(word) {
                10 // A branch that may close a counted RAM fill.
            } else if loops::is_doubleword_copy_branch(word) {
                11 // A branch that may close a counted RAM copy.
            } else if word >> 28 != 10 {
                1
            } else if body & 0x0180_0000 == 0x0080_0000 {
                7
            } else {
                1
            }
        }
        2 | 3 => {
            let register_shift = body & (1 << 25) != 0 && body & 16 != 0;
            if !writeback && !register_shift && (pre || (rn != 15 && rd != 15 && rn != rd)) {
                2
            } else if pre && writeback && !register_shift && rn != 15 && rd != 15 && rn != rd {
                3
            } else {
                0
            }
        }
        4 => {
            let registers = body & 0xffff;
            let is_load = body & (1 << 20) != 0;
            if body & (1 << 22) == 0
                && rn != 15
                && registers != 0
                && (!writeback
                    || registers & (1 << rn) == 0
                    || (!is_load && registers.trailing_zeros() == rn))
            {
                3
            } else {
                0
            }
        }
        0 | 1 => {
            let extra_transfer = body & 0x0e00_0090 == 0x0000_0090 && body & 0x60 != 0;
            let single = body & 0x0e10_00d0 != 0x0000_00d0;
            // Dynarmic rejects overlapping writeback before issuing a
            // memory callback. Let the step use the reference ordering.
            if !single && (!pre || writeback) && (rn == rd || rn == rd + 1) {
                return 0;
            }
            if extra_transfer
                && rn != 15
                && (if single { rd != 15 } else { rd < 14 })
                && (pre || !writeback)
            {
                if single && !writeback && (pre || (unconditional && rn != rd)) {
                    // For post-indexing, the transfer address is the old base.
                    // A fault can recover it without a preflight callback.
                    2
                } else {
                    3
                }
            } else if body & 0x0fbf_0fff == 0x010f_0000
                || body & 0x0fb0_fff0 == 0x0120_f000
                || body & 0x0fb0_f000 == 0x0320_f000
                || body & 0x0c10_f000 == 0x0010_f000
                || body & 0x0e00_0090 == 0x0000_0090
            {
                0
            } else {
                1
            }
        }
        _ => 0,
    }
}

/// An A32 word the step path hands to the JIT whatever the processor state:
/// none of the host's own instruction handlers (unprivileged transfers, loop
/// proofs, exclusives, hints, coprocessor and status operations, VFP access)
/// decodes it, and it ends no block. This under-approximates on purpose: a
/// word left out only takes the full sequence of checks.
/// `plain_words_reach_no_host_handler` holds it to every one of them.
fn plain_step_word(word: u32) -> bool {
    if word >> 28 == 15 {
        return false;
    }
    let indexed = word & (1 << 24) != 0;
    let writeback = word & (1 << 21) != 0;
    let flags_into_pc = word & (1 << 20) != 0 && (word >> 12) & 15 == 15;
    match (word >> 25) & 7 {
        0 if word & 0x0190_0000 == 0x0100_0000 => {
            // The miscellaneous space holds MRS, MSR and the like: only BX
            // and BLX by register are plain.
            word & 0x0fff_ffd0 == 0x012f_ff10
        }
        0 if word & 0x90 == 0x90 => {
            if word & 0x60 == 0 {
                // Multiplies; not SWP or the exclusives.
                !indexed
            } else {
                // Halfword, signed and doubleword transfers; not the
                // unprivileged forms.
                indexed || !writeback
            }
        }
        // MOVW and MOVT; not MSR or the hints.
        1 if word & 0x0190_0000 == 0x0100_0000 => !writeback,
        // Data processing; not an exception return.
        0 | 1 => !flags_into_pc,
        2 => indexed || !writeback,
        3 => word & 0x10 == 0 && (indexed || !writeback),
        // Multiple transfers of the current bank.
        4 => word & (1 << 22) == 0,
        // Branches; a backward B may close a loop a proof can advance.
        5 => word & 0x0f80_0000 != 0x0a80_0000,
        _ => false,
    }
}

/// Every decoder the step path consults before the JIT, as one predicate over
/// the word alone: `plain_step_word` must imply it.
#[cfg(any(test, debug_assertions))]
fn plain_word_reaches_no_decoder(word: u32) -> bool {
    word >> 28 != 15
        && !unprivileged_transfer_word(word)
        && !fujimod_emulator_cpu::armv7r::pmu::poll::ClockPoll::is_read(word)
        // A backward B: the loop proofs.
        && word & 0x0f80_0000 != 0x0a80_0000
        && !armv7a::exclusive_instruction(word)
        // WFE, WFI and SEV.
        && !matches!(word & 0x0fff_ffff, 0x0320_f002..=0x0320_f004)
        // Every coprocessor encoding: the PMU, the framework registers, the
        // R-profile and cache operations, FPEXC, and those nothing answers.
        && word & 0x0c00_0000 != 0x0c00_0000
        && !armv7a::framework_instruction(word)
        && !armv7a::mpidr_read(word)
        && !armv7a::cbar_read(word)
        && !armv7a::data_cache_set_way(word)
        && armv7a::stage1_address_translation(word).is_none()
        && !coprocessor_unanswered(word, false)
        && !coprocessor_unanswered(word, true)
        && !armv7a::is_vfp_instruction(word)
        && !armv7a::block_boundary(word)
        // MRS, MSR, an ALU exception return and a user-bank or
        // exception-return multiple transfer: `Core::status_operation`.
        && word & 0x0fbf_0fff != 0x010f_0000
        && word & 0x0fb0_fff0 != 0x0120_f000
        && word & 0x0fb0_f000 != 0x0320_f000
        && !(word & 0x0c10_f000 == 0x0010_f000 && (word & (1 << 25) != 0 || word & 0x90 != 0x90))
        && word & 0x0e40_0000 != 0x0840_0000
}

/// A word or byte transfer `Core::complete_mmio` finishes: one without
/// writeback, a PC destination or big-endian data.
fn plain_transfer(word: u32, cpsr: u32) -> bool {
    word & 0x0d20_0000 == 0x0500_0000 && (word >> 12) & 15 != 15 && cpsr & (1 << 9) == 0
}

fn a32_indexed_transfer(word: u32) -> bool {
    let single = word >> 25 & 7 == 2 || (word >> 25 & 7 == 3 && word & 16 == 0);
    let extra = word & 0x0e00_0090 == 0x0000_0090 && word & 0x60 != 0;
    let writeback = word & (1 << 24) == 0 || word & (1 << 21) != 0;
    word >> 28 != 15 && writeback && (single || extra)
}

/// The base register of a multiple load whose register list contains it.
/// `word` is as fetched: a Thumb instruction has its first halfword low.
fn listed_load_base(thumb: bool, word: u32) -> Option<u32> {
    let (base, list) = if !thumb {
        if word >> 28 == 15 || word & 0x0e50_0000 != 0x0810_0000 {
            return None;
        }
        (word >> 16 & 15, word & 0xffff)
    } else if word & 0xf800 == 0xc800 {
        (word >> 8 & 7, word & 0xff)
    } else if matches!(word & 0xffd0, 0xe890 | 0xe910) {
        (word & 15, word >> 16)
    } else {
        return None;
    };
    (base != 15 && list >> base & 1 != 0).then_some(base)
}

fn unprivileged_transfer_word(word: u32) -> bool {
    let body = word & 0x0fff_ffff;
    let single = body & 0x0c00_0000 == 0x0400_0000;
    let extra = body & 0x0e00_0090 == 0x0000_0090 && body & 0x60 != 0;
    word >> 28 != 15 && body & (1 << 24) == 0 && body & (1 << 21) != 0 && (single || extra)
}

struct FaultHook {
    id: usize,
    callback: unsafe fn(Fault, u64, i32, i64, *mut c_void) -> bool,
    data: *mut c_void,
}

#[derive(Clone, Copy)]
enum GuardedTransfer {
    Start {
        word: u32,
        base: u32,
    },
    Span {
        next: u32,
        remaining: usize,
        pointer: *mut u8,
        canonical: u64,
    },
}

const NATIVE_PAGES_PER_ACCESS: usize = 64;
const NATIVE_SECTIONS_PER_ACCESS: usize = 32;
const NATIVE_SECTION_SHIFT: u32 = 20;
/// When single-instruction blocks are unavailable, step up to this many
/// remaining entries without retrying a native batch. Thumb blocks hold at most 24.
const NATIVE_TAIL_STEPS: u64 = 32;
/// Translation contexts a core numbers before it recycles them. The engine
/// keys translated code by five bits, of which the top one marks the blocks
/// of one instruction that end a budget (`dynarmic_set_single_blocks`).
const TRANSLATION_CONTEXTS: usize = 16;

type TableDescriptors = [Option<(*const [u8; 4], u32)>; 2];

#[derive(Clone, Copy)]
struct NativeSection {
    generation: u64,
    section: u32,
    physical_base: u64,
    descriptor: (*const [u8; 4], u32),
}

#[derive(Clone, Copy)]
struct NativePage {
    generation: u64,
    page: u32,
    physical_page: u64,
    mapped_base: u64,
    mapping: Mapping,
    descriptors: TableDescriptors,
}

#[derive(Clone, Copy)]
struct PreparedMmio {
    callbacks: Mmio,
    offset: u64,
    project: Option<DeviceReadProjection>,
    shared_id: Option<u16>,
}

enum NativeAccess {
    Ram(*mut u8, u64),
    Mmio(PreparedMmio),
}

impl NativePage {
    #[inline]
    fn prepare(self, offset: usize, len: usize, access: Access) -> Option<NativeAccess> {
        let physical = self.physical_page + offset as u64;
        let mapped_offset = usize::try_from(physical.checked_sub(self.mapped_base)?).ok()?;
        let end = mapped_offset.checked_add(len)?;
        match self.mapping {
            Mapping::Backing {
                bytes,
                permissions,
                ptr,
                canonical_base,
            } if end <= bytes => {
                let required = match access {
                    Access::Read => 1,
                    Access::Write => 2,
                    Access::Fetch => 4,
                };
                (permissions & required != 0).then(|| {
                    NativeAccess::Ram(
                        unsafe { ptr.as_ptr().add(mapped_offset) },
                        canonical_base + mapped_offset as u64,
                    )
                })
            }
            Mapping::Mmio {
                bytes,
                callbacks,
                project,
                shared_id,
                bias,
            } if access != Access::Fetch && end <= bytes => {
                Some(NativeAccess::Mmio(PreparedMmio {
                    callbacks,
                    offset: bias + mapped_offset as u64,
                    project,
                    shared_id,
                }))
            }
            _ => None,
        }
    }
}

#[derive(Clone)]
struct BoardExclusive {
    monitors: exclusive::Shared,
    owner: exclusive::Owner,
}

struct NativeReadWindow {
    address: u32,
    generation: u64,
    descriptors: TableDescriptors,
    data: *mut c_void,
    entry_limit: u64,
    value: u64,
    window: ProjectedDeviceWindow,
    additional_reads: u64,
}

/// Multiplicative hash for the host addresses that key the translation
/// bookkeeping. The keys are never attacker chosen, so a keyed hash would only
/// cost time on every translated word.
#[derive(Default)]
struct AddressHasher(u64);

impl std::hash::Hasher for AddressHasher {
    fn finish(&self) -> u64 {
        // The multiply leaves the low bits of an aligned key zero, and the
        // table indexes buckets by the low bits: rotate high bits down.
        self.0.rotate_left(26)
    }
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u64(u64::from(byte));
        }
    }
    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    fn write_usize(&mut self, value: usize) {
        self.write_u64(value as u64);
    }
}

type AddressMap<V> = HashMap<usize, V, std::hash::BuildHasherDefault<AddressHasher>>;

/// Most translated backing words have a single guest address. Allocate a
/// list only when another mapping actually translates the same word.
enum CompiledAddresses {
    One(u32),
    Aliases(Vec<u32>),
}

impl CompiledAddresses {
    fn insert(&mut self, address: u32) {
        match self {
            Self::One(first) if *first != address => {
                *self = Self::Aliases(vec![*first, address]);
            }
            Self::Aliases(addresses) if !addresses.contains(&address) => {
                addresses.push(address);
            }
            _ => {}
        }
    }

    fn addresses(&self) -> &[u32] {
        match self {
            Self::One(address) => std::slice::from_ref(address),
            Self::Aliases(addresses) => addresses,
        }
    }
}

const FAST_READ_HITS: usize = 16;

fn fast_read_slot(address: u32) -> usize {
    (address as usize >> 2) % FAST_READ_HITS
}

/// The fast reads of one polled register, for one access size.
struct FastReadHit {
    /// The `native_generation` of the page lookup that found the register.
    generation: u64,
    address: u32,
    size: usize,
    offset: u64,
    reads: Box<[FastMmioRead]>,
}

/// How long a window worker at WFE polls for a latched event before it
/// leaves to the owner. 60 µs once missed a shutter press.
const WFE_SPIN: std::time::Duration = std::time::Duration::from_micros(20);

/// A window worker at WFE takes a latched event, polling up to `WFE_SPIN`
/// for one before it leaves to the owner.
fn wfe_consume(events: &events::WindowEvents, core: usize) -> bool {
    if events.try_consume(core) {
        return true;
    }
    let until = std::time::Instant::now() + WFE_SPIN;
    loop {
        for _ in 0..64 {
            if events.try_consume(core) {
                return true;
            }
            std::hint::spin_loop();
        }
        if !events.active() || std::time::Instant::now() >= until {
            return false;
        }
    }
}
struct CoreShared {
    thumb_only: bool,
    thumb_observe_stores: Cell<bool>,
    thumb_native_store_guard: Cell<bool>,
    /// The JIT's shared store guard: raised by `store_gate`'s monitors while a
    /// reservation is live, so native stores reach the store hooks again.
    store_guard: std::sync::Arc<std::sync::atomic::AtomicU8>,
    /// The value the last load-exclusive read, for value-checked store-conditionals.
    exclusive_value: Cell<u64>,
    /// Inside value-checked windows each core keeps its own
    /// reservation and never takes the shared monitor lock.
    local_exclusive: Cell<bool>,
    local_reservation: Cell<Option<(u64, usize)>>,
    /// A Cortex-A7's Thumb-state exclusives on a board that performs the
    /// ARM-state ones: its own value-checked reservation, as on Unicorn.
    thumb_reservation: Cell<Option<armv7a::ValueReservation>>,
    /// Raised by `CodeTracker` only when a brand-new backing page becomes watched.
    /// Used as the JIT store guard on Cortex-A7 during `window_write_pages`, where
    /// exclusive reservations are already protected per-page via `direct_pages`.
    code_watch_guard: std::sync::Arc<std::sync::atomic::AtomicU8>,
    store_gate: RefCell<Option<exclusive::Shared>>,
    thumb_transfer_rejected: Cell<bool>,
    #[cfg(test)]
    thumb_ram_store_callbacks: Cell<u64>,
    #[cfg(test)]
    guarded_transfer_calls: Cell<u64>,
    thumb_fast_reads: RefCell<HashMap<u64, Vec<FastMmioRead>>>,
    /// Polled device registers a Thumb batch read through `thumb_fast_reads`,
    /// by address: each read skips the page lookup and the register search.
    /// Every mapping change clears it, the fast reads change only with one,
    /// and a hit holds only for its page lookup's generation.
    fast_read_hits: RefCell<[Option<FastReadHit>; FAST_READ_HITS]>,
    /// Device regions a Thumb batch serves without leaving translated code.
    inline_devices: RefCell<Vec<InlineDevice>>,
    parallel_ram: Cell<bool>,
    parallel_domain: RefCell<Option<exclusive::Shared>>,
    /// The domain's lock-free reservation ranges, refreshed per window.
    reservation_mirror: RefCell<Option<Arc<exclusive::ReservationMirror>>>,
    sole_code_translator: Cell<bool>,
    /// Peers may register code watches while this Thumb core runs: they raise
    /// `code_watch_guard`, which translated stores check before and after
    /// storing, so guarded pages can store unwatched words inline.
    concurrent_code_watches: Cell<bool>,
    sole_window_processor: Cell<bool>,
    window_write_pages: RefCell<Option<Arc<BTreeSet<u64>>>>,
    guest_clock: Cell<Option<Clock>>,
    batch_entries: Cell<u64>,
    thumb_cpacr: Cell<u32>,
    thumb_stepping: Cell<bool>,
    /// Instruction observers run before effects but count their entry while active.
    observing_entry: Cell<bool>,
    /// None after a hook change. A cached inner None requires stepping;
    /// otherwise the vector is exactly the set copied into the JIT.
    watched: RefCell<Option<Option<Vec<u32>>>>,
    /// First and last guest address of each range whose stores the memory
    /// observers see, sorted and disjoint, while those ranges are all they
    /// see. Native blocks run, no page in a range gains inline writes, and a
    /// store to a range takes a single step.
    observed_writes: RefCell<Vec<(u32, u32)>>,
    rprofile: Option<rprofile::Profile>,
    exclusive: RefCell<Option<BoardExclusive>>,
    /// SEVs the board lets this engine complete (`armv7a::SendEvents`).
    send_events: RefCell<Option<Arc<armv7a::SendEvents>>>,
    window_events: RefCell<Option<(Arc<events::WindowEvents>, usize)>>,
    window_pins: RefCell<Option<Arc<InterruptPins>>>,
    window_irq_levels: Cell<*const std::sync::atomic::AtomicU32>,
    irq: Cell<bool>,
    shared_mmio: RefCell<Vec<Arc<dyn SharedMmio>>>,
    completed_inline_mmio: Cell<Option<CompletedInlineMmio>>,
    observe_exclusive_stores: Cell<bool>,
    #[cfg(test)]
    inlined_exclusives: Cell<u64>,
    #[cfg(test)]
    native_attempts: Cell<u64>,
    #[cfg(test)]
    read_entry_word: Cell<bool>,
    /// Entries charged by dynarmic_run, excluding transfers sent back for replay.
    #[cfg(test)]
    native_entries: Cell<u64>,
    #[cfg(test)]
    direct_transfers: Cell<u64>,
    /// Thumb instructions that took the step path.
    #[cfg(test)]
    thumb_steps: Cell<u64>,
    /// The engine cuts A32 blocks after one instruction: the rest of the
    /// current run's budget is shorter than the ordinary block at its PC.
    single_blocks: Cell<bool>,
    /// Stepped A32 instructions that skipped the host's handlers.
    #[cfg(test)]
    plain_steps: Cell<u64>,
    /// Every step consults every handler, as a reference for plain steps.
    #[cfg(test)]
    full_steps_only: Cell<bool>,
    /// Translate what the interpreter would run.
    #[cfg(test)]
    translate_only: Cell<bool>,
    /// Runs that ended their budget in blocks of one instruction.
    #[cfg(test)]
    single_block_tails: Cell<u64>,
    mappings: RefCell<BTreeMap<u64, Mapping>>,
    last_mapping: Cell<Option<(u64, Mapping)>>,
    code_tracker: CodeTracker,
    invalidations: RefCell<Invalidations>,
    seen_watch_revision: Cell<u64>,
    memory_flushes: Cell<u64>,
    selective_pages: Cell<u64>,
    compiled_words: RefCell<AddressMap<CompiledAddresses>>,
    compiled_descriptors: RefCell<AddressMap<BTreeSet<u32>>>,
    /// The guest page whose table descriptors translated code last
    /// registered, with the inline-page generation and the descriptors.
    registered_descriptors: Cell<Option<(u64, u32, TableDescriptors)>>,
    unreported_writes: Cell<bool>,
    thumb_code: RefCell<HashMap<u32, mprofile::CodePage>>,
    control_flushes: Cell<u64>,
    mmu_context: Cell<Option<TranslationContext>>,
    fpexc: Cell<u32>,
    batch_memory_control: Cell<Option<ffi::DynarmicMemoryControl>>,
    contexts: RefCell<Vec<TranslationContext>>,
    fault_hooks: RefCell<Vec<FaultHook>>,
    exception_hooks: RefCell<Vec<(usize, Hook)>>,
    next_hook_id: Cell<usize>,
    observers: RefCell<Vec<(usize, Hook)>>,
    stopped: Cell<bool>,
    device_accessed: Cell<bool>,
    batching: Cell<bool>,
    read_anchor: Cell<Option<DeviceReadAnchor>>,
    projected_reads: Cell<u64>,
    native_base: Cell<u64>,
    native_budget: Cell<u64>,
    direct_read: UnsafeCell<ffi::DynarmicDirectRead>,
    #[cfg(test)]
    inline_device_reads: Cell<u64>,
    native_read_windows: RefCell<[Option<NativeReadWindow>; 32]>,
    native_read_windows_active: Cell<bool>,
    direct_read_slot: Cell<usize>,
    replay_memory: Cell<Option<u32>>,
    /// The core's entry count while a Thumb device access is served inside
    /// a batch: the instructions before it, and itself.
    access_progress: Cell<Option<u64>>,
    /// A device access was served inside the batch, which stopped after it.
    served_in_batch: Cell<bool>,
    /// The board lowered the run's limit below the batch's end while an
    /// access was served in the batch.
    limit_lowered: Cell<bool>,
    /// A32 device transfers served inside a batch.
    #[cfg(test)]
    batch_accesses: Cell<u64>,
    replay_mmio: Cell<Option<PreparedMmio>>,
    replay_base: Cell<Option<(u32, u32)>>,
    step_base: Cell<Option<(u32, u32)>>,
    transfer: Cell<Option<GuardedTransfer>>,
    native_generation: Cell<u64>,
    direct_pages: Cell<*mut *mut u8>,
    store_pages: Cell<*mut *mut u8>,
    direct_code_watches: Cell<*mut *const u64>,
    touched_pages: RefCell<Vec<u32>>,
    fastmem_page_size: usize,
    fastmem_allowed: Cell<bool>,
    fastmem_populated: Cell<bool>,
    fastmem_regions: RefCell<Vec<FastmemRegion>>,
    fastmem_ro_pages: RefCell<BTreeSet<u32>>,
    observed_backings: RefCell<Vec<BackingObserver>>,
    has_observed_backings: Cell<bool>,
    last_marked_page: Cell<usize>,

    // Keep one hot flat translation per access kind. A device access
    // cannot displace the RAM page used by the surrounding instructions.
    recent_ram: [Cell<Option<NativePage>>; 3],
    recent_device: [Cell<Option<NativePage>>; 2],
    native_pages: [[Cell<Option<NativePage>>; NATIVE_PAGES_PER_ACCESS]; 3],
    native_sections: [[Cell<Option<NativeSection>>; NATIVE_SECTIONS_PER_ACCESS]; 3],
    fault: RefCell<Option<ExecutionError>>,
    abort: Cell<Option<(u32, u32, Access)>>,
    inst: Cell<*mut ffi::DynarmicInstance>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct TranslationContext {
    control: ffi::DynarmicMemoryControl,
    protection_regions: Option<rprofile::Regions>,
}

#[derive(Clone, Copy)]
struct FastmemRegion {
    vaddr: u32,
    backing_base: usize,
    canonical_base: u64,
    len: usize,
    writable: bool,
}

fn contains(range: HookRange, address: u64) -> bool {
    match range {
        HookRange::All => true,
        HookRange::Inclusive { begin, end } => (begin..=end).contains(&address),
    }
}

impl CoreShared {
    /// Whether a store must reach the store hooks: every store while a hook
    /// observes them all, or any store while the shared guard is raised.
    fn stores_observed(&self) -> bool {
        self.thumb_observe_stores.get()
            || self.store_guard.load(std::sync::atomic::Ordering::Acquire) != 0
    }

    /// Before a run: observe every store for ungated write hooks; with a
    /// gate, run stores natively unless a reservation is live.
    fn settle_store_observation(&self, write_hooks: bool) -> Result<bool, String> {
        let gate = self.store_gate.borrow();
        let observe_all = write_hooks && gate.is_none();
        match &*gate {
            Some(domain) if write_hooks => {
                domain
                    .lock()
                    .map_err(|_| "exclusive monitors poisoned")?
                    .settle_store_guard(&self.store_guard);
            }
            _ => self
                .store_guard
                .store(0, std::sync::atomic::Ordering::SeqCst),
        }
        Ok(observe_all)
    }

    fn clear_reservation(&self) -> Result<(), String> {
        self.local_reservation.set(None);
        if let Some(context) = self.exclusive.borrow().as_ref() {
            context
                .monitors
                .lock()
                .map_err(|_| "exclusive monitors poisoned")?
                .clear(context.owner);
        }
        Ok(())
    }

    fn mark_backing_write(&self, pointer: *mut u8, bytes: usize) {
        if !self.has_observed_backings.get() {
            return;
        }
        let start = pointer.addr();
        let end = start + bytes;
        // Repeated callbacks and successful exclusives often target the same
        // page. Observers cover whole 4 KiB pages and keep their bits until
        // re-arm, even across changes to the guest's virtual mappings.
        let page_base = start & !4095;
        if page_base == self.last_marked_page.get() && end - page_base <= 4096 {
            return;
        }
        for range in self.observed_backings.borrow().iter() {
            let base = range.backing.as_ptr().addr();
            let first = start.max(base);
            let limit = end.min(base + range.bytes);
            if first >= limit {
                continue;
            }
            let first_page = (first - base) >> range.page_shift;
            let last_page = (limit - 1 - base) >> range.page_shift;
            for page in first_page..=last_page {
                let word = page / 64;
                // SAFETY: observe_backings requires both bitmaps to cover the backing.
                unsafe {
                    (*range.bitmap.as_ptr().add(word))
                        .fetch_or(1 << (page % 64), Ordering::Relaxed);
                    if let Some(summary) = range.summary {
                        (*summary.as_ptr().add(word / 64))
                            .fetch_or(1 << (word % 64), Ordering::Relaxed);
                    }
                }
            }
        }
        if bytes != 0 {
            self.last_marked_page.set(page_base);
        }
    }

    fn apply_exclusive_stores(&self, observing: bool) {
        if self.parallel_ram.get() && !self.thumb_only && self.store_gate.borrow().is_some() {
            if self.observe_exclusive_stores.replace(false) {
                unsafe { ffi::dynarmic_observe_stores(self.inst.get(), false) };
            }
            return;
        }
        if self.observe_exclusive_stores.replace(observing) != observing {
            unsafe { ffi::dynarmic_observe_stores(self.inst.get(), observing) };
            if !cfg!(any(target_arch = "aarch64", target_arch = "x86_64")) {
                // Without a native store guard, revoke writable inline pages.
                self.clear_inline_pages();
            }
        }
    }

    fn refresh_exclusive_stores(&self) -> Result<(), String> {
        if self.parallel_ram.get() && !self.thumb_only && self.store_gate.borrow().is_some() {
            if self.observe_exclusive_stores.replace(false) {
                unsafe { ffi::dynarmic_observe_stores(self.inst.get(), false) };
            }
            return Ok(());
        }
        let context = self.exclusive.borrow();
        let observing = match &*context {
            Some(context) => context
                .monitors
                .lock()
                .map_err(|_| "exclusive monitors poisoned")?
                .active(),
            None => false,
        };
        self.apply_exclusive_stores(observing);
        Ok(())
    }

    unsafe fn load_ram(&self, pointer: *mut u8, out: &mut [u8]) {
        if self.parallel_ram.get() {
            unsafe { memory::read_shared(pointer, out) };
        } else {
            unsafe { std::ptr::copy_nonoverlapping(pointer, out.as_mut_ptr(), out.len()) };
        }
    }

    fn load_ram_word(&self, pointer: *const [u8; 4]) -> [u8; 4] {
        if (pointer as usize) & 3 == 0 {
            if self.parallel_ram.get() {
                // SAFETY: `pointer` is a 4-byte aligned RAM word in shared backing memory.
                return unsafe {
                    std::sync::atomic::AtomicU32::from_ptr(pointer.cast_mut().cast())
                }
                .load(Ordering::Relaxed)
                .to_ne_bytes();
            }
            return unsafe { pointer.read() };
        }
        let mut bytes = [0; 4];
        unsafe { self.load_ram(pointer.cast_mut().cast(), &mut bytes) };
        bytes
    }

    unsafe fn store_ram(&self, pointer: *mut u8, bytes: &[u8], tracked: bool) {
        if self.parallel_ram.get() {
            unsafe { memory::write_shared(pointer, bytes) };
            self.code_tracker.note_possible_write(pointer, bytes.len());
        } else {
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer, bytes.len()) };
            if tracked {
                unsafe { self.code_tracker.note_write(pointer, bytes.len()) };
            }
        }
        self.mark_backing_write(pointer, bytes.len());
    }

    fn note_guest_store(&self, canonical: u64, size: usize) {
        if let Some(domain) = self.parallel_domain.borrow().as_ref() {
            if self.outside_write_watches(canonical, size)
                || (!self.thumb_only
                    && self.window_write_pages.borrow().is_none()
                    && self.store_gate.borrow().is_some()
                    && self.store_guard.load(Ordering::Acquire) == 0)
            {
                return;
            }
            // No live reservation overlaps this store: nothing to invalidate.
            if self
                .reservation_mirror
                .borrow()
                .as_ref()
                .is_some_and(|mirror| !mirror.may_overlap(canonical, size))
            {
                return;
            }
            let result = domain
                .lock()
                .map_err(|_| "exclusive monitors poisoned".to_string())
                .and_then(|mut monitor| monitor.written(Some((canonical, size))));
            if let Err(error) = result {
                self.fail(Fault::WriteProtected, error);
            }
            return;
        }
        if !self.observe_exclusive_stores.get() {
            return;
        }
        let context = self.exclusive.borrow();
        let Some(context) = context.as_ref() else {
            return;
        };
        let result = context
            .monitors
            .lock()
            .map_err(|_| "exclusive monitors poisoned".to_string())
            .and_then(|mut monitors| monitors.written(Some((canonical, size))));
        if let Err(error) = result {
            self.fail(Fault::WriteProtected, error);
        }
    }

    fn observe_memory(&self, access: Access, addr: u32, size: i32, value: i64) {
        if self.thumb_only
            && access == Access::Write
            && self.store_gate.borrow().is_some()
            && !self.stores_observed()
        {
            return;
        }
        type Observer = (unsafe fn(Access, u64, i32, i64, *mut c_void), *mut c_void);
        // A callback may install or remove hooks, so collect the matching
        // observers before calling any. Every store takes this path: keep the
        // usual few on the stack.
        let mut inline: [Option<Observer>; 4] = [None; 4];
        let mut more = Vec::new();
        for (index, observer) in self
            .observers
            .borrow()
            .iter()
            .filter_map(|&(_, hook)| match hook {
                Hook::Memory {
                    callback,
                    data,
                    range,
                    read,
                    write,
                } if ((access == Access::Write && write) || (access == Access::Read && read))
                    && contains(range, addr.into()) =>
                {
                    Some((callback, data))
                }
                _ => None,
            })
            .enumerate()
        {
            match inline.get_mut(index) {
                Some(slot) => *slot = Some(observer),
                None => more.push(observer),
            }
        }
        for (callback, data) in inline.into_iter().flatten().chain(more) {
            unsafe { callback(access, addr.into(), size, value, data) };
        }
    }

    /// The JIT copies this list. Only installing or removing hooks changes
    /// it, and both discard the cached decision. Hold no borrow over a run,
    /// since an observer can change hooks while handling an entry.
    fn prepare_watches(&self) -> bool {
        // Peers that run at the same time have store paths of their own.
        let serial = || self.observed_writes.borrow().is_empty() || !self.parallel_ram.get();
        if let Some(cached) = &*self.watched.borrow() {
            return cached.is_some() && serial();
        }
        let (pcs, writes) = self.collect_watches().unzip();
        if let Some(entries) = &pcs {
            unsafe {
                ffi::dynarmic_set_watched_pcs(self.inst.get(), entries.as_ptr(), entries.len())
            };
        }
        let writes = writes.unwrap_or_default();
        if *self.observed_writes.borrow() != writes {
            // Pages of a new range may hold inline writes.
            self.clear_inline_pages();
            *self.observed_writes.borrow_mut() = writes;
        }
        let allow_batch = pcs.is_some();
        *self.watched.borrow_mut() = Some(pcs);
        allow_batch && serial()
    }

    /// What the observers watch when native blocks can serve all of them: a
    /// few instruction entries, which the blocks exit before, and on a
    /// Cortex-A7 the stores to bounded ranges, which leave the block before
    /// they write. The step path observes both. None when an observer needs
    /// every instruction or other memory accesses.
    #[allow(clippy::type_complexity)]
    fn collect_watches(&self) -> Option<(Vec<u32>, Vec<(u32, u32)>)> {
        const MAX_WATCHED: usize = 16384;
        let mut pcs = Vec::new();
        let mut writes = Vec::new();
        for (_, hook) in self.observers.borrow().iter() {
            if let Hook::Memory {
                read: false,
                write: true,
                range: HookRange::Inclusive { begin, end },
                ..
            } = hook
                && !self.thumb_only
                && self.rprofile.is_none()
            {
                if let Ok(first) = u32::try_from(*begin)
                    && begin <= end
                {
                    writes.push((first, u32::try_from(*end).unwrap_or(u32::MAX)));
                }
                continue;
            }
            let Hook::Instruction {
                range: HookRange::Inclusive { begin, end },
                ..
            } = hook
            else {
                return None;
            };
            if end < begin || end - begin >= 4 * 64 || *end > u64::from(u32::MAX) {
                return None;
            }
            // List every halfword entry. Thumb entries sit between word
            // addresses: the step path refuses Thumb today, but a wider range
            // stays exact if it ever runs some. ARM entries are word aligned,
            // so the extra halfwords never match one.
            pcs.extend(((*begin + 1) & !1..=*end).step_by(2).map(|pc| pc as u32));
            if pcs.len() > MAX_WATCHED {
                return None;
            }
        }
        pcs.sort_unstable();
        pcs.dedup();
        writes.sort_unstable();
        writes.dedup_by(|next, last| {
            let joined = next.0 <= last.1.saturating_add(1);
            if joined {
                last.1 = last.1.max(next.1);
            }
            joined
        });
        Some((pcs, writes))
    }

    /// Whether a store of `size` bytes at `address` may concern a memory
    /// observer, which must then see it from the step path.
    fn write_observed(&self, address: u32, size: usize) -> bool {
        let ranges = self.observed_writes.borrow();
        if ranges.is_empty() {
            return false;
        }
        let last = address.saturating_add(size.saturating_sub(1) as u32);
        let after = ranges.partition_point(|&(first, _)| first <= last);
        after != 0 && ranges[after - 1].1 >= address
    }

    /// Whether `word`, an exclusive, stores where an observer watches.
    fn exclusive_write_observed(&self, word: u32) -> bool {
        // CLREX and the loads write no memory. The widest store is a pair.
        if self.observed_writes.borrow().is_empty()
            || self.parallel_ram.get()
            || word >> 28 == 15
            || word & (1 << 20) != 0
        {
            return false;
        }
        let base = unsafe { ffi::dynarmic_get_reg(self.inst.get(), (word >> 16) & 15) };
        self.write_observed(base, 8)
    }

    fn observe_instruction(&self, pc: u32, bytes: u32) {
        if let Some(Some(pcs)) = &*self.watched.borrow()
            && pcs.binary_search(&pc).is_err()
        {
            return;
        }
        if self.observers.borrow().is_empty() {
            return;
        }
        type Observer = (unsafe fn(u64, u32, *mut c_void), *mut c_void);
        // A callback may install or remove hooks, so collect the observers of
        // this entry before calling any. Every single step takes this path,
        // next to a store hook while a reservation is live: keep the usual
        // few on the stack.
        let mut inline: [Option<Observer>; 4] = [None; 4];
        let mut more = Vec::new();
        for (index, observer) in self
            .observers
            .borrow()
            .iter()
            .filter_map(|&(_, hook)| match hook {
                Hook::Instruction {
                    callback,
                    data,
                    range,
                } if contains(range, pc.into()) => Some((callback, data)),
                _ => None,
            })
            .enumerate()
        {
            match inline.get_mut(index) {
                Some(slot) => *slot = Some(observer),
                None => more.push(observer),
            }
        }
        for (callback, data) in inline.into_iter().flatten().chain(more) {
            self.observing_entry.set(true);
            unsafe { callback(pc.into(), bytes, data) };
            self.observing_entry.set(false);
            if self.stopped.get() {
                break;
            }
        }
    }

    fn entered_progress(&self, completed: u64) -> u64 {
        self.access_progress.get().unwrap_or_else(|| {
            completed + u64::from(self.thumb_stepping.get() || self.observing_entry.get())
        })
    }

    fn notify_exception(&self, exception: arm::Exception) {
        // Callbacks may remove themselves or another hook.
        let hooks = self.exception_hooks.borrow().clone();
        for (id, hook) in hooks {
            // A preceding callback may have removed this hook and freed its
            // data. Drop the borrow before invoking any callback.
            let registered = {
                self.exception_hooks
                    .borrow()
                    .iter()
                    .any(|(registered, _)| *registered == id)
            };
            if !registered {
                continue;
            }
            if let Hook::Exception { callback, data } = hook {
                unsafe { callback(exception, data) };
            }
        }
    }

    fn mapping(&self, address: u64, bytes: usize) -> Option<(Mapping, usize)> {
        if let Some(profile) = &self.rprofile
            && profile.overlaps_tcm(address, bytes)
        {
            return profile.tcm_region(address, bytes);
        }
        if let Some((base, mapping)) = self.last_mapping.get()
            && address >= base
        {
            let offset = usize::try_from(address - base).ok();
            if let Some(offset) = offset
                && offset
                    .checked_add(bytes)
                    .is_some_and(|end| end <= mapping.bytes())
            {
                return Some((mapping, offset));
            }
        }
        let mappings = self.mappings.borrow();
        let (&base, &mapping) = mappings.range(..=address).next_back()?;
        let size = mapping.bytes();
        let offset = usize::try_from(address - base).ok()?;
        let ok = offset.checked_add(bytes)? <= size;
        if ok {
            self.last_mapping.set(Some((base, mapping)));
            Some((mapping, offset))
        } else {
            None
        }
    }

    fn has_mmio(&self, address: u64, bytes: usize) -> bool {
        self.mappings.borrow().iter().any(|(&base, mapping)| {
            matches!(mapping, Mapping::Mmio { bytes: length, .. }
                if base < address + bytes as u64 && address < base + *length as u64)
        })
    }

    fn translate(&self, address: u32, access: Access) -> Result<u64, String> {
        self.walk(address, 1, access)?.map_err(|status| {
            format!("ARMv7 memory fault at {address:#010x} (status {status:#04x})")
        })
    }

    fn walk(&self, address: u32, bytes: usize, access: Access) -> Result<Result<u64, u32>, String> {
        self.walk_with_user_access(address, bytes, access, false)
    }

    fn walk_with_user_access(
        &self,
        address: u32,
        bytes: usize,
        access: Access,
        user_access: bool,
    ) -> Result<Result<u64, u32>, String> {
        self.walk_descriptors_with_user_access(address, bytes, access, user_access, |_, _| {})
    }

    fn walk_native_page(
        &self,
        address: u32,
        access: Access,
        descriptor: impl FnMut(*const [u8; 4], u32),
    ) -> Result<Result<u64, u32>, String> {
        if self.rprofile.is_some() {
            let begin = address & !4095;
            // The MPU can change permissions inside a page. Cache a pointer
            // only after checking the entire page for the requested access.
            return self
                .walk_descriptors(begin, 4096, access, descriptor)
                .map(|result| result.map(|physical| physical + u64::from(address - begin)));
        }
        self.walk_descriptors(address, 1, access, descriptor)
    }

    /// Have the engine cut A32 blocks after one instruction, or not.
    fn set_single_blocks(&self, enabled: bool) {
        if self.single_blocks.replace(enabled) != enabled {
            unsafe { ffi::dynarmic_set_single_blocks(self.inst.get(), enabled) };
        }
    }

    fn read_memory_control(&self) -> ffi::DynarmicMemoryControl {
        let mut control = ffi::DynarmicMemoryControl::default();
        unsafe { ffi::dynarmic_memory_control(self.inst.get(), &mut control) };
        control
    }

    #[cfg(debug_assertions)]
    fn assert_a7_memory_control(&self) {
        // Native code can change flags and masks. Only the User versus
        // privileged distinction feeds the A7 translation checks.
        let comparable = |mut control: ffi::DynarmicMemoryControl| {
            control.cpsr = u32::from(control.cpsr & 31 == 0x10);
            control
        };
        assert_eq!(
            self.batch_memory_control.get().map(comparable),
            Some(comparable(self.read_memory_control())),
            "stale Cortex-A7 memory control"
        );
    }

    fn walk_descriptors(
        &self,
        address: u32,
        bytes: usize,
        access: Access,
        descriptor: impl FnMut(*const [u8; 4], u32),
    ) -> Result<Result<u64, u32>, String> {
        self.walk_descriptors_with_user_access(address, bytes, access, false, descriptor)
    }

    fn walk_descriptors_with_user_access(
        &self,
        address: u32,
        bytes: usize,
        access: Access,
        user_access: bool,
        mut descriptor: impl FnMut(*const [u8; 4], u32),
    ) -> Result<Result<u64, u32>, String> {
        let control = if self.batching.get() {
            self.batch_memory_control.get()
        } else {
            None
        }
        .unwrap_or_else(|| self.read_memory_control());
        let ffi::DynarmicMemoryControl {
            sctlr,
            ttbr0,
            ttbr1,
            ttbcr,
            dacr,
            fcseidr,
            cpsr,
            ..
        } = control;
        if let Some(profile) = &self.rprofile {
            return Ok(profile
                .mpu
                .borrow()
                .check(sctlr, cpsr, address, bytes, access)
                .map(|()| u64::from(address)));
        }
        if sctlr & 1 == 0 {
            return Ok(Ok(address.into()));
        }
        let cp15 = |crn, crm, opc2| {
            Ok(match (crn, crm, opc2) {
                (1, 0, 0) => sctlr,
                (2, 0, 0) => ttbr0,
                (2, 0, 1) => ttbr1,
                (2, 0, 2) => ttbcr,
                (3, 0, 0) => dacr,
                (13, 0, 0) => fcseidr,
                _ => return Err("Dynarmic MMU control selection is unavailable".into()),
            })
        };
        let mmu = armv7a::mmu::Mmu::read(cp15, cpsr)?;
        mmu.translate(address, access, mmu.user || user_access, |physical| {
            let Some((Mapping::Backing { ptr, .. }, offset)) = self.mapping(physical.into(), 4)
            else {
                return Err(format!(
                    "Dynarmic page table outside RAM at {physical:#010x}"
                ));
            };
            let pointer = unsafe { ptr.as_ptr().add(offset).cast::<[u8; 4]>() };
            let value = u32::from_le_bytes(self.load_ram_word(pointer));
            descriptor(pointer, value);
            Ok(value)
        })
    }

    fn fetch(&self, address: u32) -> Result<Result<u32, u32>, String> {
        self.fetch_code(address, false)
    }

    fn watch_code_backing(&self, pointer: *const u8) {
        let bytes = self.load_ram_word(pointer.cast());
        let revision = self.code_tracker.watch_bytes(pointer, &bytes);
        self.code_tracker.synchronize_native_watches();
        let Some(revision) = revision else {
            return;
        };
        // Leave a peer's unseen registration pending for the next entry even
        // when this translation's registration followed it.
        if self.seen_watch_revision.get().wrapping_add(1) == revision {
            self.seen_watch_revision.set(revision);
        }
        let page = pointer.addr() & !4095;
        for slot in self.touched_pages.borrow().iter().copied() {
            if self.inline_page(slot << 12).addr() & !4095 == page {
                self.clear_inline_page(slot);
            }
        }
        self.protect_fastmem_backing(page);
    }

    /// A translated Thumb store completed while `code_watch_guard` was
    /// raised: a peer may have read the old bytes for a new code watch.
    fn observed_store(&self, address: u32, size: usize) {
        let base = self.inline_page(address);
        assert!(
            self.thumb_only && !base.is_null(),
            "completed direct store at {address:#x} ({size} bytes) without an inline page"
        );
        let pointer = base
            .map_addr(|bias| bias & !3)
            .wrapping_add((address & 4095) as usize);
        // The store has already committed to shared RAM.
        self.code_tracker.note_possible_write(pointer, size);
        self.sync_code_watch_guard();
        if self.invalidations.borrow().pending() {
            unsafe { ffi::dynarmic_halt_after_access(self.inst.get()) };
        }
    }

    fn sync_code_watch_guard(&self) {
        if self.code_watch_guard.load(Ordering::Acquire) == 0 {
            return;
        }
        let revision = self.code_tracker.watch_revision();
        if self.seen_watch_revision.replace(revision) != revision {
            self.revoke_inline_stores(|page| self.code_tracker.watched(page as *const u8));
        }
        self.code_watch_guard.store(0, Ordering::SeqCst);
        if self.code_tracker.watch_revision() != revision {
            self.code_watch_guard.store(1, Ordering::SeqCst);
        }
    }

    fn before_run(&self, inline_allowed: bool, fastmem_allowed: bool) {
        self.fastmem_allowed.set(fastmem_allowed);
        let revision = self.code_tracker.watch_revision();
        let changed = self.seen_watch_revision.replace(revision) != revision;
        if !inline_allowed {
            self.clear_inline_table_only();
        } else if changed {
            self.revoke_inline_stores(|page| self.code_tracker.watched(page as *const u8));
        }
        if (!self.thumb_only || self.concurrent_code_watches.get()) && self.parallel_ram.get() {
            self.code_watch_guard.store(0, Ordering::SeqCst);
            if self.code_tracker.watch_revision() != revision {
                self.code_watch_guard.store(1, Ordering::SeqCst);
            }
        }
        if !fastmem_allowed {
            self.clear_fastmem();
        } else if !self.fastmem_populated.get() {
            self.populate_fastmem();
        }
    }

    fn refresh_write_watches(&self) -> Result<bool, String> {
        let domain = self.parallel_domain.borrow();
        let Some(domain) = domain.as_ref() else {
            return Ok(false);
        };
        let next = {
            let mut monitor = domain.lock().map_err(|_| "exclusive monitors poisoned")?;
            self.reservation_mirror
                .replace(Some(monitor.reservation_mirror()));
            self.local_exclusive.set(monitor.cas_stores());
            monitor.start_unwatched_stores()?
        };
        let mut cached = self.window_write_pages.borrow_mut();
        let same = match (&*cached, &next) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        if !same {
            if self.thumb_only {
                self.clear_inline_pages();
            } else {
                self.clear_fastmem();
                self.revoke_inline_stores(|_| true);
            }
            *cached = next;
        }
        let has_watches = cached.is_some();
        drop(cached);
        if !self.thumb_only {
            let guard_ptr = if has_watches {
                self.sync_code_watch_guard();
                self.code_watch_guard.as_ptr()
            } else {
                self.store_guard.as_ptr()
            };
            unsafe { ffi::dynarmic_set_store_guard(self.inst.get(), guard_ptr) };
        }
        // With peers running, the native guard keeps stores on the tracked
        // path unless translated stores recheck the code-watch guard. The
        // watch set still lets that path avoid the reservation lock.
        Ok(has_watches
            && (self.sole_code_translator.get()
                || self.sole_window_processor.get()
                || self.concurrent_code_watches.get()))
    }

    fn mapping_changed(&self) {
        self.last_mapping.set(None);
        *self.fast_read_hits.borrow_mut() = [const { None }; FAST_READ_HITS];
        self.clear_inline_pages();
        self.compiled_words.borrow_mut().clear();
        self.compiled_descriptors.borrow_mut().clear();
        self.thumb_code.borrow_mut().clear();
        unsafe { ffi::dynarmic_clear_cache(self.inst.get()) };
    }

    /// Bring translated code and inline pages up to date before the next
    /// instruction. Almost every call finds nothing to do: no context to
    /// read, no reported write and no host mapping to make.
    #[inline]
    fn flush_changed_code(&self, read_context: bool) {
        if read_context || self.flush_is_due() {
            self.flush_changed_code_now(read_context);
        }
    }

    /// Whether [`Self::flush_changed_code_now`] would do anything without a
    /// context to read.
    #[inline]
    fn flush_is_due(&self) -> bool {
        self.invalidations.borrow().pending()
            || (self.fastmem_allowed.get() && !self.fastmem_populated.get())
    }

    fn flush_changed_code_now(&self, read_context: bool) {
        let mut recycle_contexts = false;
        if read_context {
            let mut control = self.read_memory_control();
            // A native batch ends before an instruction can change memory permissions.
            self.batch_memory_control.set(Some(control));
            control.cpacr = 0;
            // Key the native translations by the inputs the short-descriptor
            // walker uses. Guest reads still see unmodified CP15 registers.
            control.cpsr = u32::from(control.cpsr & 31 == 0x10);
            let rprofile = self.rprofile.is_some();
            control.sctlr &= if rprofile {
                (1 << 17) | (1 << 13) | 1
            } else {
                (1 << 29) | (1 << 25) | (1 << 23) | 1
            };
            control.ttbcr &= (1 << 31) | (1 << 5) | (1 << 4) | 7;
            let split = control.ttbcr & 7;
            control.ttbr0 &= u32::MAX << (14 - split);
            control.ttbr1 &= 0xffff_c000;
            control.fcseidr &= 0xfe00_0000;
            if split == 0 {
                control.ttbr1 = 0;
                control.ttbcr &= !(1 << 5);
            }
            if control.sctlr & 1 == 0 || rprofile {
                control = ffi::DynarmicMemoryControl {
                    cpsr: control.cpsr,
                    sctlr: if rprofile { control.sctlr } else { 0 },
                    ..Default::default()
                };
            }
            let context = TranslationContext {
                control,
                protection_regions: self
                    .rprofile
                    .as_ref()
                    .filter(|_| control.sctlr & 1 != 0)
                    .map(|profile| profile.mpu.borrow().region_registers()),
            };
            // VFP access is not part of the context: the guest's lazy VFP
            // switches keep both the translated code and the inline pages.
            if self.mmu_context.replace(Some(context)) != Some(context) {
                self.clear_inline_pages();
                self.control_flushes.set(self.control_flushes.get() + 1);
                let position = {
                    let mut contexts = self.contexts.borrow_mut();
                    let position =
                        contexts
                            .iter()
                            .position(|c| *c == context)
                            .unwrap_or_else(|| {
                                if contexts.len() == TRANSLATION_CONTEXTS {
                                    contexts.clear();
                                    recycle_contexts = true;
                                }
                                let id = contexts.len();
                                contexts.push(context);
                                id
                            });
                    position as u32
                };
                unsafe { ffi::dynarmic_set_translation_context(self.inst.get(), position) };
            }
        }
        if self.invalidations.borrow().pending() {
            let mut words = BTreeSet::new();
            let mut pages = BTreeSet::new();
            let invalidated = {
                let mut compiled = self.compiled_words.borrow_mut();
                let mut descriptors = self.compiled_descriptors.borrow_mut();
                self.invalidations.borrow_mut().drain(|word| {
                    if let Some(targets) = compiled.remove(&word) {
                        words.extend(targets.addresses().iter().copied());
                    }
                    if let Some(targets) = descriptors.remove(&word) {
                        pages.extend(targets);
                    }
                })
            };
            if invalidated.is_some() {
                self.memory_flushes.set(self.memory_flushes.get() + 1);
                if invalidated == Some(false) || !pages.is_empty() {
                    self.clear_inline_pages();
                } else {
                    self.clear_inline_table_only();
                }
            }
            if recycle_contexts || invalidated == Some(false) {
                self.mapping_changed();
            } else if invalidated == Some(true) {
                self.selective_pages
                    .set(self.selective_pages.get() + pages.len() as u64);
                for word in words {
                    if !pages.contains(&(word & !4095)) {
                        unsafe { ffi::dynarmic_invalidate_cache(self.inst.get(), word, 4) };
                    }
                }
                for page in pages {
                    unsafe { ffi::dynarmic_invalidate_cache(self.inst.get(), page, 4096) };
                }
            }
        } else if recycle_contexts {
            self.mapping_changed();
        }
        if self.fastmem_allowed.get() && !self.fastmem_populated.get() {
            self.populate_fastmem();
        }
    }

    fn watch_compiled_descriptor(&self, pointer: *const [u8; 4], address: u32) {
        self.watch_code_backing(pointer.cast());
        self.compiled_descriptors
            .borrow_mut()
            .entry(pointer.addr() & !3)
            .or_default()
            .insert(address & !4095);
    }

    fn watch_compiled_word(&self, pointer: *const u8, address: u32) {
        if self.unreported_writes.get() {
            self.watch_thumb_code(address, pointer);
        }
        self.watch_code_backing(pointer);
        self.compiled_words
            .borrow_mut()
            .entry(pointer.addr() & !3)
            .and_modify(|compiled| compiled.insert(address))
            .or_insert(CompiledAddresses::One(address));
    }

    fn fetch_code(&self, address: u32, compiled: bool) -> Result<Result<u32, u32>, String> {
        if compiled
            && self.batching.get()
            && let Some((page, NativeAccess::Ram(pointer, _))) =
                self.native_page(address, 4, Access::Fetch)
        {
            // Each word of a page registers the same descriptors. A repeat is
            // a no-op until the inline pages are dropped, which every drain of
            // reported writes does; a pending report keeps the full path.
            let registered = (
                self.native_generation.get(),
                address >> 12,
                page.descriptors,
            );
            if self.registered_descriptors.get() != Some(registered)
                || self.invalidations.borrow().pending()
            {
                for (descriptor, _) in page.descriptors.into_iter().flatten() {
                    self.watch_compiled_descriptor(descriptor, address);
                }
                self.registered_descriptors.set(Some(registered));
            }
            self.watch_compiled_word(pointer, address);
            return Ok(Ok(u32::from_le_bytes(self.load_ram_word(pointer.cast()))));
        }
        let physical = match self.walk_descriptors(address, 4, Access::Fetch, |p, _| {
            if compiled {
                self.watch_compiled_descriptor(p, address);
            }
        })? {
            Ok(physical) => physical,
            Err(status) => return Ok(Err(status)),
        };
        let Some((
            Mapping::Backing {
                ptr, permissions, ..
            },
            offset,
        )) = self.mapping(physical, 4)
        else {
            return Err(format!(
                "Dynarmic instruction fetch outside RAM at {address:#010x}"
            ));
        };
        if permissions & 4 == 0 {
            return Err(format!(
                "Dynarmic instruction fetch denied at {address:#010x}"
            ));
        }
        let pointer = unsafe { ptr.as_ptr().add(offset) };
        if compiled {
            self.watch_compiled_word(pointer, address);
        }
        let bytes = self.load_ram_word(pointer.cast());
        Ok(Ok(u32::from_le_bytes(bytes)))
    }

    fn live_irq(&self) -> bool {
        let ptr = self.window_irq_levels.get();
        if !ptr.is_null() {
            unsafe { (*ptr).load(Ordering::Acquire) & 1 != 0 }
        } else {
            self.irq.get()
        }
    }

    fn fail(&self, fault: Fault, message: String) {
        let mut pending = self.fault.borrow_mut();
        if pending.is_none() {
            *pending = Some(ExecutionError::Memory { fault, message });
        }
        unsafe { ffi::dynarmic_abort_access(self.inst.get()) };
    }

    fn walk_for_guest_with_user_access(
        &self,
        address: u32,
        bytes: usize,
        access: Access,
        protected: Fault,
        user_access: bool,
    ) -> Option<u64> {
        match self.walk_with_user_access(address, bytes, access, user_access) {
            Ok(Ok(physical)) => Some(physical),
            Ok(Err(status)) => {
                self.abort.set(Some((address, status, access)));
                unsafe { ffi::dynarmic_abort_access(self.inst.get()) };
                None
            }
            Err(message) => {
                self.fail(protected, message);
                None
            }
        }
    }

    fn cross_page_ram(
        &self,
        address: u32,
        size: usize,
        split: usize,
        access: Access,
        protected: Fault,
        output: Option<u64>,
        user_access: bool,
    ) -> u64 {
        let pieces = [
            (address, split),
            (address.wrapping_add(split as u32), size - split),
        ];
        let mut addresses = [(std::ptr::null_mut(), 0); 2];
        let needed = if output.is_some() { 2 } else { 1 };
        for (index, &(virtual_address, count)) in pieces.iter().enumerate() {
            let Some(physical) = self.walk_for_guest_with_user_access(
                virtual_address,
                count,
                access,
                protected,
                user_access,
            ) else {
                return 0;
            };
            let Some((Mapping::Backing { ptr, permissions, canonical_base, .. }, offset)) = self
                .mapping(physical, count)
                .filter(|(mapping, _)| matches!(mapping, Mapping::Backing { permissions, .. } if permissions & needed != 0))
            else {
                self.fail(protected, format!("Dynarmic cross-page {access:?} requires RAM at {virtual_address:#010x}"));
                return 0;
            };
            debug_assert!(permissions & needed != 0);
            addresses[index] = (
                unsafe { ptr.as_ptr().add(offset) },
                canonical_base + offset as u64,
            );
        }
        let mut bytes = output.unwrap_or(0).to_le_bytes();
        let (first, second) = bytes.split_at_mut(split);
        for ((&(virtual_address, count), (pointer, canonical)), piece) in
            pieces.iter().zip(addresses).zip([first, second])
        {
            let mut value = [0; 8];
            value[..count].copy_from_slice(&piece[..count]);
            self.observe_memory(
                access,
                virtual_address,
                count as i32,
                i64::from_le_bytes(value),
            );
            if output.is_some() {
                unsafe { self.store_ram(pointer, &piece[..count], true) };
                self.note_guest_store(canonical, count);
            } else {
                unsafe { self.load_ram(pointer, &mut piece[..count]) };
            }
        }
        u64::from_le_bytes(bytes)
    }

    fn inline_page(&self, address: u32) -> *mut u8 {
        let offset = unsafe { self.direct_pages.get().add((address >> 12) as usize).read() };
        if offset.is_null() {
            return offset;
        }
        if self.thumb_only {
            offset
        } else {
            offset.wrapping_add((address & !4095) as usize)
        }
    }

    // Only unconditionally writable mappings have a non-null store bias.
    // The JIT still checks dynamic store observation and reservation guards.
    fn publish_store_page(&self, page: u32, bias: *mut u8) {
        let table = self.store_pages.get();
        if !table.is_null() {
            unsafe { table.add(page as usize).write(bias) };
        }
    }

    fn clear_inline_page(&self, page: u32) {
        self.publish_store_page(page, std::ptr::null_mut());
        unsafe {
            self.direct_pages
                .get()
                .add(page as usize)
                .write(std::ptr::null_mut())
        }
    }

    fn revoke_inline_stores(&self, watched: impl Fn(usize) -> bool) {
        self.touched_pages.borrow_mut().retain(|&page| {
            let pointer = self.inline_page(page << 12);
            if pointer.is_null() {
                return false;
            }
            if pointer.addr() & 1 != 0 || !watched(pointer.addr() & !4095) {
                return true;
            }
            // A new code watch changes store handling only. Reuse the read
            // translation while keeping stores on the checked path.
            let entry = unsafe { self.direct_pages.get().add(page as usize) };
            self.publish_store_page(page, std::ptr::null_mut());
            unsafe { entry.write(entry.read().map_addr(|bias| bias | 1)) };
            true
        });
        if !self.fastmem_regions.borrow().is_empty() && self.fastmem_page_size >= 4096 {
            self.code_tracker
                .watched_pages(|page| self.protect_fastmem_backing(page));
            for region in self.fastmem_regions.borrow().iter() {
                if !region.writable {
                    continue;
                }
                let subpages = region.len / 4096;
                for i in 0..subpages {
                    let backing_page = region.backing_base + i * 4096;
                    if watched(backing_page) {
                        let slot_vaddr = region
                            .vaddr
                            .wrapping_add((i * 4096) as u32 & !(self.fastmem_page_size as u32 - 1));
                        self.protect_fastmem_vaddr(slot_vaddr);
                    }
                }
            }
        }
    }

    fn clear_inline_table_only(&self) {
        self.native_generation
            .set(self.native_generation.get().wrapping_add(1));
        for page in self.touched_pages.borrow_mut().drain(..) {
            self.clear_inline_page(page);
        }
    }

    fn clear_fastmem(&self) {
        for region in self.fastmem_regions.borrow_mut().drain(..) {
            unsafe {
                ffi::dynarmic_fastmem_unmap(self.inst.get(), region.vaddr, region.len);
            }
        }
        self.fastmem_ro_pages.borrow_mut().clear();
        // Observed RAM cannot use fastmem. Treat the empty set as complete
        // until observe_backings changes the policy and clears it again.
        self.fastmem_populated.set(self.has_observed_backings.get());
    }

    fn vfp_permitted_shared(&self) -> bool {
        let inst = self.inst.get();
        let cpacr = if self.rprofile.is_none() && !self.thumb_only {
            unsafe { ffi::dynarmic_get_cpacr_guest_view(inst) }
        } else {
            unsafe { ffi::dynarmic_get_cp15(inst, 0, 1, 0, 2) }
        };
        let cpsr = unsafe { ffi::dynarmic_get_cpsr(inst) };
        status::vfp_permitted(cpacr, cpsr)
    }

    fn clear_inline_pages(&self) {
        self.clear_inline_table_only();
        self.clear_fastmem();
    }

    fn protect_fastmem_vaddr(&self, slot_vaddr: u32) {
        if self.fastmem_page_size < 4096 {
            return;
        }
        if self.fastmem_ro_pages.borrow_mut().insert(slot_vaddr) {
            unsafe {
                ffi::dynarmic_fastmem_protect(
                    self.inst.get(),
                    slot_vaddr,
                    self.fastmem_page_size,
                    false,
                );
            }
        }
    }

    fn protect_fastmem_backing(&self, backing_page: usize) {
        if self.fastmem_regions.borrow().is_empty() || self.fastmem_page_size < 4096 {
            return;
        }
        let slot_mask = !(self.fastmem_page_size as u32 - 1);
        let matches: Vec<u32> = self
            .fastmem_regions
            .borrow()
            .iter()
            .filter_map(|region| {
                if region.writable
                    && backing_page >= region.backing_base
                    && backing_page < region.backing_base + region.len
                {
                    let offset = (backing_page - region.backing_base) as u32;
                    Some(region.vaddr.wrapping_add(offset) & slot_mask)
                } else {
                    None
                }
            })
            .collect();
        for slot_vaddr in matches {
            self.protect_fastmem_vaddr(slot_vaddr);
        }
    }

    /// Keep fastmem from writing the pages of `observed_writes`.
    fn protect_observed_writes(&self) {
        let slot = self.fastmem_page_size as u64;
        let mut slots = Vec::new();
        for region in self.fastmem_regions.borrow().iter().filter(|r| r.writable) {
            let start = u64::from(region.vaddr);
            let end = start + region.len as u64;
            for &(first, last) in self.observed_writes.borrow().iter() {
                let from = start.max(u64::from(first) & !(slot - 1));
                let to = end.min(u64::from(last) + 1);
                slots.extend((from..to).step_by(slot as usize).map(|vaddr| vaddr as u32));
            }
        }
        for vaddr in slots {
            self.protect_fastmem_vaddr(vaddr);
        }
    }

    fn map_fastmem_region(&self, region: FastmemRegion) {
        if region.len == 0 {
            return;
        }
        let mapped = unsafe {
            ffi::dynarmic_fastmem_map(
                self.inst.get(),
                region.vaddr,
                region.backing_base as *mut c_void,
                region.len,
                region.writable,
            )
        };
        if mapped {
            self.fastmem_regions.borrow_mut().push(region);
        }
    }

    fn populate_fastmem(&self) {
        if self.fastmem_populated.get()
            || self.thumb_only
            || self.rprofile.is_some()
            || self.fastmem_page_size < 4096
            || !self.fastmem_page_size.is_power_of_two()
            || self.has_observed_backings.get()
        {
            return;
        }
        self.fastmem_populated.set(true);
        let slot_size = self.fastmem_page_size;
        let control = self
            .batch_memory_control
            .get()
            .unwrap_or_else(|| self.read_memory_control());
        let parallel = self.parallel_ram.get();
        let has_watch_set = self.window_write_pages.borrow().is_some();
        let allow_writes = !self.thumb_observe_stores.get()
            && (!parallel
                || (!self.thumb_only && self.store_gate.borrow().is_some())
                || has_watch_set);

        let mut regions = Vec::new();
        if control.sctlr & 1 == 0 {
            let mappings = self.mappings.borrow();
            for (&base, &mapping) in mappings.iter() {
                if base > u64::from(u32::MAX) {
                    break;
                }
                let Mapping::Backing {
                    bytes,
                    permissions,
                    ptr,
                    canonical_base,
                } = mapping
                else {
                    continue;
                };
                if permissions & 1 == 0 || bytes < slot_size {
                    continue;
                }
                let max_end = (u64::from(u32::MAX) + 1).min(base + bytes as u64);
                let phys_end = mappings
                    .range((
                        std::ops::Bound::Excluded(base),
                        std::ops::Bound::Excluded(max_end),
                    ))
                    .next()
                    .map_or(max_end, |(&other, _)| other);
                let slot_mask = slot_size - 1;
                let ptr_addr = ptr.addr().get();
                if (base as usize & slot_mask) != (ptr_addr & slot_mask) {
                    continue;
                }
                let align_up = (slot_size - (base as usize & slot_mask)) & slot_mask;
                let start = base + align_up as u64;
                if start >= phys_end {
                    continue;
                }
                let len = ((phys_end - start) as usize) & !slot_mask;
                if len == 0 {
                    continue;
                }
                regions.push(FastmemRegion {
                    vaddr: start as u32,
                    backing_base: ptr_addr + align_up,
                    canonical_base: canonical_base + align_up as u64,
                    len,
                    writable: allow_writes && (permissions & 2) != 0,
                });
            }
        } else {
            let mut pending: Option<FastmemRegion> = None;
            for idx in 0..4096u32 {
                let vaddr = idx << 20;
                let mut descriptors = [None; 2];
                let mut count = 0usize;
                let Ok(Ok(physical)) =
                    self.walk_native_page(vaddr, Access::Read, |pointer, value| {
                        if count < 2 {
                            descriptors[count] = Some((pointer, value));
                            count += 1;
                        }
                    })
                else {
                    if let Some(region) = pending.take() {
                        regions.push(region);
                    }
                    continue;
                };
                let [Some((l1_ptr, _)), None] = descriptors else {
                    if let Some(region) = pending.take() {
                        regions.push(region);
                    }
                    continue;
                };
                let mapped = self.mapping(physical, slot_size);
                let Some((
                    Mapping::Backing {
                        bytes,
                        permissions,
                        ptr,
                        canonical_base,
                    },
                    offset,
                )) = mapped
                else {
                    if let Some(region) = pending.take() {
                        regions.push(region);
                    }
                    continue;
                };
                let ptr_addr = ptr.addr().get();
                if permissions & 1 == 0 || !(ptr_addr + offset).is_multiple_of(slot_size) {
                    if let Some(region) = pending.take() {
                        regions.push(region);
                    }
                    continue;
                }
                let mut avail = (bytes - offset).min(1 << 20);
                if let Some((&other_base, _)) = self
                    .mappings
                    .borrow()
                    .range((
                        std::ops::Bound::Excluded(physical),
                        std::ops::Bound::Excluded(physical + avail as u64),
                    ))
                    .next()
                {
                    avail = (other_base - physical) as usize;
                }
                avail &= !(slot_size - 1);
                if avail == 0 {
                    if let Some(region) = pending.take() {
                        regions.push(region);
                    }
                    continue;
                }
                self.watch_code_backing(l1_ptr.cast());
                let writable = allow_writes
                    && (permissions & 2) != 0
                    && self
                        .walk_native_page(vaddr, Access::Write, |_, _| {})
                        .is_ok_and(|result| result.is_ok());
                let candidate = FastmemRegion {
                    vaddr,
                    backing_base: ptr_addr + offset,
                    canonical_base: canonical_base + offset as u64,
                    len: avail,
                    writable,
                };
                if let Some(prev) = pending.as_mut()
                    && prev.vaddr.wrapping_add(prev.len as u32) == candidate.vaddr
                    && prev.backing_base + prev.len == candidate.backing_base
                    && prev.canonical_base + prev.len as u64 == candidate.canonical_base
                    && prev.writable == candidate.writable
                    && candidate.len == (1 << 20)
                {
                    prev.len += candidate.len;
                } else {
                    if let Some(prev) = pending.replace(candidate) {
                        regions.push(prev);
                    }
                    if candidate.len < (1 << 20)
                        && let Some(prev) = pending.take()
                    {
                        regions.push(prev);
                    }
                }
            }
            if let Some(prev) = pending.take() {
                regions.push(prev);
            }
        }

        for region in regions {
            self.map_fastmem_region(region);
        }
        if !self.fastmem_regions.borrow().is_empty() {
            self.code_tracker
                .watched_pages(|page| self.protect_fastmem_backing(page));
            self.protect_observed_writes();
            if parallel && let Some(pages) = self.window_write_pages.borrow().clone() {
                let slot_mask = !(slot_size as u32 - 1);
                let protect_vaddrs: Vec<u32> = {
                    let mapped_regions = self.fastmem_regions.borrow();
                    mapped_regions
                        .iter()
                        .filter(|r| r.writable)
                        .flat_map(|r| {
                            let start = r.canonical_base;
                            let end = r.canonical_base + r.len as u64;
                            let vaddr = r.vaddr;
                            pages.range(start..end).map(move |&watch| {
                                vaddr.wrapping_add((watch - start) as u32) & slot_mask
                            })
                        })
                        .collect()
                };
                for slot_vaddr in protect_vaddrs {
                    self.protect_fastmem_vaddr(slot_vaddr);
                }
            }
        }
    }

    fn install_inline_page(&self, address: u32, pointer: *mut u8, access: Access) {
        let previous = self.inline_page(address);
        if !previous.is_null() && (previous.addr() & 1 == 0 || access != Access::Write) {
            return;
        }
        let within = (address & 4095) as usize;
        // A watched backing can never gain inline write access. Preserve its
        // existing read entry when the checked store uses the same bytes.
        if access == Access::Write
            && !previous.is_null()
            && previous.map_addr(|p| p & !1).wrapping_add(within) == pointer
            && self.code_tracker.watched(pointer)
        {
            return;
        }
        let guest_page = address & !4095;
        let Some((checked, NativeAccess::Ram(backing_page, canonical))) =
            self.native_page(guest_page, 4096, Access::Read)
        else {
            return;
        };
        let watches = self.direct_code_watches.get();
        let pointer_mask = if watches.is_null() { 1 } else { 3 };
        if backing_page.addr() & pointer_mask != 0 || unsafe { backing_page.add(within) } != pointer
        {
            return;
        }
        for (descriptor, _) in checked.descriptors.into_iter().flatten() {
            self.watch_code_backing(descriptor.cast());
        }
        // A code watch covers a host page: it finds this slot, and the slot
        // finds its watched words, only when the guest page is one host
        // page. Stores to any other backing stay on the checked path.
        let write_allowed = backing_page.addr().is_multiple_of(4096)
            && !self.thumb_observe_stores.get()
            && !self.write_observed(guest_page, 4096)
            && (access == Access::Write
                || !self.has_observed_backings.get()
                || backing_page.addr() == self.last_marked_page.get())
            && self.inline_writes_allowed(backing_page, canonical)
            && (self.rprofile.is_none() && access == Access::Write
                || self
                    .native_page(guest_page, 4096, Access::Write)
                    .is_some_and(|(page, prepared)| {
                        matches!(prepared, NativeAccess::Ram(_, _))
                            && page.physical_page == checked.physical_page
                    }));
        let base = if self.thumb_only {
            backing_page
        } else {
            backing_page.wrapping_sub(guest_page as usize)
        };
        if base.is_null() {
            return;
        }
        let page = address >> 12;
        let slot = unsafe { self.direct_pages.get().add(page as usize) };
        let tag = if !write_allowed {
            1
        } else if let Some(words) = self.code_tracker.watched_words(pointer) {
            if (self.sole_code_translator.get() || self.concurrent_code_watches.get())
                && !watches.is_null()
            {
                unsafe { watches.add(page as usize).write(words.as_ptr().cast()) };
                3
            } else {
                1
            }
        } else {
            0
        };
        let tagged = base.map_addr(|p| p | tag);
        unsafe { slot.write(tagged) };
        self.publish_store_page(page, if tag == 0 { base } else { std::ptr::null_mut() });
        if previous.is_null() {
            self.touched_pages.borrow_mut().push(page);
        }
    }

    fn inline_writes_allowed(&self, backing_page: *mut u8, canonical: u64) -> bool {
        !self.parallel_ram.get()
            || (backing_page.addr().is_multiple_of(4096)
                && self.outside_write_watches(canonical, 4096))
            || (!self.thumb_only
                && self.window_write_pages.borrow().is_none()
                && self.store_gate.borrow().is_some())
    }

    fn outside_write_watches(&self, canonical: u64, size: usize) -> bool {
        let Some(end) = canonical
            .checked_add(size as u64)
            .filter(|&end| end > canonical)
        else {
            return false;
        };
        let mask = !(exclusive::WRITE_WATCH_PAGE - 1);
        let first = canonical & mask;
        let last = (end - 1) & mask;
        self.window_write_pages
            .borrow()
            .as_ref()
            .is_some_and(|pages| {
                if first == last {
                    !pages.contains(&first)
                } else {
                    pages.range(first..=last).next().is_none()
                }
            })
    }

    fn write_transfer(word: u32) -> bool {
        if (word >> 25) & 7 <= 1 && word & 0x0e10_00f0 == 0x0000_00d0 {
            return false;
        }
        word & (1 << 20) == 0
    }

    fn guarded_span(&self, word: u32, base: u32) -> (u32, u32) {
        let major = (word >> 25) & 7;
        let before = word & (1 << 24) != 0;
        let up = word & (1 << 23) != 0;
        if major == 4 {
            let len = 4 * (word & 0xffff).count_ones();
            let start = if up {
                base.wrapping_add(4 * u32::from(before))
            } else {
                base.wrapping_sub(len - 4 * u32::from(!before))
            };
            return (start, len);
        }
        let extra = major <= 1;
        let len = if extra {
            if word & 0x0e10_00d0 == 0x0000_00d0 {
                8
            } else if word & 0x60 == 0x40 {
                1
            } else {
                2
            }
        } else if word & (1 << 22) != 0 {
            1
        } else {
            4
        };
        if !before {
            return (base, len);
        }
        let immediate = if extra {
            word & (1 << 22) != 0
        } else {
            word & (1 << 25) == 0
        };
        let offset = if immediate {
            if extra {
                ((word >> 4) & 0xf0) | (word & 15)
            } else {
                word & 4095
            }
        } else {
            let raw = unsafe { ffi::dynarmic_get_reg(self.inst.get(), word & 15) };
            if extra {
                raw
            } else {
                let count = (word >> 7) & 31;
                match (word >> 5) & 3 {
                    0 => raw << count,
                    1 => {
                        if count != 0 {
                            raw >> count
                        } else {
                            0
                        }
                    }
                    2 => ((raw as i32) >> if count == 0 { 31 } else { count }) as u32,
                    _ if count != 0 => raw.rotate_right(count),
                    _ => {
                        let flags = unsafe { ffi::dynarmic_get_cpsr(self.inst.get()) };
                        (raw >> 1) | ((flags & (1 << 29)) << 2)
                    }
                }
            }
        };
        (
            if up {
                base.wrapping_add(offset)
            } else {
                base.wrapping_sub(offset)
            },
            len,
        )
    }

    fn native_access(&self, address: u32, len: usize, access: Access) -> Option<NativeAccess> {
        self.native_page(address, len, access)
            .map(|(_, prepared)| prepared)
    }

    /// Whether a later mapping shadows part of this RAM page's first `len`
    /// bytes.
    fn shadowed(&self, page: &NativePage, len: u64) -> bool {
        let span = (
            std::ops::Bound::Excluded(page.mapped_base),
            std::ops::Bound::Excluded(page.physical_page + len),
        );
        self.mappings.borrow().range(span).next().is_some()
    }

    fn tracked_thumb_store_span(&self, start: u32, len: usize) -> Option<GuardedTransfer> {
        let (page, NativeAccess::Ram(pointer, canonical)) =
            self.native_page(start, len, Access::Write)?
        else {
            return None;
        };
        // The entire transfer must use this backing, even if its first word
        // does.
        if self.shadowed(&page, u64::from(start & 4095) + len as u64)
            || self.code_tracker.overlaps(pointer, len)
        {
            return None;
        }
        Some(GuardedTransfer::Span {
            next: start,
            remaining: len,
            pointer,
            canonical,
        })
    }

    #[inline]
    fn native_page(
        &self,
        address: u32,
        len: usize,
        access: Access,
    ) -> Option<(NativePage, NativeAccess)> {
        let page = address >> 12;
        let offset = (address & 4095) as usize;
        if len > 4096 - offset {
            return None;
        }
        let generation = self.native_generation.get();
        let group = match access {
            Access::Read => 0,
            Access::Write => 1,
            Access::Fetch => 2,
        };
        // Descriptor-backed entries must still validate both live words.
        // An identity mapping can reuse its translation until the generation
        // changes. Always recheck mapping bounds and access permissions.
        let ram = &self.recent_ram[group];
        if let Some(cached) = ram.get()
            && cached.page == page
            && cached.generation == generation
            && let Some(prepared) = cached.prepare(offset, len, access)
        {
            return Some((cached, prepared));
        }
        let device = self.recent_device.get(group);
        if let Some(cached) = device.and_then(Cell::get)
            && cached.page == page
            && cached.generation == generation
            && let Some(prepared) = cached.prepare(offset, len, access)
        {
            return Some((cached, prepared));
        }
        // Fold page-number bits so equal offsets in distant regions can coexist.
        let index = (page ^ (page >> 4) ^ (page >> 8)) as usize & (NATIVE_PAGES_PER_ACCESS - 1);
        let slot = &self.native_pages[group][index];
        let (cached, prepared) = if let Some(cached) = slot.get()
            && cached.generation == generation
            && cached.page == page
            && cached
                .descriptors
                .into_iter()
                .flatten()
                .all(|(pointer, value)| u32::from_le_bytes(self.load_ram_word(pointer)) == value)
            && let Some(prepared) = cached.prepare(offset, len, access)
        {
            (cached, prepared)
        } else {
            let (physical, descriptors) =
                self.native_translation(address, access, group, generation)?;
            let (mapping, mapped_offset) = self.mapping(physical, len)?;
            let cached = NativePage {
                generation,
                page,
                physical_page: physical.checked_sub(offset as u64)?,
                mapped_base: physical - mapped_offset as u64,
                mapping,
                descriptors,
            };
            let prepared = cached.prepare(offset, len, access)?;
            slot.set(Some(cached));
            (cached, prepared)
        };
        if cached.descriptors == [None; 2] {
            match prepared {
                NativeAccess::Ram(..) => ram.set(Some(cached)),
                NativeAccess::Mmio(_) => device?.set(Some(cached)),
            }
        }
        Some((cached, prepared))
    }

    fn native_translation(
        &self,
        address: u32,
        access: Access,
        group: usize,
        generation: u64,
    ) -> Option<(u64, TableDescriptors)> {
        let section = address >> NATIVE_SECTION_SHIFT;
        let offset = u64::from(address & ((1 << NATIVE_SECTION_SHIFT) - 1));
        let slot = self.rprofile.is_none().then(|| {
            let index = (section ^ (section >> 3)) as usize & (NATIVE_SECTIONS_PER_ACCESS - 1);
            &self.native_sections[group][index]
        });
        if let Some(cached) = slot.and_then(Cell::get)
            && cached.generation == generation
            && cached.section == section
            && u32::from_le_bytes(self.load_ram_word(cached.descriptor.0)) == cached.descriptor.1
        {
            return Some((
                cached.physical_base + offset,
                [Some(cached.descriptor), None],
            ));
        }
        let mut descriptors = [None; 2];
        let mut count = 0;
        let physical = self
            .walk_native_page(address, access, |pointer, value| {
                descriptors[count] = Some((pointer, value));
                count += 1;
            })
            .ok()?
            .ok()?;
        // One first-level descriptor covers exactly 1 MiB of this walk.
        // Neighboring descriptors still require independent checks.
        if let Some(slot) = slot
            && let [Some(descriptor), None] = descriptors
            && descriptor.1 & 2 != 0
        {
            slot.set(Some(NativeSection {
                generation,
                section,
                physical_base: physical.checked_sub(offset)?,
                descriptor,
            }));
        }
        Some((physical, descriptors))
    }

    /// The RAM word behind `address` where [`Self::native_page`] would answer
    /// a fetch from a page it already holds: the same entries in the same
    /// order under the same checks (generation, both live descriptor words,
    /// mapping bounds and execute permission), read in place instead of
    /// copied out. `None` leaves the fetch to `native_page`, which alone
    /// fills and promotes entries.
    #[inline]
    fn kept_fetch_word(&self, address: u32) -> Option<*const [u8; 4]> {
        const FETCH: usize = 2;
        let page = address >> 12;
        let offset = (address & 4095) as usize;
        if offset > 4096 - 4 {
            return None;
        }
        let generation = self.native_generation.get();
        let held = |cell: &Cell<Option<NativePage>>, flat: bool| {
            // SAFETY: nothing writes the cell while this reference lives.
            let cached = unsafe { &*cell.as_ptr() }.as_ref()?;
            if cached.page != page || cached.generation != generation {
                return None;
            }
            if !flat {
                // `native_page` promotes a page behind no descriptor.
                if cached.descriptors == [None; 2] {
                    return None;
                }
                for (pointer, value) in cached.descriptors.into_iter().flatten() {
                    if u32::from_le_bytes(self.load_ram_word(pointer)) != value {
                        return None;
                    }
                }
            }
            match cached.prepare(offset, 4, Access::Fetch)? {
                NativeAccess::Ram(pointer, _) => Some(pointer.cast_const().cast()),
                NativeAccess::Mmio(_) => None,
            }
        };
        if let Some(pointer) = held(&self.recent_ram[FETCH], true) {
            return Some(pointer);
        }
        let index = (page ^ (page >> 4) ^ (page >> 8)) as usize & (NATIVE_PAGES_PER_ACCESS - 1);
        held(&self.native_pages[FETCH][index], false)
    }

    fn fetch_with_cached_page(&self, address: u32) -> Result<Result<u32, u32>, String> {
        if let Some(pointer) = self.kept_fetch_word(address) {
            return Ok(Ok(u32::from_le_bytes(self.load_ram_word(pointer))));
        }
        self.fetch_page_miss(address)
    }

    fn fetch_page_miss(&self, address: u32) -> Result<Result<u32, u32>, String> {
        if let Some(NativeAccess::Ram(pointer, _)) = self.native_access(address, 4, Access::Fetch) {
            Ok(Ok(u32::from_le_bytes(self.load_ram_word(pointer.cast()))))
        } else {
            self.fetch(address)
        }
    }

    fn access(&self, address: u32, size: usize, output: Option<u64>) -> u64 {
        self.access_at(address, size, output, None, false)
    }

    /// Entries of a native run at an access `elapsed` instructions in. The
    /// board counts the accessing instruction as entered; an A32 block's
    /// elapsed count stops before it.
    #[inline]
    fn entered_at(&self, elapsed: u64) -> u64 {
        elapsed + u64::from(!self.thumb_only)
    }

    #[inline]
    fn repeat_projected_read(&self, address: u32, elapsed: u64) -> Option<u32> {
        let slot = (address as usize >> 2) & 31;
        let mut windows = self.native_read_windows.borrow_mut();
        let cached = windows[slot].as_mut()?;
        if cached.address != address
            || cached.generation != self.native_generation.get()
            || self.transfer.get().is_some()
            || cached
                .window
                .generation
                .is_some_and(|(ptr, expected)| unsafe {
                    (*ptr).load(Ordering::Acquire) != expected
                })
            || !cached
                .descriptors
                .iter()
                .flatten()
                .all(|&(pointer, value)| u32::from_le_bytes(self.load_ram_word(pointer)) == value)
        {
            return None;
        }
        let anchor = self.read_anchor.get()?;
        let relative = self
            .native_base
            .get()
            .checked_add(self.entered_at(elapsed))?
            .checked_sub(anchor.entries)?;
        if relative >= cached.entry_limit {
            return None;
        }
        let value = match cached.window.countdown_expiry {
            Some(expiry) => (expiry - anchor.clock.after(relative).ok()?.now - 1) as u32,
            None => cached.value as u32,
        };
        cached.additional_reads += 1;
        self.projected_reads.set(self.projected_reads.get() + 1);
        Some(value)
    }

    fn direct_read_cache(
        &self,
        address: u32,
        anchor: DeviceReadAnchor,
        page: NativePage,
        value: u64,
        countdown_expiry: Option<u64>,
        generation: Option<(*const std::sync::atomic::AtomicU32, u32)>,
        entry_limit: u64,
    ) -> Option<ffi::DynarmicDirectRead> {
        // The JIT reads at `origin - remaining`, the same entry count as
        // `entered_at` for the access.
        let origin = self
            .native_base
            .get()
            .checked_add(self.entered_at(self.native_budget.get()))?
            .checked_sub(anchor.entries)?;
        let (value, denominator, numerator, scaled_origin) = match countdown_expiry {
            Some(expiry) => {
                let (numerator, denominator) = anchor.clock.ratio.parts();
                let scaled_origin = origin
                    .checked_mul(denominator)?
                    .checked_add(anchor.clock.phase)?;
                let initial_value = expiry.checked_sub(anchor.clock.now)?.checked_sub(1)?;
                (initial_value, denominator, numerator, scaled_origin)
            }
            None => (value, 0, 0, 0),
        };
        static UNCHANGED_DESCRIPTOR: u32 = 0;
        let inactive = (&raw const UNCHANGED_DESCRIPTOR).cast();
        let [
            (first_descriptor, first_value),
            (mut second_descriptor, mut second_value),
        ] = page
            .descriptors
            .map(|descriptor| descriptor.unwrap_or((inactive, 0)));
        if let Some((gen_ptr, gen_expected)) = generation {
            if page.descriptors[1].is_some() {
                return None;
            }
            second_descriptor = gen_ptr.cast();
            second_value = gen_expected;
        }
        Some(ffi::DynarmicDirectRead {
            remaining_floor: origin.saturating_sub(entry_limit),
            value: u64::from(value as u32),
            count: 0,
            first_descriptor: first_descriptor.cast(),
            second_descriptor: second_descriptor.cast(),
            expected: u64::from(first_value) | (u64::from(second_value) << 32),
            denominator,
            numerator,
            scaled_origin,
            address,
        })
    }

    fn inline_access(&self, address: u32, size: usize, output: Option<u64>) -> Option<u64> {
        let address = u64::from(address);
        let device = self
            .inline_devices
            .borrow()
            .iter()
            .find(|device| address.wrapping_sub(device.base) < device.bytes)
            .cloned()?;
        (device.access)(address - device.base, size as u8, output)
    }

    fn flush_direct_read(&self) {
        let cache = unsafe { &mut *self.direct_read.get() };
        let inline = cache.count;
        cache.address = u32::MAX;
        cache.remaining_floor = u64::MAX;
        cache.count = 0;
        if inline != 0 {
            #[cfg(test)]
            self.inline_device_reads
                .set(self.inline_device_reads.get() + inline);
            self.projected_reads
                .set(self.projected_reads.get() + inline);
            if let Some(cached) =
                self.native_read_windows.borrow_mut()[self.direct_read_slot.get()].as_mut()
            {
                cached.additional_reads += inline;
            }
        }
    }

    fn project_read(
        &self,
        address: u32,
        page: NativePage,
        prepared: PreparedMmio,
        elapsed: Option<u64>,
    ) -> Option<u64> {
        let anchor = self.read_anchor.get()?;
        let entries = self
            .native_base
            .get()
            .checked_add(self.entered_at(elapsed?))?;
        let relative = entries.checked_sub(anchor.entries)?;
        self.flush_direct_read();
        let at = anchor.clock.after(relative).ok()?.now;
        let read = if let Some(shared_id) = prepared.shared_id {
            self.shared_mmio.borrow()[shared_id as usize].project_read(at, prepared.offset, 4)?
        } else {
            let project = prepared.project?;
            unsafe { project(prepared.offset, 4, at, prepared.callbacks.data) }?
        };
        if let Some(window) = read.window
            && let Ok(entry_limit) =
                anchor
                    .clock
                    .ratio
                    .budget(anchor.clock.now, anchor.clock.phase, window.before)
            && relative < entry_limit
        {
            let slot = (address as usize >> 2) & 31;
            self.native_read_windows_active.set(true);
            let evicted = self.native_read_windows.borrow_mut()[slot].replace(NativeReadWindow {
                address,
                generation: page.generation,
                descriptors: page.descriptors,
                data: prepared.callbacks.data,
                entry_limit,
                value: read.value,
                window,
                additional_reads: 0,
            });
            if let Some(old) = evicted
                && old.additional_reads != 0
            {
                unsafe { (old.window.account)(old.window.source, old.additional_reads, old.data) };
            }
            if cfg!(target_endian = "little")
                && let Some(cache) = self.direct_read_cache(
                    address,
                    anchor,
                    page,
                    read.value,
                    window.countdown_expiry,
                    window.generation,
                    entry_limit,
                )
            {
                self.direct_read_slot.set(slot);
                // JIT execution and its callbacks are on this CPU's Rust thread.
                unsafe { self.direct_read.get().write(cache) };
            }
        }
        Some(read.value)
    }

    fn account_read_window(&self) {
        if !self.native_read_windows_active.replace(false) {
            return;
        }
        self.flush_direct_read();
        let mut windows = self.native_read_windows.borrow_mut();
        for slot in windows.iter_mut() {
            if let Some(cached) = slot.take()
                && cached.additional_reads != 0
            {
                unsafe {
                    (cached.window.account)(
                        cached.window.source,
                        cached.additional_reads,
                        cached.data,
                    )
                };
            }
        }
    }

    fn batch_access_progress(&self) -> Option<u64> {
        let remaining = unsafe { ffi::dynarmic_access_ticks_remaining(self.inst.get()) };
        let before = self.native_budget.get().checked_sub(remaining)?;
        self.native_base.get().checked_add(before)?.checked_add(1)
    }

    /// Serve a Thumb device access from inside a batch, where Dynarmic
    /// recorded its exact position: board callbacks see the same entry count
    /// and PC as in a single step. The batch stops after the instruction
    /// when the run must recheck before the next one: the board lowered the
    /// limit (a new deadline or a ready exception), stopped the core, or
    /// the access changed code.
    fn device_access_in_batch(
        &self,
        address: u32,
        size: usize,
        output: Option<u64>,
    ) -> Option<u64> {
        self.access_progress
            .set(Some(self.batch_access_progress()?));
        self.batching.set(false);
        let value = self.access_at(address, size, output, None, false);
        self.batching.set(true);
        self.access_progress.set(None);
        if self.limit_lowered.replace(false)
            || self.stopped.get()
            || self.fault.borrow().is_some()
            || self.invalidations.borrow().pending()
        {
            self.served_in_batch.set(true);
            unsafe { ffi::dynarmic_halt_after_access(self.inst.get()) };
        }
        Some(value)
    }

    /// Serve an A32 device transfer of one or two registers from inside a
    /// serialized batch. Translated code has committed every guest register
    /// before an access and Dynarmic knows its position, so the device sees
    /// the entry count, PC and registers of a single step.
    ///
    /// The batch goes on only where the run after that step would start it
    /// again: the limit still reaches the batch's end, no interrupt is taken,
    /// nothing stopped the core and no translated code changed. Otherwise it
    /// leaves at the access and the run retires the instruction, without
    /// asking the device again. `None` leaves the access to a replay.
    #[allow(clippy::too_many_arguments)]
    fn a32_device_access(
        &self,
        address: u32,
        size: usize,
        output: Option<u64>,
        prepared: PreparedMmio,
        physical: u64,
        elapsed: Option<u64>,
        transfer: Option<GuardedTransfer>,
    ) -> Option<u64> {
        let inst = self.inst.get();
        let cpsr = unsafe { ffi::dynarmic_get_cpsr(inst) };
        // A replay decodes Thumb and a big-endian pair.
        if self.parallel_ram.get()
            || cpsr & 0x20 != 0
            || (size == 8 && cpsr & 0x200 != 0)
            || (output.is_some() && self.write_observed(address, size))
        {
            return None;
        }
        let progress = match elapsed {
            Some(elapsed) => self.native_base.get() + self.entered_at(elapsed),
            None => self.batch_access_progress()?,
        };
        let pc = unsafe { ffi::dynarmic_get_reg(inst, 15) };
        let word = self.fetch_with_cached_page(pc).ok()?.ok()?;
        // The translation has written the base register back. A step shows the
        // device the original, except a single transfer on a Cortex-R5.
        let base = (word >> 16) & 15;
        let original = match transfer {
            Some(GuardedTransfer::Start { base, .. }) => Some(base),
            _ if word & (1 << 24) == 0 => Some(address),
            _ => None,
        };
        let shown = original
            .filter(|_| size == 8 || self.rprofile.is_none())
            .map(|original| (unsafe { ffi::dynarmic_get_reg(inst, base) }, original));
        self.access_progress.set(Some(progress));
        self.account_read_window();
        self.read_anchor.set(None);
        self.device_accessed.set(true);
        self.batching.set(false);
        if let Some((_, original)) = shown {
            unsafe { ffi::dynarmic_set_reg(inst, base, original) };
        }
        // Saved state holds the count of writes. A step counts them, except
        // for the words `complete_mmio` finishes.
        let counted = output.is_some()
            && self.parallel_domain.borrow().is_none()
            && !plain_transfer(word, cpsr);
        let PreparedMmio {
            callbacks, offset, ..
        } = prepared;
        let part = |at: u64, bytes: usize, output: Option<u64>| {
            let mask = u64::MAX >> (64 - 8 * bytes);
            match output {
                None => unsafe {
                    (callbacks.read)(offset + at, bytes as u32, callbacks.data) & mask
                },
                Some(value) => {
                    if counted {
                        self.note_guest_store(physical + at, bytes);
                    }
                    unsafe {
                        (callbacks.write)(offset + at, bytes as u32, value & mask, callbacks.data)
                    };
                    0
                }
            }
        };
        let value = if size == 8 {
            // The device bus is one word wide, and the second access sees the
            // first register loaded.
            let low = part(0, 4, output);
            if output.is_none() {
                unsafe { ffi::dynarmic_set_reg(inst, (word >> 12) & 15, low as u32) };
            }
            low | part(4, 4, output.map(|value| value >> 32)) << 32
        } else {
            part(0, size, output)
        };
        if let Some((updated, _)) = shown {
            unsafe { ffi::dynarmic_set_reg(inst, base, updated) };
        }
        self.batching.set(true);
        self.device_accessed.set(false);
        self.access_progress.set(None);
        #[cfg(test)]
        self.batch_accesses.set(self.batch_accesses.get() + 1);
        let stop = self.stopped.get();
        if self.limit_lowered.replace(false)
            || stop
            || (self.live_irq() && cpsr & 0x80 == 0)
            || self.fault.borrow().is_some()
            || self.invalidations.borrow().pending()
        {
            self.completed_inline_mmio.set(Some(CompletedInlineMmio {
                size,
                value,
                is_write: output.is_some(),
                stop,
            }));
            unsafe { ffi::dynarmic_abort_access(inst) };
        }
        Some(value)
    }

    /// A polled register's read through the cache of `thumb_fast_reads`:
    /// `None` without a cached register, otherwise the fast read's result.
    /// A read the device declined must not be asked again: it can consume.
    fn cached_fast_read(
        &self,
        address: u32,
        size: usize,
        elapsed: Option<u64>,
    ) -> Option<Option<u64>> {
        let hits = self.fast_read_hits.borrow();
        let hit = hits[fast_read_slot(address)].as_ref().filter(|hit| {
            hit.address == address
                && hit.size == size
                && hit.generation == self.native_generation.get()
        })?;
        Some(self.fast_read(hit, elapsed))
    }

    fn fast_read(&self, hit: &FastReadHit, elapsed: Option<u64>) -> Option<u64> {
        let tick = self.guest_clock.get().and_then(|clock| {
            // Halfword and byte callbacks use the same recorded entry
            // position as ordinary MMIO.
            let entries = elapsed
                .map(|elapsed| self.batch_entries.get().saturating_add(elapsed))
                .or_else(|| self.batch_access_progress())?;
            clock.after(entries).ok().map(|clock| clock.now)
        });
        hit.reads
            .iter()
            .find_map(|read| read.read_at(hit.offset, hit.size as u32, tick))
    }

    fn access_at(
        &self,
        address: u32,
        size: usize,
        output: Option<u64>,
        elapsed: Option<u64>,
        user_access: bool,
    ) -> u64 {
        if self.thumb_only && self.batching.get() {
            if let Some(value) = output
                && let Some(GuardedTransfer::Span {
                    next,
                    remaining,
                    pointer,
                    canonical,
                }) = self.transfer.take()
            {
                if address != next || size > remaining {
                    self.fail(
                        Fault::WriteProtected,
                        "Dynarmic Thumb store left its checked span".into(),
                    );
                    return 0;
                }
                #[cfg(test)]
                self.thumb_ram_store_callbacks
                    .set(self.thumb_ram_store_callbacks.get() + 1);
                unsafe { self.store_ram(pointer, &value.to_le_bytes()[..size], false) };
                self.note_guest_store(canonical, size);
                if size < remaining {
                    self.transfer.set(Some(GuardedTransfer::Span {
                        next: next.wrapping_add(size as u32),
                        remaining: remaining - size,
                        pointer: unsafe { pointer.add(size) },
                        canonical: canonical + size as u64,
                    }));
                } else if self.invalidations.borrow().pending() {
                    // The preflighted transfer ends its block. A peer may
                    // have registered a watch after preflight.
                    unsafe { ffi::dynarmic_halt_after_access(self.inst.get()) };
                }
                return 0;
            }
            let access = if output.is_some() {
                Access::Write
            } else {
                Access::Read
            };
            if output.is_some() && self.concurrent_code_watches.get() {
                // A raised guard sends every translated store here; settle it
                // so the next stores can stay inline.
                self.sync_code_watch_guard();
            }
            let transfer_rejected = self.thumb_transfer_rejected.replace(false);
            let mut fast_read_declined = false;
            if output.is_none() && !transfer_rejected {
                match self.cached_fast_read(address, size, elapsed) {
                    Some(Some(value)) => return value,
                    Some(None) => fast_read_declined = true,
                    None => {}
                }
            }
            let mut device = false;
            if !transfer_rejected
                && (output.is_none() || !self.stores_observed())
                && let Some((page, mapping)) = self.native_page(address, size, access)
            {
                device = matches!(mapping, NativeAccess::Mmio(_));
                match mapping {
                    NativeAccess::Ram(pointer, canonical)
                        if output.is_none() || !self.code_tracker.overlaps(pointer, size) =>
                    {
                        if cfg!(any(target_arch = "aarch64", target_arch = "x86_64")) {
                            self.install_inline_page(address, pointer, access);
                        }
                        if let Some(value) = output {
                            #[cfg(test)]
                            self.thumb_ram_store_callbacks
                                .set(self.thumb_ram_store_callbacks.get() + 1);
                            unsafe { self.store_ram(pointer, &value.to_le_bytes()[..size], false) };
                            if self.parallel_ram.get() {
                                self.note_guest_store(canonical, size);
                            }
                            return 0;
                        }
                        let mut value = [0; 8];
                        unsafe { self.load_ram(pointer, &mut value[..size]) };
                        return u64::from_le_bytes(value);
                    }
                    NativeAccess::Mmio(prepared) if output.is_none() && !fast_read_declined => {
                        let reads = self.thumb_fast_reads.borrow();
                        if let Some(reads) = reads.get(&page.mapped_base) {
                            let first = reads
                                .partition_point(|read| read.register_offset < prepared.offset);
                            let count = reads[first..]
                                .iter()
                                .take_while(|read| read.register_offset == prepared.offset)
                                .count();
                            if count != 0 {
                                let hit = FastReadHit {
                                    generation: page.generation,
                                    address,
                                    size,
                                    offset: prepared.offset,
                                    reads: reads[first..first + count].into(),
                                };
                                let value = self.fast_read(&hit, elapsed);
                                // `native_page` revalidates pages behind
                                // translation tables on each access; only flat
                                // pages are cached.
                                if page.descriptors.iter().all(Option::is_none) {
                                    self.fast_read_hits.borrow_mut()[fast_read_slot(address)] =
                                        Some(hit);
                                }
                                if let Some(value) = value {
                                    return value;
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            if !transfer_rejected
                && (output.is_none() || !self.stores_observed())
                && let Some(value) = self.inline_access(address, size, output)
            {
                return value;
            }
            if device && let Some(value) = self.device_access_in_batch(address, size, output) {
                return value;
            }
            // Other accesses and observed stores run once in a single step,
            // where board callbacks see the entry's exact count and PC.
            self.replay_memory.set(Some(address));
            unsafe { ffi::dynarmic_abort_access(self.inst.get()) };
            return 0;
        }
        if self.batching.get() {
            let access = if output.is_some() {
                Access::Write
            } else {
                Access::Read
            };
            let transfer = self.transfer.take();
            let len = match transfer {
                Some(GuardedTransfer::Start { word, .. }) if word & 0x0e00_0000 == 0x0800_0000 => {
                    4 * (word & 0xffff).count_ones() as usize
                }
                Some(GuardedTransfer::Start { word, .. }) if word & 0x0e10_00d0 == 0x0000_00d0 => 8,
                _ => size,
            };
            let memory = match transfer {
                Some(GuardedTransfer::Span {
                    next,
                    remaining,
                    pointer,
                    canonical,
                }) if next == address && size <= remaining => Some((pointer, canonical, remaining)),
                _ => match self.native_page(address, len, access) {
                    Some((_, NativeAccess::Ram(pointer, canonical))) => {
                        Some((pointer, canonical, len))
                    }
                    Some((page, NativeAccess::Mmio(prepared))) if len == size => {
                        let single_access = !matches!(transfer, Some(GuardedTransfer::Span { .. }))
                            && !matches!(
                                transfer,
                                Some(GuardedTransfer::Start { word, .. })
                                    if word & 0x0e00_0000 == 0x0800_0000
                            );
                        if output.is_none()
                            && size == 4
                            && single_access
                            && let Some(value) = self.project_read(address, page, prepared, elapsed)
                        {
                            self.projected_reads.set(self.projected_reads.get() + 1);
                            return value;
                        }
                        if single_access
                            && let Some(shared_id) = prepared.shared_id
                            && let Some(clock) = self.guest_clock.get()
                            // An IRQ or a stop needs finish_inline_mmio, which
                            // decodes ARM words. Replay Thumb before dispatch.
                            && unsafe { ffi::dynarmic_get_cpsr(self.inst.get()) } & 0x20 == 0
                        {
                            let used = elapsed.or_else(|| {
                                let rem = unsafe {
                                    ffi::dynarmic_access_ticks_remaining(self.inst.get())
                                };
                                (rem != u64::MAX)
                                    .then(|| self.native_budget.get().saturating_sub(rem))
                            });
                            if let Some(used) = used
                                && let Ok(at) =
                                    clock.after(self.native_base.get() + self.entered_at(used))
                            {
                                self.account_read_window();
                                let port = self.shared_mmio.borrow()[shared_id as usize].clone();
                                match port.access_native(
                                    at.now,
                                    prepared.offset,
                                    size as u32,
                                    output,
                                ) {
                                    Some(Ok((value, stop))) => {
                                        let irq_ready = self.live_irq()
                                            && unsafe { ffi::dynarmic_get_cpsr(self.inst.get()) }
                                                & 0x80
                                                == 0;
                                        if stop || irq_ready {
                                            if stop {
                                                self.stopped.set(true);
                                            }
                                            self.completed_inline_mmio.set(Some(
                                                CompletedInlineMmio {
                                                    size,
                                                    value,
                                                    is_write: output.is_some(),
                                                    stop,
                                                },
                                            ));
                                            unsafe { ffi::dynarmic_abort_access(self.inst.get()) };
                                            return 0;
                                        }
                                        return value;
                                    }
                                    Some(Err(err)) => {
                                        let mut pending = self.fault.borrow_mut();
                                        if pending.is_none() {
                                            *pending = Some(ExecutionError::Backend(err));
                                        }
                                        unsafe { ffi::dynarmic_abort_access(self.inst.get()) };
                                        return 0;
                                    }
                                    None => {}
                                }
                            }
                        }
                        if single_access
                            && let Some(value) = self.a32_device_access(
                                address,
                                size,
                                output,
                                prepared,
                                page.physical_page + u64::from(address & 4095),
                                elapsed,
                                transfer,
                            )
                        {
                            return value;
                        }
                        self.replay_mmio.set(Some(prepared));
                        None
                    }
                    _ => None,
                },
            };
            if output.is_some()
                && self.parallel_ram.get()
                && (!self.thumb_only || self.concurrent_code_watches.get())
            {
                self.sync_code_watch_guard();
            }
            if let Some((pointer, canonical, room)) = memory
                && (output.is_none()
                    || !(self.code_tracker.overlaps(pointer, room)
                        || self.write_observed(address, room)))
            {
                if room > size {
                    self.transfer.set(Some(GuardedTransfer::Span {
                        next: address.wrapping_add(size as u32),
                        remaining: room - size,
                        pointer: unsafe { pointer.add(size) },
                        canonical: canonical + size as u64,
                    }));
                }
                if let Some(value) = output {
                    unsafe {
                        std::ptr::copy_nonoverlapping(value.to_le_bytes().as_ptr(), pointer, size)
                    };
                    self.mark_backing_write(pointer, size);
                    self.note_guest_store(canonical, size);
                }
                if room >= size {
                    self.install_inline_page(address, pointer, access);
                }
                if output.is_some() {
                    return 0;
                }
                let mut value = [0; 8];
                unsafe { std::ptr::copy_nonoverlapping(pointer, value.as_mut_ptr(), size) };
                return u64::from_le_bytes(value);
            }
            if let Some(GuardedTransfer::Start { word, base }) = transfer {
                self.replay_base.set(Some(((word >> 16) & 15, base)));
            }
            self.replay_memory.set(Some(address));
            unsafe { ffi::dynarmic_abort_access(self.inst.get()) };
            return 0;
        }
        // Dynarmic's ARM translator writes Rn while computing the address.
        // Hooks and devices see the original base. A guest abort needs
        // that same base for retry. A host stop after a completed access
        // still commits writeback.
        if let Some((rn, original)) = self.step_base.get() {
            let inst = self.inst.get();
            let updated = unsafe { ffi::dynarmic_get_reg(inst, rn) };
            unsafe { ffi::dynarmic_set_reg(inst, rn, original) };
            let result = self.step_access(address, size, output, user_access);
            if self.abort.get().is_none() {
                unsafe { ffi::dynarmic_set_reg(inst, rn, updated) };
            }
            return result;
        }
        self.step_access(address, size, output, user_access)
    }

    fn step_access(
        &self,
        address: u32,
        size: usize,
        output: Option<u64>,
        user_access: bool,
    ) -> u64 {
        if self.fault.borrow().is_some() || self.abort.get().is_some() {
            return 0;
        }
        let (access, unmapped, protected) = if output.is_some() {
            (Access::Write, Fault::WriteUnmapped, Fault::WriteProtected)
        } else {
            (Access::Read, Fault::ReadUnmapped, Fault::ReadProtected)
        };
        let room = 4096 - (address as usize & 4095);
        if size > room {
            return self.cross_page_ram(
                address,
                size,
                room,
                access,
                protected,
                output,
                user_access,
            );
        }
        let Some(physical) =
            self.walk_for_guest_with_user_access(address, size, access, protected, user_access)
        else {
            return 0;
        };
        let mut mapped = self.mapping(physical, size);
        if mapped.is_none() {
            let hooks: Vec<_> = self
                .fault_hooks
                .borrow()
                .iter()
                .map(|h| (h.callback, h.data))
                .collect();
            for (callback, data) in hooks {
                if unsafe {
                    callback(
                        unmapped,
                        address.into(),
                        size as i32,
                        output.unwrap_or(0) as i64,
                        data,
                    )
                } {
                    mapped = self.mapping(physical, size);
                    if mapped.is_some() {
                        break;
                    }
                }
            }
        }
        let Some((mapping, offset)) = mapped else {
            self.fail(
                unmapped,
                format!(
                    "Dynarmic unmapped {access:?} at {address:#010x} (physical {physical:#010x})"
                ),
            );
            return 0;
        };
        if let Mapping::Backing { permissions, .. } = mapping {
            let required = if output.is_some() { 2 } else { 1 };
            if permissions & required == 0 {
                self.fail(
                    protected,
                    format!("Dynarmic protected {access:?} at {address:#010x}"),
                );
                return 0;
            }
        }
        // Unlike LDRD, LDREXD publishes both destinations together. Its
        // RAM watch is one 64-bit access, but the device bus is word-wide.
        if size == 8 && matches!(mapping, Mapping::Mmio { .. }) && !self.thumb_only {
            let low = self.step_access(address, 4, output.map(|v| v & 0xffff_ffff), user_access);
            let high = self.step_access(
                address.wrapping_add(4),
                4,
                output.map(|v| v >> 32),
                user_access,
            );
            return low & 0xffff_ffff | high << 32;
        }
        self.observe_memory(access, address, size as i32, output.unwrap_or(0) as i64);
        match (mapping, output) {
            (Mapping::Backing { ptr, .. }, None) => {
                let mut bytes = [0; 8];
                unsafe {
                    self.load_ram(ptr.as_ptr().add(offset), &mut bytes[..size]);
                };
                u64::from_le_bytes(bytes)
            }
            (
                Mapping::Backing {
                    ptr,
                    canonical_base,
                    ..
                },
                Some(value),
            ) => {
                let pointer = unsafe { ptr.as_ptr().add(offset) };
                unsafe {
                    self.store_ram(pointer, &value.to_le_bytes()[..size], true);
                }
                self.note_guest_store(canonical_base + offset as u64, size);
                0
            }
            (
                Mapping::Mmio {
                    callbacks, bias, ..
                },
                value,
            ) => {
                let offset = bias as usize + offset;
                if self.parallel_ram.get() {
                    self.account_read_window();
                } else {
                    self.read_anchor.set(None);
                }
                // A device operation can create a new deadline inside this slice.
                self.device_accessed.set(true);
                if let Some(value) = value {
                    // A device store clears no RAM reservation, but it is a
                    // write like any other for CPU-only snapshot restores.
                    if self.parallel_domain.borrow().is_none() {
                        self.note_guest_store(physical, size);
                    }
                    unsafe { (callbacks.write)(offset as u64, size as u32, value, callbacks.data) };
                    0
                } else {
                    unsafe { (callbacks.read)(offset as u64, size as u32, callbacks.data) }
                }
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
struct LocalPmu {
    pmcr: u32,
    enabled: bool,
    counter: u32,
    anchor: u64,
    cycles_per_tick: u64,
}

impl LocalPmu {
    fn cycles(&self, now: u64) -> u32 {
        if self.pmcr & 1 == 0 || !self.enabled {
            return self.counter;
        }
        let cycles = u128::from(now.saturating_sub(self.anchor)) * u128::from(self.cycles_per_tick);
        self.counter
            .wrapping_add((cycles / if self.pmcr & 8 != 0 { 64 } else { 1 }) as u32)
    }
}

pub struct Core {
    inst: *mut ffi::DynarmicInstance,
    identity: Identity,
    model: Model,
    shared: Box<CoreShared>,
    last_progress: Cell<u64>,
    thumb_batches: Cell<u64>,
    pending_anchor: Cell<Option<DeviceReadAnchor>>,

    run_limit: Cell<Option<u64>>,
    tightened: Cell<bool>,
    scheduler_hook: Cell<Option<HookId>>,
    board_owns_instructions: Cell<bool>,
    /// The board's CBAR, answered here (`Cpu::set_armv7a_configuration_base`).
    configuration_base: Cell<Option<u32>>,
    exception_entries: Cell<armv7a::Entries>,
    last_abort: Cell<Option<armv7a::AbortRecord>>,
    loops: loops::Loops,
    owned: RefCell<BTreeMap<u64, Backing>>,
    banks: RefCell<status::Banks>,
    mprofile: Box<Cell<mprofile::Registers>>,
    window_pause: RefCell<Option<Arc<std::sync::atomic::AtomicU32>>>,
    window_events: RefCell<Option<(Arc<events::WindowEvents>, usize)>>,
    execution_policy: Cell<fujimod_emulator_cpu::ExecutionPolicy>,
    local_pmu: Cell<LocalPmu>,
}

#[derive(Clone, Copy)]
struct CompletedInlineMmio {
    size: usize,
    value: u64,
    is_write: bool,
    stop: bool,
}

impl Core {
    /// Count and record an abort this core has just entered.
    fn count_abort_entry(&self, access: Access) {
        if self.model == Model::CortexA7 {
            let fetch = access == Access::Fetch;
            let fault = |crn, opc2| unsafe { ffi::dynarmic_get_cp15(self.inst, 0, crn, 0, opc2) };
            self.last_abort.set(Some(armv7a::AbortRecord {
                // LR_abt, less the offset the entry added.
                pc: self.reg(14).wrapping_sub(if fetch { 4 } else { 8 }),
                lr: self.interrupted_lr(),
                address: fault(6, if fetch { 2 } else { 0 }),
                status: fault(5, u32::from(fetch)),
                fetch,
            }));
        }
        let mut entries = self.exception_entries.get();
        if access == Access::Fetch {
            entries.prefetch_abort += 1;
        } else {
            entries.data_abort += 1;
        }
        self.exception_entries.set(entries);
    }

    pub fn new(model: Model) -> Result<Self, String> {
        Self::new_with_code_tracker(model, CodeTracker::default())
    }

    /// Keep Thumb backing snapshots when peers cannot report code writes.
    /// Configure before running the core.
    pub fn enable_unreported_writes(&self) {
        self.shared
            .unreported_writes
            .set(self.model == Model::CortexM4);
    }

    /// Use the live backing while peers can execute concurrent stores.
    /// Set `sole_code_translator` only when peers cannot register new code
    /// watches. This core invalidates its own inline pages on registration.
    pub fn enable_parallel_ram(&self, domain: exclusive::Shared, sole_code_translator: bool) {
        self.shared.parallel_ram.set(true);
        self.shared.parallel_domain.replace(Some(domain.clone()));
        self.shared.sole_code_translator.set(sole_code_translator);
        // The x86-64 Thumb backend rechecks the store guard after each
        // translated store (`recheck_store_guard`).
        let concurrent =
            self.shared.thumb_only && cfg!(target_arch = "x86_64") && !sole_code_translator;
        if concurrent {
            self.shared.code_tracker.enable_native_writes();
            self.shared
                .code_tracker
                .add_watch_guard(&self.shared.code_watch_guard);
            self.shared.concurrent_code_watches.set(true);
            unsafe {
                ffi::dynarmic_set_store_guard(self.inst, self.shared.code_watch_guard.as_ptr())
            };
        }
        if self.model == Model::CortexA7 {
            self.shared.code_tracker.enable_native_writes();
            self.shared
                .code_tracker
                .add_watch_guard(&self.shared.code_watch_guard);
            let _ = self.gate_store_hooks(Some(domain.clone()));
            if let Ok(monitors) = domain.lock() {
                monitors.settle_store_guard(&self.shared.store_guard);
            }
        }
        if cfg!(all(
            any(target_arch = "aarch64", target_arch = "x86_64"),
            target_os = "linux"
        )) {
            unsafe { ffi::dynarmic_enable_thumb_access_fusion(self.inst) };
        }
    }

    pub fn enable_window_worker(
        &self,
        pins: Arc<InterruptPins>,
        pause: Arc<std::sync::atomic::AtomicU32>,
    ) {
        self.shared.window_irq_levels.set(pins.levels_ptr());
        self.shared.window_pins.replace(Some(pins));
        self.window_pause.replace(Some(pause));
    }

    pub fn new_with_code_tracker(model: Model, code_tracker: CodeTracker) -> Result<Self, String> {
        let profile = match model {
            Model::CortexA7 | Model::CortexM4 => None,
            Model::CortexR5F => Some(RProfileConfig::default()),
            _ => {
                return Err(
                    "Dynarmic requires a Cortex-A7, Cortex-R5F, or Cortex-M4 processor".into(),
                );
            }
        };
        Self::construct(model, code_tracker, profile, None)
    }

    pub fn new_a7(
        code_tracker: CodeTracker,
        translated_code_megabytes: Option<TranslatedCodeMegabytes>,
    ) -> Result<Self, String> {
        Self::construct(
            Model::CortexA7,
            code_tracker,
            None,
            translated_code_megabytes,
        )
    }

    pub fn new_rprofile(config: RProfileConfig, code_tracker: CodeTracker) -> Result<Self, String> {
        Self::construct(Model::CortexR5F, code_tracker, Some(config), None)
    }

    fn construct(
        model: Model,
        code_tracker: CodeTracker,
        profile: Option<RProfileConfig>,
        translated_code_megabytes: Option<TranslatedCodeMegabytes>,
    ) -> Result<Self, String> {
        let thumb_only = model == Model::CortexM4;
        let shared = Box::new(CoreShared {
            thumb_only,
            thumb_observe_stores: Cell::new(false),
            thumb_native_store_guard: Cell::new(false),
            store_guard: Default::default(),
            exclusive_value: Cell::new(0),
            local_exclusive: Cell::new(false),
            local_reservation: Cell::new(None),
            thumb_reservation: Cell::new(None),
            code_watch_guard: Default::default(),
            store_gate: RefCell::new(None),
            thumb_transfer_rejected: Cell::new(false),
            #[cfg(test)]
            thumb_ram_store_callbacks: Cell::new(0),
            #[cfg(test)]
            guarded_transfer_calls: Cell::new(0),
            thumb_fast_reads: RefCell::default(),
            fast_read_hits: RefCell::new([const { None }; FAST_READ_HITS]),
            inline_devices: RefCell::default(),
            parallel_ram: Cell::new(false),
            parallel_domain: RefCell::default(),
            reservation_mirror: RefCell::default(),
            sole_code_translator: Cell::new(false),
            concurrent_code_watches: Cell::new(false),
            sole_window_processor: Cell::new(false),
            window_write_pages: RefCell::default(),
            guest_clock: Cell::new(None),
            batch_entries: Cell::new(0),
            thumb_cpacr: Cell::new(0),
            thumb_stepping: Cell::new(false),
            observing_entry: Cell::new(false),
            watched: RefCell::new(None),
            observed_writes: RefCell::default(),
            rprofile: profile.map(rprofile::Profile::new).transpose()?,
            exclusive: RefCell::new(None),
            send_events: RefCell::new(None),
            window_events: RefCell::new(None),
            window_pins: RefCell::new(None),
            window_irq_levels: Cell::new(std::ptr::null()),
            irq: Cell::new(false),
            shared_mmio: RefCell::new(Vec::new()),
            completed_inline_mmio: Cell::new(None),
            observe_exclusive_stores: Cell::new(false),
            #[cfg(test)]
            inlined_exclusives: Cell::new(0),
            #[cfg(test)]
            native_attempts: Cell::new(0),
            #[cfg(test)]
            read_entry_word: Cell::new(false),
            #[cfg(test)]
            native_entries: Cell::new(0),
            #[cfg(test)]
            direct_transfers: Cell::new(0),
            #[cfg(test)]
            thumb_steps: Cell::new(0),
            single_blocks: Cell::new(false),
            #[cfg(test)]
            plain_steps: Cell::new(0),
            #[cfg(test)]
            full_steps_only: Cell::new(false),
            #[cfg(test)]
            translate_only: Cell::new(false),
            #[cfg(test)]
            single_block_tails: Cell::new(0),
            mappings: RefCell::new(BTreeMap::new()),
            last_mapping: Cell::new(None),
            invalidations: RefCell::new(code_tracker.subscribe()),
            code_tracker,
            seen_watch_revision: Cell::new(0),
            memory_flushes: Cell::new(0),
            selective_pages: Cell::new(0),
            compiled_words: RefCell::new(AddressMap::default()),
            compiled_descriptors: RefCell::new(AddressMap::default()),
            registered_descriptors: Cell::new(None),
            unreported_writes: Cell::new(false),
            thumb_code: RefCell::new(HashMap::new()),
            control_flushes: Cell::new(0),
            mmu_context: Default::default(),
            fpexc: Cell::new(0),
            batch_memory_control: Cell::new(None),
            contexts: Default::default(),
            fault_hooks: RefCell::new(Vec::new()),
            exception_hooks: RefCell::new(Vec::new()),
            next_hook_id: Cell::new(0),
            observers: RefCell::new(Vec::new()),
            stopped: Cell::new(false),
            device_accessed: Cell::new(false),
            batching: Cell::new(false),
            read_anchor: Cell::new(None),
            projected_reads: Cell::new(0),
            native_base: Cell::new(0),
            native_budget: Cell::new(0),
            direct_read: UnsafeCell::new(ffi::DynarmicDirectRead::DISABLED),
            #[cfg(test)]
            inline_device_reads: Cell::new(0),
            native_read_windows: RefCell::new([const { None }; 32]),
            native_read_windows_active: Cell::new(false),
            direct_read_slot: Cell::new(0),
            replay_memory: Cell::new(None),
            access_progress: Cell::new(None),
            served_in_batch: Cell::new(false),
            limit_lowered: Cell::new(false),
            #[cfg(test)]
            batch_accesses: Cell::new(0),
            replay_mmio: Cell::new(None),
            replay_base: Cell::new(None),
            step_base: Cell::new(None),
            transfer: Cell::new(None),
            native_generation: Cell::new(0),
            direct_pages: Cell::new(std::ptr::null_mut()),
            store_pages: Cell::new(std::ptr::null_mut()),
            direct_code_watches: Cell::new(std::ptr::null_mut()),
            touched_pages: RefCell::new(Vec::with_capacity(16)),
            fastmem_page_size: if thumb_only {
                0
            } else {
                unsafe { ffi::dynarmic_fastmem_page_size() }
            },
            fastmem_allowed: Cell::new(false),
            fastmem_populated: Cell::new(false),
            fastmem_regions: RefCell::new(Vec::new()),
            fastmem_ro_pages: RefCell::new(BTreeSet::new()),
            observed_backings: RefCell::new(Vec::new()),
            has_observed_backings: Cell::new(false),
            last_marked_page: Cell::new(0),

            recent_ram: std::array::from_fn(|_| Cell::new(None)),
            recent_device: std::array::from_fn(|_| Cell::new(None)),
            native_pages: std::array::from_fn(|_| std::array::from_fn(|_| Cell::new(None))),
            native_sections: std::array::from_fn(|_| std::array::from_fn(|_| Cell::new(None))),
            fault: RefCell::new(None),
            abort: Cell::new(None),
            inst: Cell::new(std::ptr::null_mut()),
        });
        let user_data = (&*shared as *const CoreShared as *mut CoreShared).cast();

        let mprofile = Box::new(Cell::default());
        let cb = ffi::DynarmicCallbacks {
            user_data,
            inline_read32: if cfg!(target_endian = "little") {
                shared.direct_read.get()
            } else {
                std::ptr::null_mut()
            },
            batch_instruction,
            thumb_batch_instruction: Self::thumb_batch_instruction,
            // Translated Thumb blocks are a Cortex-A7's; other cores step.
            a32_thumb_batch_instruction: if model == Model::CortexA7 {
                athumb::batch_instruction
            } else {
                athumb::step_instruction
            },
            is_counted_loop: loops::is_counted_loop,
            guard_transfer: Self::guard_transfer,
            guard_thumb_transfer: Self::guard_thumb_transfer,
            exclusive_fast: Self::exclusive_fast,
            sev_fast: Self::sev_fast,
            wfe_fast: Self::wfe_fast,
            fpexc_fast: Self::fpexc_fast,
            dcache_mva_fast: Self::dcache_mva_fast,
            irq_pending: Self::irq_pending,
            mprofile_registers: mprofile::Registers::native_fields(&mprofile),
            read_code: Self::read_code,
            code_page: Self::code_page,
            read: Self::read,
            timed_read32: Self::timed_read32,
            write: Self::write,
            write_exclusive: Self::write_exclusive,
            observe_write: Self::observe_write,
        };

        let code_cache_bytes = translated_code_megabytes.map_or(0, TranslatedCodeMegabytes::bytes);
        let inst = unsafe {
            ffi::dynarmic_create(&cb, thumb_only, model == Model::CortexR5F, code_cache_bytes)
        };
        if inst.is_null() {
            return Err("failed to create Dynarmic JIT instance".into());
        }
        shared.inst.set(inst);
        if thumb_only && cfg!(any(target_arch = "aarch64", target_arch = "x86_64")) {
            unsafe { ffi::dynarmic_enable_thumb_access_fusion(inst) };
        }
        unsafe { ffi::dynarmic_set_store_guard(inst, shared.store_guard.as_ptr()) };
        shared
            .direct_pages
            .set(unsafe { ffi::dynarmic_data_pages(inst) });
        shared
            .store_pages
            .set(unsafe { ffi::dynarmic_store_pages(inst) });
        shared
            .direct_code_watches
            .set(unsafe { ffi::dynarmic_code_watch_pages(inst) });
        // Reset state: Supervisor, IRQ and FIQ masked; ARMv7-A also masks
        // asynchronous aborts (CPSR.A) and has Z set, as Unicorn's Cortex-A7
        // does. The condition flags are UNKNOWN at reset, so a program may
        // not depend on them, but a board must read the same CPSR from
        // either engine before its first instruction.
        let reset_bits = if model == Model::CortexA7 {
            0x4000_0100
        } else {
            0
        };
        unsafe { ffi::dynarmic_set_cpsr(inst, 0xd3 | reset_bits | (u32::from(thumb_only) << 5)) };
        if model == Model::CortexA7 {
            // Cortex-A7 MPCore TRM DDI0464F Table 4-3: ACTLR and CPACR
            // reset to zero when the FPU and Advanced SIMD are implemented.
            // Set both explicitly because Dynarmic's construction defaults
            // otherwise enable SMP and CP10/CP11 access.
            unsafe {
                ffi::dynarmic_set_cp15(inst, 0, 1, 0, 1, 0); // ACTLR.
                ffi::dynarmic_set_cp15(inst, 0, 1, 0, 2, 0); // CPACR.
            }
        }
        if profile.is_some_and(|config| config.high_vectors) {
            unsafe { ffi::dynarmic_set_cp15(inst, 0, 1, 0, 0, 1 << 13) };
        }

        Ok(Self {
            inst,
            identity: Identity::allocate(),
            model,
            shared,
            last_progress: Cell::new(0),
            thumb_batches: Cell::new(0),
            pending_anchor: Cell::new(None),

            run_limit: Cell::new(None),
            tightened: Cell::new(false),
            scheduler_hook: Cell::new(None),
            board_owns_instructions: Cell::new(false),
            configuration_base: Cell::new(None),
            exception_entries: Cell::new(armv7a::Entries::default()),
            last_abort: Cell::new(None),
            loops: loops::Loops::default(),
            owned: RefCell::new(BTreeMap::new()),
            banks: RefCell::new(status::Banks::default()),
            mprofile,
            window_pause: RefCell::new(None),
            window_events: RefCell::new(None),
            execution_policy: Cell::new(fujimod_emulator_cpu::ExecutionPolicy::Exact),
            local_pmu: Cell::new(LocalPmu::default()),
        })
    }

    fn reg(&self, r: u32) -> u32 {
        unsafe { ffi::dynarmic_get_reg(self.inst, r) }
    }

    fn set_reg(&self, r: u32, value: u32) {
        unsafe { ffi::dynarmic_set_reg(self.inst, r, value) };
    }

    fn cpsr(&self) -> u32 {
        unsafe { ffi::dynarmic_get_cpsr(self.inst) }
    }

    fn finish_run(&self, status: ffi::DynarmicExitReason) -> Result<Exit, ExecutionError> {
        match status {
            ffi::DynarmicExitReason::Timeout | ffi::DynarmicExitReason::Stopped => {
                Ok(Exit::Stopped)
            }
            ffi::DynarmicExitReason::Wfi => {
                Ok(Exit::Hint(fujimod_emulator_cpu::Hint::WaitForInterrupt))
            }
            ffi::DynarmicExitReason::Wfe => {
                Ok(Exit::Hint(fujimod_emulator_cpu::Hint::WaitForEvent))
            }
            ffi::DynarmicExitReason::Sev => Ok(Exit::Hint(fujimod_emulator_cpu::Hint::SendEvent)),
            ffi::DynarmicExitReason::Svc => Err(ExecutionError::Backend(
                "Dynarmic cannot enter supervisor exceptions".into(),
            )),
            ffi::DynarmicExitReason::Unpredictable => {
                let pc = self.reg(15);
                let instruction = if self.cpsr() & 0x20 != 0 {
                    let first = self.thumb_halfword(pc)?;
                    if athumb::wide(first) {
                        let second = self.thumb_halfword(pc.wrapping_add(2))?;
                        format!("Thumb instruction 0x{first:04x}{second:04x}")
                    } else {
                        format!("Thumb instruction {first:#06x}")
                    }
                } else {
                    let mut bytes = [0; 4];
                    self.read_virtual(pc.into(), Access::Fetch, &mut bytes)?;
                    format!("ARM instruction {:#010x}", u32::from_le_bytes(bytes))
                };
                Err(ExecutionError::Backend(format!(
                    "unpredictable {instruction} at {pc:#010x}"
                )))
            }
            ffi::DynarmicExitReason::Undefined => Err(ExecutionError::InvalidInstruction(
                "undefined instruction".into(),
            )),
            ffi::DynarmicExitReason::NoExecute => Err(ExecutionError::Memory {
                fault: Fault::FetchUnmapped,
                message: "execution fault on unmapped code page".into(),
            }),
            ffi::DynarmicExitReason::Breakpoint => Ok(Exit::Stopped),
            ffi::DynarmicExitReason::Error
            | ffi::DynarmicExitReason::Replay
            | ffi::DynarmicExitReason::InterruptRecheck => {
                Err(ExecutionError::Backend("dynarmic execution error".into()))
            }
        }
    }

    fn install_mmio(
        &self,
        address: u64,
        bytes: usize,
        callbacks: Mmio,
        project: Option<DeviceReadProjection>,
        shared: Option<Arc<dyn SharedMmio>>,
    ) -> Result<(), String> {
        if self
            .shared
            .rprofile
            .as_ref()
            .is_some_and(|profile| profile.overlaps_tcm(address, bytes))
        {
            return Err("TCM overlay of MMIO is unmodeled".into());
        }
        self.shared.mapping_changed();
        self.shared.thumb_fast_reads.borrow_mut().remove(&address);
        let shared_id = shared.map(|port| {
            let mut ports = self.shared.shared_mmio.borrow_mut();
            let id = u16::try_from(ports.len()).expect("too many shared MMIO ports");
            ports.push(port);
            id
        });
        self.shared.mappings.borrow_mut().insert(
            address,
            Mapping::Mmio {
                bytes,
                callbacks,
                project,
                shared_id,
                bias: 0,
            },
        );
        Ok(())
    }

    /// Refuse RAM over any part of an existing mapping, as Unicorn and HVF
    /// do: it would shadow part of that mapping, RAM this processor allocated
    /// included, or leave two mappings answering for one address. Device
    /// windows are installed over RAM and over each other on purpose, so MMIO
    /// does not use this. Only the last mapping starting below the new
    /// range's end can reach into it.
    fn refuse_overlap(&self, address: u64, bytes: usize) -> Result<(), String> {
        let end = address
            .checked_add(bytes as u64)
            .ok_or("Dynarmic mapping range overflows")?;
        if let Some((&base, mapping)) = self.shared.mappings.borrow().range(..end).next_back()
            && base + mapping.bytes() as u64 > address
        {
            return Err(format!(
                "Dynarmic mapping {address:#x}..{end:#x} overlaps the mapping at {base:#x}"
            ));
        }
        Ok(())
    }

    /// Take whole pages out of one mapping, keeping the parts below and
    /// above them. Execute-in-place maps a copy over a page of a device
    /// window this way.
    fn unmap_part(
        &self,
        base: u64,
        mapping: Mapping,
        address: u64,
        end: u64,
    ) -> Result<(), String> {
        if !address.is_multiple_of(4096) || !end.is_multiple_of(4096) {
            return Err("Dynarmic can only unmap whole pages of a mapping".into());
        }
        if matches!(mapping, Mapping::Backing { .. }) && self.owned.borrow().contains_key(&base) {
            return Err("Dynarmic cannot split RAM it allocated".into());
        }
        let top = base + mapping.bytes() as u64;
        self.shared.mapping_changed();
        {
            let mut mappings = self.shared.mappings.borrow_mut();
            mappings.remove(&base);
            if address > base {
                mappings.insert(base, mapping.slice(0, (address - base) as usize));
            }
            if end < top {
                mappings.insert(
                    end,
                    mapping.slice((end - base) as usize, (top - end) as usize),
                );
            }
        }
        self.shared.thumb_fast_reads.borrow_mut().remove(&base);
        self.invalidate_code(Some((address, end)))
    }

    fn reports_owned_exclusive_writes(&self) -> bool {
        self.model == Model::CortexA7
            && self.board_owns_instructions.get()
            && self.shared.exclusive.borrow().is_some()
    }

    pub fn set_cache_ids(&self, ids: [u32; 3]) {
        unsafe {
            ffi::dynarmic_set_cache_ids(self.inst, ids[0], ids[1], ids[2]);
        }
    }

    /// Retire the transfer whose device access a batch made before it stopped
    /// there. The translation updates a base register before the access, so
    /// only the loaded registers are left.
    fn finish_inline_mmio(&self, pc: u32, word: u32, completed: CompletedInlineMmio) {
        let cpsr = unsafe { ffi::dynarmic_get_cpsr(self.inst) };
        let rd = (word >> 12) & 15;
        let mut next_pc = pc.wrapping_add(4);
        if !completed.is_write {
            let raw = if cpsr & (1 << 9) != 0 {
                match completed.size {
                    2 => u64::from((completed.value as u16).swap_bytes()),
                    4 => u64::from((completed.value as u32).swap_bytes()),
                    8 => completed.value.swap_bytes(),
                    _ => completed.value,
                }
            } else {
                completed.value
            };
            if completed.size == 8 {
                unsafe {
                    ffi::dynarmic_set_reg(self.inst, rd, raw as u32);
                    ffi::dynarmic_set_reg(self.inst, rd + 1, (raw >> 32) as u32);
                }
            } else {
                let extra = word & 0x0e00_0090 == 0x0000_0090 && word & 0x60 != 0;
                let load_kind = if extra { (word >> 5) & 3 } else { 0 };
                let loaded = match (completed.size, load_kind) {
                    (1, 2) => (raw as u8 as i8 as i32) as u32,
                    (2, 3) => (raw as u16 as i16 as i32) as u32,
                    (1, _) => raw as u8 as u32,
                    (2, _) => raw as u16 as u32,
                    _ => raw as u32,
                };
                if rd == 15 {
                    next_pc = loaded & !1;
                    if loaded & 1 != 0 {
                        unsafe { ffi::dynarmic_set_cpsr(self.inst, cpsr | 0x20) };
                    }
                } else {
                    unsafe { ffi::dynarmic_set_reg(self.inst, rd, loaded) };
                }
            }
        }
        unsafe { ffi::dynarmic_set_reg(self.inst, 15, next_pc) };
        self.last_progress.set(self.last_progress.get() + 1);
    }

    fn complete_mmio(
        &self,
        state: ffi::DynarmicReplayState,
        word: u32,
        address: u32,
        prepared: Option<PreparedMmio>,
    ) -> bool {
        // Native execution intercepted an actual single transfer before
        // any effects. Only forms without writeback or a PC write can finish here.
        let register = (word >> 12) & 15;
        if !plain_transfer(word, state.cpsr) {
            return false;
        }
        let width = if word & (1 << 22) == 0 { 4 } else { 1 };
        if width > 4096 - (address as usize & 4095) {
            return false;
        }
        let read = word & (1 << 20) != 0;
        let PreparedMmio {
            callbacks, offset, ..
        } = if let Some(prepared) = prepared {
            prepared
        } else {
            let access = if read { Access::Read } else { Access::Write };
            let Some(NativeAccess::Mmio(prepared)) =
                self.shared.native_access(address, width, access)
            else {
                return false;
            };
            prepared
        };
        if self.shared.parallel_ram.get() {
            self.shared.account_read_window();
        } else {
            self.shared.read_anchor.set(None);
        }
        self.shared.device_accessed.set(true);
        self.tightened.set(false);
        let next = state.pc.wrapping_add(4);
        let mask = if width == 1 { 0xff } else { u32::MAX };
        if read {
            let value = unsafe { (callbacks.read)(offset, width as u32, callbacks.data) };
            unsafe {
                // The four-bit destination was checked above. Commit both
                // registers only after the device has seen the old PC.
                ffi::dynarmic_finish_load(self.inst, register, value as u32 & mask, next);
            }
        } else {
            let value = unsafe { ffi::dynarmic_get_reg(self.inst, register) } & mask;
            unsafe { (callbacks.write)(offset, width as u32, u64::from(value), callbacks.data) };
            unsafe { ffi::dynarmic_set_reg(self.inst, 15, next) };
        }
        self.last_progress.set(self.last_progress.get() + 1);

        self.shared.device_accessed.set(false);
        true
    }

    /// An exception entry ends the core's reservation, except for a
    /// Cortex-A7 whose exclusives the board performs: Unicorn's entries
    /// leave the cluster monitor alone there, so a STREX after a handler
    /// that ran no exclusive and stored nothing to the word still succeeds.
    fn end_reservation_at_exception(&self) -> Result<(), String> {
        if self.model == Model::CortexA7 && self.board_owns_instructions.get() {
            self.shared.local_reservation.set(None);
            return Ok(());
        }
        self.shared.clear_reservation()
    }

    /// Take the data abort an exclusive reported, in either instruction set.
    fn enter_exclusive_abort(
        &self,
        pc: u32,
        fault: armv7a::DataAbort,
    ) -> Result<(), ExecutionError> {
        armv7a::abort::enter_reported(self, fault.address, fault.status, fault.access).map_err(
            |error| {
                format!(
                    "ARMv7 abort at {pc:#010x}, {:?} {:#010x}, FSR {:#04x}: {error}",
                    fault.access, fault.address, fault.status
                )
            },
        )?;
        self.end_reservation_at_exception()?;
        self.count_abort_entry(fault.access);
        self.shared.notify_exception(arm::Exception::DataAbort);
        self.last_progress.set(self.last_progress.get() + 1);
        Ok(())
    }

    /// Execute the A32 post-indexed user-access transfers Dynarmic leaves
    /// undefined. The memory callback receives an explicit user permission
    /// context; the current CPSR and its banked registers remain untouched.
    fn execute_unprivileged_transfer(
        &self,
        pc: u32,
        cpsr: u32,
        word: u32,
    ) -> Result<Option<bool>, ExecutionError> {
        if self.model != Model::CortexA7 || !unprivileged_transfer_word(word) {
            return Ok(None);
        }
        if !arm::condition_passes(word >> 28, cpsr) {
            unsafe { ffi::dynarmic_set_reg(self.inst, 15, pc.wrapping_add(4)) };
            self.last_progress.set(self.last_progress.get() + 1);
            return Ok(Some(false));
        }
        let transfer = match armv7a::abort::transfer(self, pc, word) {
            Ok(transfer) if transfer.user => transfer,
            Ok(_) | Err(_) => return Ok(None),
        };
        let rn = ((word >> 16) & 15) as usize;
        let rd = ((word >> 12) & 15) as usize;
        let Some((writeback_register, updated_base)) = transfer.writeback else {
            return Ok(None);
        };
        if rn == 15
            || rd == 15
            || rn != writeback_register
            || transfer.bytes == 0
            || transfer.bytes > 8
            || transfer.bytes == 8
            || (transfer.access == Access::Read && rn == rd)
        {
            return Ok(None);
        }

        let control = self.shared.read_memory_control();
        if control.sctlr & 2 != 0 && transfer.address & (transfer.alignment.saturating_sub(1)) != 0
        {
            self.enter_data_abort(transfer.address, 1, transfer.access)?;
            self.last_progress.set(self.last_progress.get() + 1);
            return Ok(Some(true));
        }

        // Do not use a cached privileged native-page translation here. Check
        // each page with the transfer's user permission before any memory or
        // register write, then use the same explicit context for the access.
        let mut checked = 0;
        while checked < transfer.bytes {
            let address = transfer.address.wrapping_add(checked);
            match self
                .shared
                .walk_with_user_access(address, 1, transfer.access, true)?
            {
                Ok(_) => {}
                Err(status) => {
                    self.enter_data_abort(address, status, transfer.access)?;
                    self.last_progress.set(self.last_progress.get() + 1);
                    return Ok(Some(true));
                }
            }
            checked += (4096 - (address & 4095)).min(transfer.bytes - checked);
        }

        let output = if transfer.access == Access::Write {
            Some(u64::from(unsafe {
                ffi::dynarmic_get_reg(self.inst, rd as u32)
            }))
        } else {
            None
        };
        let value = self.shared.access_at(
            transfer.address,
            transfer.bytes as usize,
            output,
            None,
            true,
        );
        if let Some((address, status, access)) = self.shared.abort.take() {
            self.enter_data_abort(address, status, access)?;
            self.last_progress.set(self.last_progress.get() + 1);
            return Ok(Some(true));
        }
        if let Some(error) = self.shared.fault.borrow_mut().take() {
            return Err(error);
        }

        if transfer.access == Access::Read {
            let extra = word & 0x0e00_0090 == 0x0000_0090 && word & 0x60 != 0;
            let load_kind = if extra { (word >> 5) & 3 } else { 0 };
            let loaded = match (transfer.bytes, load_kind) {
                (1, 2) => (value as u8 as i8 as i32) as u32,
                (2, 3) => (value as u16 as i16 as i32) as u32,
                (1, _) => value as u8 as u32,
                (2, _) => value as u16 as u32,
                _ => value as u32,
            };
            unsafe { ffi::dynarmic_set_reg(self.inst, rd as u32, loaded) };
        }
        unsafe { ffi::dynarmic_set_reg(self.inst, writeback_register as u32, updated_base) };
        unsafe { ffi::dynarmic_set_reg(self.inst, 15, pc.wrapping_add(4)) };
        self.last_progress.set(self.last_progress.get() + 1);
        Ok(Some(false))
    }

    /// Execute stepped LDRD/STRD as two word accesses. Keep the native
    /// guarded RAM path. The JIT's one 64-bit operation cannot expose Rt
    /// between callbacks and rejects some overlapping register pairs.
    fn step_doubleword(&self, pc: u32, cpsr: u32, word: u32) -> Result<bool, ExecutionError> {
        let thumb = cpsr & 0x20 != 0;
        let (transfer, first, second) = if thumb {
            let Some(transfer) = armv7a::abort::thumb_doubleword(self, pc, word)? else {
                return Ok(false);
            };
            (transfer, word >> 28, word >> 24 & 15)
        } else {
            if word >> 28 == 15
                || word & 0x0e10_00d0 != 0x0000_00d0
                || word & 0x0120_0000 == 0x0020_0000
            {
                return Ok(false);
            }
            let first = word >> 12 & 15;
            if first & 1 != 0 {
                return Ok(false);
            }
            (armv7a::abort::transfer(self, pc, word)?, first, first + 1)
        };
        if first == 15 || second == 15 || matches!(transfer.writeback, Some((15, _))) {
            return Ok(false);
        }
        // The R5 MPU checks permissions without remapping addresses.
        // Preserve its existing RAM and TCM transfers. Only device words
        // need the two callbacks with Rt visible between them.
        if self.model == Model::CortexR5F
            && ![transfer.address, transfer.address.wrapping_add(4)]
                .into_iter()
                .any(|address| {
                    matches!(
                        self.shared.mapping(address.into(), 4),
                        Some((Mapping::Mmio { .. }, _))
                    )
                })
        {
            return Ok(false);
        }
        let in_it = thumb && cpsr & athumb::IT != 0;
        if !in_it || arm::thumb::condition_passed(cpsr) {
            let convert = |v: u32| if cpsr & 0x200 != 0 { v.swap_bytes() } else { v };
            let store = transfer.access == Access::Write;
            // An aborted load leaves the base as it was, also when the
            // first word has already been loaded into it.
            let base = if thumb { word & 15 } else { word >> 16 & 15 };
            let original = self.reg(base);
            for (address, reg) in [
                (transfer.address, first),
                (transfer.address.wrapping_add(4), second),
            ] {
                let output = store.then(|| u64::from(convert(self.reg(reg))));
                let value = self.shared.step_access(address, 4, output, false);
                if self.shared.abort.get().is_some() {
                    if !store && first == base {
                        self.set_reg(base, original);
                    }
                    return Ok(true);
                }
                if self.shared.fault.borrow().is_some() {
                    // Unicorn reports a refused store after advancing the
                    // PC and base. A refused load stays on the instruction.
                    if !store {
                        return Ok(true);
                    }
                    break;
                }
                if !store {
                    self.set_reg(reg, convert(value as u32));
                }
            }
            if let Some((rn, base)) = transfer.writeback {
                self.set_reg(rn as u32, base);
            }
        }
        if in_it {
            unsafe { ffi::dynarmic_set_cpsr(self.inst, arm::thumb::advance_it(cpsr)) };
        }
        self.set_reg(15, pc.wrapping_add(4));
        Ok(true)
    }

    /// Take the abort of a data cache operation by address whose address does
    /// not translate; `Ok(false)` when the operation completes. The JIT keeps
    /// no cache, so it only stores the operand. Translation, access flag and
    /// domain faults abort. Permission faults do not: which operations take
    /// them depends on the architecture version, and none is modeled here.
    fn data_cache_operand_aborts(&self, word: u32) -> Result<bool, ExecutionError> {
        let address = self.reg((word >> 12) & 15);
        match self.shared.walk(address, 1, Access::Read)? {
            Err(status) if !matches!(status & 15, 13 | 15) => {
                self.enter_data_abort(
                    address,
                    status | armv7a::FAULT_CACHE_MAINTENANCE,
                    Access::Write,
                )?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn enter_data_abort(
        &self,
        address: u32,
        status: u32,
        access: Access,
    ) -> Result<(), ExecutionError> {
        armv7a::abort::enter_reported(self, address, status, access)?;
        self.end_reservation_at_exception()?;
        self.count_abort_entry(access);
        self.shared.notify_exception(arm::Exception::DataAbort);
        Ok(())
    }

    unsafe extern "C" fn guard_transfer(user_data: *mut c_void, word: u32, base: u32) -> bool {
        let shared = unsafe { &*user_data.cast::<CoreShared>() };
        #[cfg(test)]
        shared
            .guarded_transfer_calls
            .set(shared.guarded_transfer_calls.get() + 1);
        let (first, len) = shared.guarded_span(word, base);
        let last = first.wrapping_add(len - 1);
        if first >> 12 != last >> 12 {
            shared.clear_inline_page(first >> 12);
            shared.clear_inline_page(last >> 12);
        } else {
            let slot = shared.inline_page(first).addr();
            if slot != 0
                && (!CoreShared::write_transfer(word)
                    || slot & 1 == 0 && !shared.observe_exclusive_stores.get())
            {
                shared.transfer.set(None);
                return false;
            }
        }
        // A multi-transfer has to go through the common memory path so
        // each word shares the instruction's span and permission checks.
        unsafe {
            let cache = &mut *shared.direct_read.get();
            cache.address = u32::MAX;
            cache.remaining_floor = u64::MAX;
        };
        shared
            .transfer
            .set(Some(GuardedTransfer::Start { word, base }));
        true
    }

    unsafe extern "C" fn sev_fast(user_data: *mut c_void) -> bool {
        let shared = unsafe { &*user_data.cast::<CoreShared>() };
        if shared
            .window_events
            .borrow()
            .as_ref()
            .is_some_and(|(events, _)| events.active() && events.try_send(None))
        {
            return true;
        }
        shared
            .send_events
            .borrow()
            .as_ref()
            .is_some_and(|events| events.complete())
    }

    unsafe extern "C" fn wfe_fast(user_data: *mut c_void) -> bool {
        let shared = unsafe { &*user_data.cast::<CoreShared>() };
        shared
            .window_events
            .borrow()
            .as_ref()
            .is_some_and(|(events, core)| events.active() && wfe_consume(events, *core))
    }

    unsafe extern "C" fn fpexc_fast(
        user_data: *mut c_void,
        word: u32,
        val: u32,
        out: *mut u32,
    ) -> bool {
        let shared = unsafe { &*user_data.cast::<CoreShared>() };
        let cpsr = unsafe { ffi::dynarmic_get_cpsr(shared.inst.get()) };
        if cpsr & 0x1f == 0x10 || !shared.vfp_permitted_shared() {
            return false;
        }
        let is_read = word & 0x0010_0000 != 0;
        if is_read {
            unsafe { *out = shared.fpexc.get() };
            true
        } else {
            if val & !0x4000_0000 != 0 {
                return false;
            }
            shared.fpexc.set(val);
            true
        }
    }

    unsafe extern "C" fn dcache_mva_fast(user_data: *mut c_void, word: u32, mva: u32) -> bool {
        let shared = unsafe { &*user_data.cast::<CoreShared>() };
        let crm = word & 15;
        let access = if crm == 6 || crm == 14 {
            Access::Write
        } else {
            Access::Read
        };
        if let Some((_, NativeAccess::Ram(pointer, _))) = shared.native_page(mva, 1, access) {
            shared.install_inline_page(mva, pointer, access);
            true
        } else {
            false
        }
    }

    unsafe extern "C" fn irq_pending(user_data: *mut c_void) -> bool {
        let shared = unsafe { &*user_data.cast::<CoreShared>() };
        shared.live_irq()
    }

    unsafe extern "C" fn exclusive_fast(
        user_data: *mut c_void,
        word: u32,
        address: u32,
        rt_val: u32,
        out_result: *mut u32,
    ) -> bool {
        let shared = unsafe { &*user_data.cast::<CoreShared>() };
        // Owned blocks check the budget even when the condition fails.
        // Leave the result initialized to the original destination.
        if word >> 28 < 14
            && !arm::condition_passes(word >> 28, unsafe {
                ffi::dynarmic_get_cpsr(shared.inst.get())
            })
        {
            return true;
        }
        // A7 stores mark the resolved backing directly, including local CAS.
        if shared.thumb_only || (shared.rprofile.is_some() && shared.has_observed_backings.get()) {
            return false;
        }
        // The step path hands an observed store to the board.
        if shared.exclusive_write_observed(word) {
            return false;
        }
        let local = shared.parallel_ram.get() && shared.local_exclusive.get();
        if local && word == armv7a::CLREX {
            shared.local_reservation.set(None);
            return true;
        }
        let Some(context) = shared.exclusive.borrow().clone() else {
            return false;
        };
        if word == armv7a::CLREX {
            let Ok(mut monitors) = context.monitors.lock() else {
                return false;
            };
            monitors.clear(context.owner);
            let active = monitors.active();
            drop(monitors);
            shared.apply_exclusive_stores(active);
            #[cfg(test)]
            shared
                .inlined_exclusives
                .set(shared.inlined_exclusives.get() + 1);
            return true;
        }
        let load = word & (1 << 20) != 0;
        let size = match (word >> 21) & 3 {
            0 => 4,
            2 => 1,
            3 => 2,
            _ => return false,
        };
        if !u64::from(address).is_multiple_of(size as u64) {
            return false;
        }
        let access = if load { Access::Read } else { Access::Write };
        let Some((_, NativeAccess::Ram(pointer, canonical))) =
            shared.native_page(address, size, access)
        else {
            return false;
        };
        let parallel = shared.parallel_ram.get();
        if local {
            if load {
                let mut bytes = [0u8; 4];
                unsafe { shared.load_ram(pointer, &mut bytes[..size]) };
                let value = u32::from_le_bytes(bytes);
                shared.local_reservation.set(Some((canonical, size)));
                shared.exclusive_value.set(u64::from(value));
                unsafe { *out_result = value };
            } else {
                let success = shared.local_reservation.take() == Some((canonical, size))
                    && unsafe {
                        memory::cas_shared(
                            pointer,
                            size,
                            shared.exclusive_value.get(),
                            u64::from(rt_val),
                        )
                    };
                if success {
                    shared.code_tracker.note_possible_write(pointer, size);
                    shared.mark_backing_write(pointer, size);
                }
                unsafe { *out_result = u32::from(!success) };
            }
            return true;
        }
        if load {
            let mut bytes = [0u8; 4];
            let active = {
                let Ok(mut monitors) = context.monitors.lock() else {
                    return false;
                };
                unsafe { shared.load_ram(pointer, &mut bytes[..size]) };
                monitors.load(context.owner, canonical, size);
                monitors.active()
            };
            unsafe { *out_result = u32::from_le_bytes(bytes) };
            shared
                .exclusive_value
                .set(u64::from(u32::from_le_bytes(bytes)));
            shared.apply_exclusive_stores(active);
        } else {
            let bytes = rt_val.to_le_bytes();
            let (success, active) = {
                let Ok(mut monitors) = context.monitors.lock() else {
                    return false;
                };
                let cas = parallel && monitors.cas_stores();
                let success = monitors.store(context.owner, canonical, size)
                    && (!cas
                        || unsafe {
                            memory::cas_shared(
                                pointer,
                                size,
                                shared.exclusive_value.get(),
                                u64::from(rt_val),
                            )
                        });
                if success {
                    if cas {
                    } else if parallel {
                        unsafe { memory::write_shared(pointer, &bytes[..size]) };
                    } else {
                        unsafe {
                            std::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer, size);
                        }
                    }
                    if monitors.written(Some((canonical, size))).is_err() {
                        // The write already landed even if monitor accounting failed.
                        shared.mark_backing_write(pointer, size);
                        return false;
                    }
                }
                (success, monitors.active())
            };
            if success {
                if parallel {
                    shared.code_tracker.note_possible_write(pointer, size);
                } else {
                    unsafe { shared.code_tracker.note_write(pointer, size) };
                }
                shared.mark_backing_write(pointer, size);
            }
            unsafe { *out_result = u32::from(!success) };
            shared.apply_exclusive_stores(active);
        }
        #[cfg(test)]
        shared
            .inlined_exclusives
            .set(shared.inlined_exclusives.get() + 1);
        true
    }

    unsafe extern "C" fn read_code(user_data: *mut c_void, address: u32, output: *mut u32) -> bool {
        let shared = unsafe { &*user_data.cast::<CoreShared>() };
        if let Ok(Ok(word)) = shared.fetch_code(address, true) {
            unsafe { *output = word };
            true
        } else {
            false
        }
    }

    /// Host memory of an executable RAM page, for code read at once.
    unsafe extern "C" fn code_page(user_data: *mut c_void, address: u32) -> *const u8 {
        let shared = unsafe { &*user_data.cast::<CoreShared>() };
        match shared.native_page(address, 4096, Access::Fetch) {
            Some((page, NativeAccess::Ram(pointer, _))) if !shared.shadowed(&page, 4096) => pointer,
            _ => std::ptr::null(),
        }
    }

    unsafe extern "C" fn read(user_data: *mut c_void, address: u32, size: u32) -> u64 {
        let shared = unsafe { &*user_data.cast::<CoreShared>() };
        shared.access(address, size as usize, None)
    }

    unsafe extern "C" fn timed_read32(user_data: *mut c_void, address: u32, elapsed: u64) -> u32 {
        let shared = unsafe { &*user_data.cast::<CoreShared>() };
        if let Some(value) = shared.repeat_projected_read(address, elapsed) {
            return value;
        }
        shared.access_at(address, 4, None, Some(elapsed), false) as u32
    }

    unsafe extern "C" fn write(user_data: *mut c_void, address: u32, size: u32, value: u64) {
        let shared = unsafe { &*user_data.cast::<CoreShared>() };
        shared.access(address, size as usize, Some(value));
    }

    unsafe extern "C" fn write_exclusive(
        data: *mut c_void,
        address: u32,
        size: u32,
        value: u64,
        expected: u64,
        handled: *mut bool,
    ) -> bool {
        let shared = unsafe { &*data.cast::<CoreShared>() };
        // This callback handles the JIT monitor for a Cortex-A7 whose exclusives no board owns:
        // a standalone core, and a serial board with an isolated caller or
        // a policy other than Exact. The Exact board completes exclusives
        // with its own monitor. Parallel RAM has an
        // atomic path of its own and is refused here, because the
        // write-back below must never run beside a concurrently running
        // core: it could overwrite a peer's store.
        if shared.thumb_only || shared.rprofile.is_some() || shared.parallel_ram.get() {
            return false;
        }
        unsafe { *handled = true };
        // Device callbacks can return a full word for a subword read.
        // Truncate just as the JIT did for the matching load-exclusive.
        let mask = u64::MAX >> (64 - size * 8);
        let current = shared.step_access(address, size as usize, None, false) & mask;
        if shared.abort.get().is_some() || shared.fault.borrow().is_some() {
            return false;
        }
        // Unicorn's compare-exchange, when it does not run cores in
        // parallel, writes the observed value back on mismatch. Both a RAM
        // watch and a device see that bus cycle, so it is copied here. It
        // is the reference engine's behavior, not the architecture's.
        // A cleared reservation never reaches this callback.
        let matches = current == expected;
        let store = if matches { value } else { current };
        shared.step_access(address, size as usize, Some(store), false);
        matches && shared.abort.get().is_none() && shared.fault.borrow().is_none()
    }

    unsafe extern "C" fn observe_write(user_data: *mut c_void, address: u32, size: u32) {
        let shared = unsafe { &*user_data.cast::<CoreShared>() };
        shared.observed_store(address, size as usize);
    }

    fn execute_exclusive_fast(
        &self,
        word: u32,
        cpsr: u32,
        context: &BoardExclusive,
    ) -> Result<Option<armv7a::DataAbort>, String> {
        let local = self.shared.parallel_ram.get() && self.shared.local_exclusive.get();
        if local && word == armv7a::CLREX {
            self.shared.local_reservation.set(None);
            return Ok(None);
        }
        if word == armv7a::CLREX {
            let active = {
                let mut monitors = context
                    .monitors
                    .lock()
                    .map_err(|_| "exclusive monitors poisoned")?;
                monitors.clear(context.owner);
                monitors.active()
            };
            self.shared.apply_exclusive_stores(active);
            return Ok(None);
        }
        if cpsr & 0x200 != 0 {
            return Err("big-endian ARMv7-A exclusives are unsupported".into());
        }
        let load = word & (1 << 20) != 0;
        let rn = (word >> 16) & 15;
        let rd = (word >> 12) & 15;
        let rt = word & 15;
        let size = match (word >> 21) & 3 {
            0 => 4,
            1 => 8,
            2 => 1,
            _ => 2,
        };
        let pair = |r: u32| size == 8 && (r & 1 != 0 || r > 12);
        if rn == 15
            || rd == 15
            || (load && pair(rd))
            || (!load
                && (rt == 15 || rd == rn || rd == rt || pair(rt) || (size == 8 && rd == rt + 1)))
        {
            return Err(format!("unpredictable ARMv7-A exclusive {word:#010x}"));
        }
        let address = unsafe { ffi::dynarmic_get_reg(self.inst, rn) };
        if !u64::from(address).is_multiple_of(size as u64) {
            return Err(format!("unaligned ARMv7-A exclusive at {address:#x}"));
        }
        let access = if load { Access::Read } else { Access::Write };
        // Resolve the virtual address and read source registers outside the
        // cluster monitor mutex so the lock covers only the atomic access and
        // reservation state update.
        if self.model != Model::CortexM4
            && let Some((_, NativeAccess::Ram(pointer, canonical))) =
                self.shared.native_page(address, size, access)
        {
            let parallel = self.shared.parallel_ram.get();
            if local && load {
                let mut bytes = [0u8; 8];
                unsafe { self.shared.load_ram(pointer, &mut bytes[..size]) };
                let value = u64::from_le_bytes(bytes);
                self.shared.local_reservation.set(Some((canonical, size)));
                self.shared.exclusive_value.set(value);
                unsafe {
                    ffi::dynarmic_set_reg(self.inst, rd, value as u32);
                    if size == 8 {
                        ffi::dynarmic_set_reg(self.inst, rd + 1, (value >> 32) as u32);
                    }
                }
                return Ok(None);
            }
            if local {
                let mut value = u64::from(unsafe { ffi::dynarmic_get_reg(self.inst, rt) });
                if size == 8 {
                    value |= u64::from(unsafe { ffi::dynarmic_get_reg(self.inst, rt + 1) }) << 32;
                }
                let success = self.shared.local_reservation.take() == Some((canonical, size))
                    && unsafe {
                        memory::cas_shared(pointer, size, self.shared.exclusive_value.get(), value)
                    };
                if success {
                    self.shared.code_tracker.note_possible_write(pointer, size);
                    self.shared.mark_backing_write(pointer, size);
                }
                unsafe { ffi::dynarmic_set_reg(self.inst, rd, u32::from(!success)) };
                return Ok(None);
            }
            if load {
                let mut bytes = [0u8; 8];
                let active = {
                    let mut monitors = context
                        .monitors
                        .lock()
                        .map_err(|_| "exclusive monitors poisoned")?;
                    unsafe { self.shared.load_ram(pointer, &mut bytes[..size]) };
                    monitors.load(context.owner, canonical, size);
                    monitors.active()
                };
                let value = u64::from_le_bytes(bytes);
                self.shared.exclusive_value.set(value);
                unsafe {
                    ffi::dynarmic_set_reg(self.inst, rd, value as u32);
                    if size == 8 {
                        ffi::dynarmic_set_reg(self.inst, rd + 1, (value >> 32) as u32);
                    }
                }
                self.shared.apply_exclusive_stores(active);
                return Ok(None);
            } else {
                let mut value = u64::from(unsafe { ffi::dynarmic_get_reg(self.inst, rt) });
                if size == 8 {
                    value |= u64::from(unsafe { ffi::dynarmic_get_reg(self.inst, rt + 1) }) << 32;
                }
                let bytes = value.to_le_bytes();
                let (success, active) = {
                    let mut monitors = context
                        .monitors
                        .lock()
                        .map_err(|_| "exclusive monitors poisoned")?;
                    let cas = parallel && monitors.cas_stores();
                    let success = monitors.store(context.owner, canonical, size)
                        && (!cas
                            || unsafe {
                                memory::cas_shared(
                                    pointer,
                                    size,
                                    self.shared.exclusive_value.get(),
                                    value,
                                )
                            });
                    if success {
                        if cas {
                        } else if parallel {
                            unsafe { memory::write_shared(pointer, &bytes[..size]) };
                        } else {
                            unsafe {
                                std::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer, size);
                            }
                        }
                        if let Err(error) = monitors.written(Some((canonical, size))) {
                            // STREX already committed, even on an accounting error.
                            self.shared.mark_backing_write(pointer, size);
                            return Err(error);
                        }
                    }
                    (success, monitors.active())
                };
                if success {
                    if parallel {
                        self.shared.code_tracker.note_possible_write(pointer, size);
                    } else {
                        unsafe { self.shared.code_tracker.note_write(pointer, size) };
                    }
                    self.shared.mark_backing_write(pointer, size);
                }
                unsafe {
                    ffi::dynarmic_set_reg(self.inst, rd, u32::from(!success));
                }
                self.shared.apply_exclusive_stores(active);
                return Ok(None);
            }
        }
        // Everything else (translation, permissions, device memory) goes
        // through the shared path, which reports a data abort to the caller.
        match armv7a::execute_exclusive(self, word, cpsr, context.owner, &context.monitors)? {
            armv7a::ExclusiveExecution::Completed => {
                self.shared.refresh_exclusive_stores()?;
                Ok(None)
            }
            armv7a::ExclusiveExecution::DataAbort(fault) => Ok(Some(fault)),
        }
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        if let Some(domain) = self.shared.store_gate.take()
            && let Ok(mut monitors) = domain.lock()
        {
            monitors.remove_store_guard(&self.shared.store_guard);
        }
        if !self.inst.is_null() {
            unsafe { ffi::dynarmic_destroy(self.inst) };
        }
    }
}

pub struct SnapshotData {
    owner: Identity,
    state: MProfileState,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct MProfileState {
    regs: [u32; 16],
    cpsr: u32,
    fpscr: u32,
    banks: status::Banks,
    fpexc: u32,
    mprofile: mprofile::Snapshot,
}

const MPROFILE_SNAPSHOT_FORMAT: &[u8] = b"dynarmic-m4-v1\0";

impl Snapshot for SnapshotData {
    fn owner(&self) -> Identity {
        self.owner
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn export(&self) -> Result<Vec<u8>, String> {
        postcard::to_extend(&self.state, MPROFILE_SNAPSHOT_FORMAT.to_vec())
            .map_err(|error| error.to_string())
    }
}

struct ResetRunLimit<'a>(&'a Cell<Option<u64>>, &'a Cell<Option<DeviceReadAnchor>>);
impl Drop for ResetRunLimit<'_> {
    fn drop(&mut self) {
        self.0.set(None);
        self.1.set(None);
    }
}

/// Ends a run's blocks of one instruction however the run returns: the next
/// run starts with ordinary blocks.
struct OrdinaryBlocks<'a>(&'a CoreShared);
impl Drop for OrdinaryBlocks<'_> {
    fn drop(&mut self) {
        self.0.set_single_blocks(false);
    }
}

impl Core {
    /// Debug builds run every handler a plain step skips and require each
    /// to leave the word alone, in the state the step is taken in.
    #[cfg(debug_assertions)]
    fn assert_plain_step(&self, pc: u32, cpsr: u32, word: u32) -> Result<(), ExecutionError> {
        assert!(
            plain_word_reaches_no_decoder(word),
            "plain step word {word:#010x} at {pc:#010x} has a host decoder"
        );
        let before = (self.reg(15), self.cpsr(), self.last_progress.get());
        assert!(
            self.execute_unprivileged_transfer(pc, cpsr, word)?
                .is_none()
                && self.status_instruction(pc, word)?.is_none(),
            "plain step word {word:#010x} at {pc:#010x} was handled by the host"
        );
        assert_eq!(
            before,
            (self.reg(15), self.cpsr(), self.last_progress.get()),
            "a skipped handler changed state for plain step word {word:#010x}"
        );
        Ok(())
    }

    fn program_counter(&self) -> u32 {
        unsafe { ffi::dynarmic_get_reg(self.inst, 15) }
    }

    /// Fetch the instruction at the PC as Unicorn does before a block entry,
    /// where it takes an interrupt and finds a budget spent: both halves of a
    /// 32-bit Thumb instruction. `kept` allows a page read earlier in the
    /// run, under the translation context that still holds.
    /// Return false after entering a guest prefetch abort. The run ends
    /// there, before IRQ delivery and without charging another entry.
    fn fetch_block_entry(&self, until: Option<u64>, kept: bool) -> Result<bool, ExecutionError> {
        let pc = self.program_counter();
        if until == Some(u64::from(pc)) {
            return Ok(true);
        }
        // At a word boundary even a wide Thumb instruction fits. Only
        // fetchability matters here. A kept translation already checks the
        // generation, live descriptors, bounds and execute permission.
        let unmapped = |message| ExecutionError::Memory {
            fault: Fault::FetchUnmapped,
            message,
        };
        let aligned = kept && pc & 2 == 0;
        // The earlier entry check read the word through the same page cache.
        #[cfg(test)]
        let aligned = aligned && !self.shared.read_entry_word.get();
        if aligned && self.shared.kept_fetch_word(pc & !3).is_some() {
            return Ok(true);
        }
        let fetch = |address: u32| {
            let fetched = if kept {
                self.shared.fetch_with_cached_page(address)
            } else {
                self.shared.fetch(address)
            };
            fetched.map_err(unmapped)
        };
        let first = if aligned {
            self.shared.fetch_page_miss(pc & !3).map_err(unmapped)?
        } else {
            fetch(pc & !3)?
        };
        let (address, status) = match first {
            Err(status) => (pc, status),
            Ok(word)
                if pc & 2 != 0 && athumb::wide((word >> 16) as u16) && self.cpsr() & 0x20 != 0 =>
            {
                let second = pc.wrapping_add(2);
                match fetch(second)? {
                    Ok(_) => return Ok(true),
                    Err(status) => (second, status),
                }
            }
            Ok(_) => return Ok(true),
        };
        self.enter_prefetch_abort(address, status)?;
        Ok(false)
    }

    #[cold]
    fn enter_prefetch_abort(&self, address: u32, status: u32) -> Result<(), ExecutionError> {
        armv7a::abort::enter_reported(self, address, status, Access::Fetch)?;
        self.end_reservation_at_exception()?;
        self.count_abort_entry(Access::Fetch);
        self.shared.notify_exception(arm::Exception::PrefetchAbort);
        Ok(())
    }
}

impl Cpu for Core {
    fn identity(&self) -> Identity {
        self.identity
    }

    fn model(&self) -> Model {
        self.model
    }

    fn set_execution_policy(
        &self,
        policy: fujimod_emulator_cpu::ExecutionPolicy,
    ) -> Result<(), String> {
        if matches!(self.model, Model::CortexM4 | Model::CortexA7)
            || policy == fujimod_emulator_cpu::ExecutionPolicy::Exact
        {
            self.execution_policy.set(policy);
            if self.model == Model::CortexA7 {
                unsafe {
                    ffi::dynarmic_set_check_cycle_budget(
                        self.inst,
                        policy == fujimod_emulator_cpu::ExecutionPolicy::Exact,
                    );
                }
            }
            Ok(())
        } else {
            Err("Dynarmic requires exact execution policy".into())
        }
    }

    fn checkpoint_backings(&self) -> Result<Vec<(NonNull<u8>, usize)>, String> {
        Ok(self
            .shared
            .mappings
            .borrow()
            .values()
            .filter_map(|mapping| match *mapping {
                Mapping::Backing { ptr, bytes, .. } => Some((ptr, bytes)),
                Mapping::Mmio { .. } => None,
            })
            .collect())
    }

    fn set_armv7a_affinity(&self, mpidr: u32) -> Result<(), String> {
        unsafe { ffi::dynarmic_set_cp15(self.inst, 0, 0, 0, 5, mpidr) };
        Ok(())
    }

    fn set_armv7a_native_cbar(&self, cbar: u32, cycles_per_tick: u64) -> Result<(), String> {
        unsafe { ffi::dynarmic_set_cp15(self.inst, 4, 15, 0, 0, cbar) };
        let mut pmu = self.local_pmu.get();
        pmu.cycles_per_tick = cycles_per_tick;
        self.local_pmu.set(pmu);
        Ok(())
    }

    fn set_armv7a_owner_exclusives(&self, on: bool) -> Result<(), String> {
        if on || self.model == Model::CortexA7 {
            if self.model == Model::CortexA7 {
                unsafe { ffi::dynarmic_set_owner_exclusives(self.inst, on) };
            }
            self.board_owns_instructions.set(on);
            Ok(())
        } else {
            Err("Dynarmic requires exact execution policy".into())
        }
    }

    fn set_armv7a_exclusive_context(&self, monitors: exclusive::Shared, owner: exclusive::Owner) {
        self.shared
            .exclusive
            .replace(Some(BoardExclusive { monitors, owner }));
    }

    fn mpu_check(
        &self,
        address: u64,
        bytes: usize,
        access: Access,
    ) -> Result<Option<Result<(), u32>>, String> {
        if self.shared.rprofile.is_none() {
            return Ok(None);
        }
        let address =
            u32::try_from(address).map_err(|_| "Dynarmic virtual address exceeds 32 bits")?;
        let permitted = self.shared.walk(address, bytes, access)?;
        Ok(Some(permitted.map(|_| ())))
    }

    fn set_armv7a_configuration_base(&self, base: u32) -> bool {
        if self.model == Model::CortexM4 || self.shared.rprofile.is_some() {
            return false;
        }
        self.configuration_base.set(Some(base));
        true
    }

    fn set_armv7a_send_events(&self, events: Arc<armv7a::SendEvents>) -> bool {
        if self.model == Model::CortexM4 || self.shared.rprofile.is_some() {
            return false;
        }
        self.shared.send_events.replace(Some(events));
        true
    }

    fn gate_store_hooks(&self, domain: Option<exclusive::Shared>) -> Result<bool, String> {
        if !matches!(self.model, Model::CortexM4 | Model::CortexA7) {
            return Ok(false);
        }
        let domain = if domain.is_none()
            && self.model == Model::CortexA7
            && self.shared.parallel_ram.get()
        {
            self.shared.parallel_domain.borrow().clone()
        } else {
            domain
        };
        let mut gate = self.shared.store_gate.borrow_mut();
        let same = match (&*gate, &domain) {
            (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same {
            return Ok(true);
        }
        if let Some(old) = gate.take() {
            old.lock()
                .map_err(|_| "exclusive monitors poisoned")?
                .remove_store_guard(&self.shared.store_guard);
        }
        if let Some(domain) = &domain {
            domain
                .lock()
                .map_err(|_| "exclusive monitors poisoned")?
                .add_store_guard(self.shared.store_guard.clone());
        }
        *gate = domain;
        Ok(true)
    }

    fn exclusive_domain(&self) -> Option<exclusive::Shared> {
        self.shared
            .exclusive
            .borrow()
            .as_ref()
            .map(|context| context.monitors.clone())
    }

    fn reports_exclusive_writes(&self) -> bool {
        // An A7 whose exclusives the board owns reports each of its stores
        // to the domain itself while any reservation is live, in native
        // blocks and single steps alike (`note_guest_store`), so its stores
        // need no board observer and its runs keep native batches.
        self.shared.parallel_ram.get() || self.reports_owned_exclusive_writes()
    }

    fn exclusive_address(&self, mapped: u64, bytes: usize, access: Access) -> Result<u64, String> {
        let required = if access == Access::Write { 2 } else { 1 };
        match self.shared.mapping(mapped, bytes) {
            Some((
                Mapping::Backing {
                    canonical_base,
                    permissions,
                    ..
                },
                offset,
            )) if permissions & required != 0 => Ok(canonical_base + offset as u64),
            _ => Err(format!(
                "exclusive access requires permitted RAM at {mapped:#x}"
            )),
        }
    }

    fn features(&self) -> Features {
        Features {
            architectural_exits: true,
            instruction_limit: true,
            instruction_progress: true,
            tighten_instruction_limit: true,
            guest_clock: self.shared.parallel_ram.get() || self.shared.rprofile.is_some(),
            ..Default::default()
        }
    }

    fn set_inline_device(&self, device: InlineDevice) -> Result<bool, String> {
        if !self.shared.thumb_only {
            return Ok(false);
        }
        self.shared.inline_devices.borrow_mut().push(device);
        Ok(true)
    }
    fn set_guest_clock(&self, clock: Clock) -> Result<(), String> {
        if let Some(profile) = &self.shared.rprofile {
            profile.clock.set(Some(clock));
        } else {
            self.shared.guest_clock.set(Some(clock));
        }
        Ok(())
    }

    fn set_window_sole_processor(&self, sole: bool) {
        self.shared.sole_window_processor.set(sole);
    }

    fn supports_projected_device_reads(&self) -> bool {
        self.model == Model::CortexA7
    }

    fn set_device_read_anchor(&self, anchor: Option<DeviceReadAnchor>) {
        if self.run_limit.get().is_some() {
            self.shared.read_anchor.set(anchor);
        } else {
            self.pending_anchor.set(anchor);
        }
    }

    fn interrupt_pins(&self) -> Option<Arc<InterruptPins>> {
        self.shared.window_pins.borrow().clone()
    }

    fn set_window_events(
        &self,
        events: Arc<events::WindowEvents>,
        core: usize,
    ) -> Result<(), String> {
        self.shared
            .window_events
            .replace(Some((events.clone(), core)));
        self.window_events.replace(Some((events, core)));
        Ok(())
    }

    fn set_interrupt(&self, line: Interrupt, asserted: bool) -> Result<(), String> {
        match line {
            Interrupt::Irq => {
                self.shared.irq.set(asserted);
                if let Some(pins) = &*self.shared.window_pins.borrow() {
                    pins.set(line, asserted);
                }
            }
            Interrupt::Fiq if asserted => return Err("Dynarmic prototype has no routed FIQ".into()),
            Interrupt::Fiq => (),
        }
        Ok(())
    }

    fn exception_entries(&self) -> Option<armv7a::Entries> {
        (self.model != Model::CortexM4).then(|| self.exception_entries.get())
    }

    fn last_abort(&self) -> Option<armv7a::AbortRecord> {
        self.last_abort.get()
    }

    fn read_register(&self, register: Register, out: &mut [u8]) -> Result<usize, String> {
        let val = if self.model == Model::CortexM4 {
            self.read_mprofile_register(register)?
        } else {
            match register {
                Register::Pc => unsafe { ffi::dynarmic_get_reg(self.inst, 15) },
                Register::Sp => unsafe { ffi::dynarmic_get_reg(self.inst, 13) },
                Register::Arm32(arm::Register::R(n @ 0..=15)) => unsafe {
                    ffi::dynarmic_get_reg(self.inst, u32::from(n))
                },
                Register::Arm32(arm::Register::Cpsr) | Register::Pstate => unsafe {
                    ffi::dynarmic_get_cpsr(self.inst)
                },
                Register::Arm32(arm::Register::Spsr) => self.spsr()?,
                Register::Arm32(arm::Register::Fpscr) => unsafe {
                    ffi::dynarmic_get_fpscr(self.inst)
                },
                Register::Arm32(arm::Register::Cpacr) => unsafe {
                    ffi::dynarmic_get_cp15(self.inst, 0, 1, 0, 2)
                },
                Register::Arm32(arm::Register::Fpexc) => self.shared.fpexc.get(),
                _ => return Err(format!("unsupported register {register:?}")),
            }
        };
        let bytes = val.to_le_bytes();
        if let Some(word) = out.first_chunk_mut::<4>() {
            *word = bytes;
            Ok(4)
        } else {
            out.copy_from_slice(&bytes[..out.len()]);
            Ok(out.len())
        }
    }

    fn write_register(&self, register: Register, bytes: &[u8]) -> Result<(), String> {
        if bytes.len() < 4 {
            return Err("register write requires at least 4 bytes".into());
        }
        let val = u32::from_le_bytes(bytes[..4].try_into().unwrap());
        if self.model == Model::CortexM4 {
            return self.write_mprofile_register(register, val);
        }
        match register {
            // A host write of the PC is an interworking branch, as on Unicorn:
            // bit 0 selects Thumb or ARM state and is not part of the address.
            Register::Pc | arm::PC => unsafe {
                let cpsr = ffi::dynarmic_get_cpsr(self.inst);
                let state = cpsr & !0x20 | (val & 1) << 5;
                if state != cpsr {
                    ffi::dynarmic_set_cpsr(self.inst, state);
                }
                ffi::dynarmic_set_reg(self.inst, 15, val & !1)
            },
            Register::Sp => unsafe { ffi::dynarmic_set_reg(self.inst, 13, val) },
            Register::Arm32(arm::Register::R(n @ 0..=14)) => unsafe {
                ffi::dynarmic_set_reg(self.inst, u32::from(n), val)
            },
            Register::Arm32(arm::Register::Cpsr) | Register::Pstate => self.set_cpsr(val)?,
            Register::Arm32(arm::Register::Spsr) => self.set_spsr(val)?,
            Register::Arm32(arm::Register::Fpscr) => unsafe {
                ffi::dynarmic_set_fpscr(self.inst, val)
            },
            Register::Arm32(arm::Register::Fpexc) => self.set_fpexc(val)?,
            _ => return Err(format!("unsupported register {register:?}")),
        }
        Ok(())
    }

    fn coprocessor(&self, register: arm::Coprocessor, value: Option<u64>) -> Result<u64, String> {
        if self.shared.rprofile.is_some()
            && let Some(register) = rprofile::SystemRegister::decode(register)
        {
            let value = value
                .map(u32::try_from)
                .transpose()
                .map_err(|_| "CP15 value exceeds 32 bits")?;
            return self.rprofile_register(register, value).map(u64::from);
        }
        if self.model == Model::CortexM4 || register.cp != 15 || register.wide {
            return Err("Dynarmic only supports modeled 32-bit system accesses".into());
        }
        if let Some(val) = value {
            let word = u32::try_from(val).map_err(|_| "CP15 value exceeds 32 bits")?;
            unsafe {
                ffi::dynarmic_set_cp15(
                    self.inst,
                    register.opc1,
                    register.crn,
                    register.crm,
                    register.opc2,
                    word,
                );
            }
            Ok(val)
        } else {
            let val = unsafe {
                ffi::dynarmic_get_cp15(
                    self.inst,
                    register.opc1,
                    register.crn,
                    register.crm,
                    register.opc2,
                )
            };
            Ok(val as u64)
        }
    }

    fn read_memory(&self, address: u64, bytes: &mut [u8]) -> Result<(), String> {
        let (mapping, offset) = self
            .shared
            .mapping(address, bytes.len())
            .ok_or_else(|| format!("unmapped read at {address:#x}"))?;
        match mapping {
            Mapping::Backing { ptr, .. } => unsafe {
                self.shared.load_ram(ptr.as_ptr().add(offset), bytes);
            },
            Mapping::Mmio {
                callbacks, bias, ..
            } => {
                for (i, b) in bytes.iter_mut().enumerate() {
                    *b = unsafe {
                        (callbacks.read)(bias + (offset + i) as u64, 1, callbacks.data) as u8
                    };
                }
            }
        }
        Ok(())
    }

    fn translate(&self, address: u64, access: Access) -> Result<u64, String> {
        let address =
            u32::try_from(address).map_err(|_| "Dynarmic virtual address exceeds 32 bits")?;
        self.shared.translate(address, access)
    }

    fn read_virtual(&self, address: u64, access: Access, bytes: &mut [u8]) -> Result<(), String> {
        let mut address = address;
        let mut bytes = bytes;
        let required = match access {
            Access::Read => 1,
            Access::Write => 2,
            Access::Fetch => 4,
        };
        while !bytes.is_empty() {
            let room = 4096 - (address as usize & 4095);
            let (chunk, remaining) = bytes.split_at_mut(room.min(bytes.len()));
            let address32 =
                u32::try_from(address).map_err(|_| "Dynarmic virtual address exceeds 32 bits")?;
            let translated =
                self.shared
                    .walk(address32, chunk.len(), access)?
                    .map_err(|status| {
                        format!("ARMv7 memory fault at {address:#010x} (status {status:#04x})")
                    })?;
            let Some((
                Mapping::Backing {
                    ptr, permissions, ..
                },
                offset,
            )) = self.shared.mapping(translated, chunk.len())
            else {
                return Err(format!(
                    "Dynarmic virtual inspection requires RAM at {address:#x}"
                ));
            };
            if permissions & required == 0 {
                return Err(format!("Dynarmic virtual access denied at {address:#x}"));
            }
            unsafe {
                self.shared.load_ram(ptr.as_ptr().add(offset), chunk);
            }
            address += chunk.len() as u64;
            bytes = remaining;
        }
        Ok(())
    }

    fn write_memory(&self, address: u64, bytes: &[u8]) -> Result<(), String> {
        if bytes.is_empty() {
            return Ok(());
        }
        let (mapping, offset) = self
            .shared
            .mapping(address, bytes.len())
            .ok_or_else(|| format!("unmapped write at {address:#x}"))?;
        match mapping {
            Mapping::Backing { ptr, .. } => {
                let pointer = unsafe { ptr.as_ptr().add(offset) };
                unsafe {
                    self.shared.store_ram(pointer, bytes, true);
                }
                // Guest translations watch the backing, including any aliases.
                if self.model == Model::CortexM4 {
                    unsafe {
                        ffi::dynarmic_invalidate_cache(self.inst, address as u32, bytes.len())
                    };
                }
            }
            Mapping::Mmio {
                callbacks, bias, ..
            } => {
                for (i, &b) in bytes.iter().enumerate() {
                    unsafe {
                        (callbacks.write)(
                            bias + (offset + i) as u64,
                            1,
                            u64::from(b),
                            callbacks.data,
                        )
                    };
                }
            }
        }
        Ok(())
    }

    fn memory_regions(&self) -> Result<Vec<MemoryRegion>, String> {
        Ok(self
            .shared
            .mappings
            .borrow()
            .iter()
            .map(|(&begin, &mapping)| MemoryRegion {
                begin,
                end: begin + mapping.bytes() as u64 - 1,
                permissions: mapping.permissions(),
            })
            .collect())
    }

    fn rprofile_identity(&self, value: Option<u32>) -> Result<u32, String> {
        let profile = self
            .shared
            .rprofile
            .as_ref()
            .ok_or("Dynarmic has no R-profile")?;
        if let Some(value) = value {
            if self.run_limit.get().is_some() {
                return Err("identity changes require a stopped processor".into());
            }
            profile.cp14_identity.set(value);
        }
        Ok(profile.cp14_identity.get())
    }

    unsafe fn map_backing(
        &self,
        address: u64,
        bytes: usize,
        permissions: u32,
        backing: NonNull<u8>,
    ) -> Result<(), String> {
        unsafe { self.map_physical(address, address, bytes, permissions, backing) }
    }

    unsafe fn map_physical(
        &self,
        address: u64,
        physical: u64,
        bytes: usize,
        permissions: u32,
        backing: NonNull<u8>,
    ) -> Result<(), String> {
        let canonical_base = physical;
        ram_window_end(self.model, address, canonical_base, bytes)?;
        word_aligned(backing)?;
        // The same backing mapped again in the same place changes nothing.
        if let Some(&Mapping::Backing {
            bytes: mapped,
            permissions: current,
            ptr,
            canonical_base: canonical,
        }) = self.shared.mappings.borrow().get(&address)
            && (mapped, current, ptr, canonical) == (bytes, permissions, backing, canonical_base)
        {
            return Ok(());
        }
        self.refuse_overlap(address, bytes)?;
        self.shared.mapping_changed();
        self.shared.mappings.borrow_mut().insert(
            address,
            Mapping::Backing {
                bytes,
                permissions,
                ptr: backing,
                canonical_base,
            },
        );

        Ok(())
    }

    unsafe fn replace_physical(
        &self,
        address: u64,
        physical: u64,
        bytes: usize,
        permissions: u32,
        backing: NonNull<u8>,
    ) -> Result<(), String> {
        if self.run_limit.get().is_some() {
            return Err("physical replacement requires a stopped Dynarmic processor".into());
        }
        let end = ram_window_end(self.model, address, physical, bytes)?;
        word_aligned(backing)?;
        let owned = self.owned.borrow();
        let mut maps = self.shared.mappings.borrow_mut();
        let mut previous = Vec::new();
        let mut pieces = Vec::new();
        let mut cursor = address;
        while cursor < end {
            let Some((
                &base,
                &Mapping::Backing {
                    bytes,
                    permissions,
                    ptr,
                    canonical_base,
                },
            )) = maps.range(..=cursor).next_back()
            else {
                return Err("physical replacement has no complete external RAM underlay".into());
            };
            let limit = base + bytes as u64;
            if limit <= cursor {
                return Err("physical replacement has no complete external RAM underlay".into());
            }
            // RAM this processor allocated is one allocation, freed whole when
            // its mapping is unmapped: a piece of it left mapped would dangle.
            if owned.contains_key(&base) {
                return Err("Dynarmic cannot replace part of RAM it allocated".into());
            }
            previous.push(base);
            if base < address {
                pieces.push((
                    base,
                    Mapping::Backing {
                        bytes: (address - base) as usize,
                        permissions,
                        ptr,
                        canonical_base,
                    },
                ));
            }
            if end < limit {
                let offset = (end - base) as usize;
                pieces.push((
                    end,
                    Mapping::Backing {
                        bytes: (limit - end) as usize,
                        permissions,
                        ptr: unsafe { ptr.add(offset) },
                        canonical_base: canonical_base + offset as u64,
                    },
                ));
            }
            cursor = limit;
        }
        for base in previous {
            maps.remove(&base);
        }
        maps.extend(pieces);
        maps.insert(
            address,
            Mapping::Backing {
                bytes,
                permissions,
                ptr: backing,
                canonical_base: physical,
            },
        );
        drop(maps);
        drop(owned);
        self.shared.mapping_changed();
        Ok(())
    }

    fn map_zeroed(&self, address: u64, bytes: usize, permissions: u32) -> Result<(), String> {
        let backing = Backing::aligned_zeros(bytes, 4096)?;
        let ptr = NonNull::new(backing.as_ptr()).ok_or("null Dynarmic RAM backing")?;
        unsafe { self.map_backing(address, bytes, permissions, ptr)? };
        self.owned.borrow_mut().insert(address, backing);
        Ok(())
    }

    unsafe fn map_mmio(&self, address: u64, bytes: usize, callbacks: Mmio) -> Result<(), String> {
        self.install_mmio(address, bytes, callbacks, None, None)
    }

    unsafe fn map_mmio_fast(
        &self,
        address: u64,
        bytes: usize,
        callbacks: Mmio,
        mut fast_reads: Vec<FastMmioRead>,
    ) -> Result<(), String> {
        self.install_mmio(address, bytes, callbacks, None, None)?;
        if self.model == Model::CortexM4 && !fast_reads.is_empty() {
            fast_reads.sort_by_key(|read| read.register_offset);
            self.shared
                .thumb_fast_reads
                .borrow_mut()
                .insert(address, fast_reads);
        }
        Ok(())
    }

    unsafe fn map_mmio_projected(
        &self,
        address: u64,
        bytes: usize,
        callbacks: Mmio,
        mut fast_reads: Vec<FastMmioRead>,
        project: DeviceReadProjection,
    ) -> Result<(), String> {
        self.install_mmio(address, bytes, callbacks, Some(project), None)?;
        if self.model == Model::CortexM4 && !fast_reads.is_empty() {
            fast_reads.sort_by_key(|read| read.register_offset);
            self.shared
                .thumb_fast_reads
                .borrow_mut()
                .insert(address, fast_reads);
        }
        Ok(())
    }

    unsafe fn map_mmio_shared(
        &self,
        address: u64,
        bytes: usize,
        callbacks: Mmio,
        mut fast_reads: Vec<FastMmioRead>,
        shared: Arc<dyn SharedMmio>,
    ) -> Result<(), String> {
        self.install_mmio(address, bytes, callbacks, None, Some(shared))?;
        if self.model == Model::CortexM4 && !fast_reads.is_empty() {
            fast_reads.sort_by_key(|read| read.register_offset);
            self.shared
                .thumb_fast_reads
                .borrow_mut()
                .insert(address, fast_reads);
        }
        Ok(())
    }

    fn unmap(&self, address: u64, bytes: usize) -> Result<(), String> {
        let end = address
            .checked_add(bytes as u64)
            .ok_or("Dynarmic unmap overflows")?;
        let (base, mapping) = self
            .shared
            .mappings
            .borrow()
            .range(..=address)
            .next_back()
            .map(|(&base, &mapping)| (base, mapping))
            .filter(|&(base, mapping)| bytes != 0 && end <= base + mapping.bytes() as u64)
            .ok_or("Dynarmic can only unmap a range inside one mapping")?;
        if base != address || mapping.bytes() != bytes {
            return self.unmap_part(base, mapping, address, end);
        }
        self.shared.mapping_changed();
        self.shared.mappings.borrow_mut().remove(&address);
        self.shared.thumb_fast_reads.borrow_mut().remove(&address);
        self.owned.borrow_mut().remove(&address);
        self.invalidate_code(Some((address, address + bytes as u64)))?;
        Ok(())
    }

    fn protect(&self, _address: u64, _bytes: usize, _permissions: u32) -> Result<(), String> {
        Err("Dynarmic cannot change mapping protection".into())
    }

    unsafe fn backing_written(
        &self,
        physical: u64,
        backing: NonNull<u8>,
        bytes: usize,
    ) -> Result<(), String> {
        unsafe { self.shared.code_tracker.note_write(backing.as_ptr(), bytes) };
        if self.model == Model::CortexM4 {
            unsafe { ffi::dynarmic_invalidate_cache(self.inst, physical as u32, bytes) };
        }
        Ok(())
    }

    fn invalidate_code(&self, range: Option<(u64, u64)>) -> Result<(), String> {
        if let Some((begin, end)) = range {
            unsafe {
                ffi::dynarmic_invalidate_cache(
                    self.inst,
                    begin as u32,
                    (end.saturating_sub(begin)) as usize,
                );
            }
        } else {
            self.shared.thumb_code.borrow_mut().clear();
            unsafe { ffi::dynarmic_clear_cache(self.inst) };
        }
        Ok(())
    }

    fn revalidate_code(&self) -> Result<(), String> {
        if self.model == Model::CortexM4 {
            self.shared.revalidate_thumb_code();
            Ok(())
        } else {
            self.invalidate_code(None)
        }
    }

    fn run(&self, request: Run) -> Result<Exit, ExecutionError> {
        if self.model == Model::CortexM4 {
            return self.run_thumb(request, None, None);
        }
        if self.run_limit.get().is_some() {
            return Err("nested Dynarmic execution is unsupported".into());
        }
        self.last_progress.set(0);
        let stable = if self.shared.parallel_ram.get() {
            self.loops.stable.get()
        } else {
            self.loops.stable.replace(false)
        };
        if request.watchdog_us != 0 {
            return Err("Dynarmic does not support a host watchdog".into());
        }
        if request.instructions == Some(0) {
            return Ok(Exit::Stopped);
        }
        let begin = u32::try_from(request.begin).map_err(|_| "Dynarmic start exceeds 32 bits")?;
        unsafe { ffi::dynarmic_set_reg(self.inst, 15, begin & !1) };
        self.run_limit
            .set(Some(request.instructions.unwrap_or(usize::MAX) as u64));
        let anchor = self.pending_anchor.take().or_else(|| {
            self.shared
                .parallel_ram
                .get()
                .then(|| self.shared.guest_clock.get())
                .flatten()
                .map(|clock| DeviceReadAnchor { entries: 0, clock })
        });
        self.shared.read_anchor.set(anchor);
        let _reset_run_limit = ResetRunLimit(&self.run_limit, &self.shared.read_anchor);
        let _ordinary_blocks = OrdinaryBlocks(&self.shared);
        let remaining = || {
            self.run_limit
                .get()
                .unwrap()
                .saturating_sub(self.last_progress.get())
        };
        self.shared.device_accessed.set(false);
        self.shared.stopped.set(false);
        // Observers of a few instruction entries keep native execution:
        // translated blocks exit before each watched address, which then
        // steps through the observers.
        let fastmem_allowed = self.shared.prepare_watches()
            && request.until.is_none()
            && self.shared.fault_hooks.borrow().is_empty();
        let allow_batch = (stable
            || self.execution_policy.get() == fujimod_emulator_cpu::ExecutionPolicy::Interactive)
            && fastmem_allowed;
        self.shared.before_run(allow_batch, fastmem_allowed);
        if self.shared.parallel_ram.get() {
            self.shared.refresh_write_watches()?;
        }
        self.shared.refresh_exclusive_stores()?;
        let mut check_irq = true;
        let mut check_context = true;
        let mut replay = false;
        // The rest of the run is shorter than the native block at the PC.
        let mut tail = false;
        // The PC may lie anywhere in a block: at a run's start, and after
        // entries that ran untranslated from there. Other native runs resume
        // after an instruction that always ends a block.
        let mut fresh = true;
        // The board owns a core's instructions in Exact runs only, so
        // Interactive runs, concurrent windows and isolated calls translate
        // everything. In a serialized run every store the engine makes itself
        // is one the batch would make natively.
        let interpret = allow_batch
            && self.model == Model::CortexA7
            && self.board_owns_instructions.get()
            && !self.shared.parallel_ram.get();
        #[cfg(test)]
        let interpret =
            interpret && !self.shared.full_steps_only.get() && !self.shared.translate_only.get();
        let status = loop {
            if let Some(pins) = self.shared.window_pins.borrow().as_ref() {
                let (irq, _) = pins.levels();
                if self.shared.irq.replace(irq) != irq && irq {
                    check_irq = true;
                }
            }
            if self
                .window_pause
                .borrow()
                .as_ref()
                .is_some_and(|pause| pause.load(Ordering::Acquire) != 0)
            {
                break ffi::DynarmicExitReason::Stopped;
            }
            if remaining() == 0 {
                // Unicorn finds its budget spent at the entry of the next
                // block, which it has fetched by then: a run whose last
                // instruction leaves executable memory ends on that fetch.
                // Left to the next run, the owner would map a page that
                // offers execution a turn of the peers later. Only reuse a
                // kept page if the last instruction preserved its context.
                if self.model == Model::CortexA7
                    && !self.fetch_block_entry(request.until, allow_batch && !check_context)?
                {
                    return Ok(Exit::Stopped);
                }
                // A Cortex-A7 takes an IRQ that the run's last instruction
                // left pending and unmasked before the run ends, as Unicorn
                // does at that block entry, behind the fetch. Left to the
                // next run, the entry would wait for the peers' turns or a
                // device deadline, either of which may withdraw the
                // interrupt, and the program would go another way.
                if self.model == Model::CortexA7
                    && self.shared.irq.get()
                    && armv7a::enter_irq(self)?
                {
                    self.end_reservation_at_exception()?;
                    let mut entries = self.exception_entries.get();
                    entries.irq += 1;
                    self.exception_entries.set(entries);
                    self.shared.notify_exception(arm::Exception::Irq);
                    return Ok(Exit::Stopped);
                }
                break ffi::DynarmicExitReason::Timeout;
            }
            // Only the privilege bits of CPSR feed A7 translation. Native
            // batches preserve them and CP15. Consume the dirty bit here,
            // after any early pause, immediately before refreshing the key.
            // Descriptor writes and code invalidations are independent.
            let read_context = std::mem::take(&mut check_context)
                && (self.model != Model::CortexA7
                    || unsafe { ffi::dynarmic_take_control_change(self.inst) });
            self.shared.flush_changed_code(read_context);
            #[cfg(debug_assertions)]
            if self.model == Model::CortexA7 && !read_context {
                self.shared.assert_a7_memory_control();
            }
            let asserted = std::mem::take(&mut check_irq) && self.shared.irq.get();
            // Unicorn samples IRQ before starting a run, including after
            // a wait or an instruction the board retired outside the engine.
            // Once an instruction has run, its next block is fetched before
            // the block hook samples IRQ (even at the budget limit above).
            // This ordering mirrors the wrapper, not an ARM priority rule.
            if asserted
                && self.last_progress.get() != 0
                && self.model == Model::CortexA7
                && unsafe { ffi::dynarmic_get_cpsr(self.inst) } & 0x80 == 0
                && !self.fetch_block_entry(request.until, allow_batch)?
            {
                return Ok(Exit::Stopped);
            }
            if asserted && armv7a::enter_irq(self)? {
                self.end_reservation_at_exception()?;
                let mut entries = self.exception_entries.get();
                entries.irq += 1;
                self.exception_entries.set(entries);
                self.shared.notify_exception(arm::Exception::Irq);
                if self.shared.stopped.get() {
                    return Ok(Exit::Stopped);
                }
                if allow_batch
                    && self.last_progress.get() == 0
                    && !self.shared.device_accessed.get()
                {
                    // Exception entry spends no guest instructions. The
                    // board's admitted window still owns the handler's first
                    // instruction, now in the new privilege and register bank.
                    self.shared.refresh_exclusive_stores()?;
                    check_context = true;
                    continue;
                }
                return Ok(Exit::Stopped);
            }
            let must_step = std::mem::take(&mut replay) || tail;
            if interpret
                && !must_step
                && !self.shared.device_accessed.get()
                && std::mem::take(&mut fresh)
            {
                let entries =
                    unsafe { ffi::dynarmic_interpret(self.inst, remaining().min(24), true) };
                if entries != 0 {
                    self.last_progress.set(self.last_progress.get() + entries);
                    fresh = true;
                    continue;
                }
            }
            if !must_step && allow_batch && !self.shared.device_accessed.get() && remaining() >= 2 {
                let mut executed = 0;
                self.shared.fault.replace(None);
                self.shared.completed_inline_mmio.set(None);
                self.shared.native_base.set(self.last_progress.get());
                self.shared.native_budget.set(remaining());
                self.shared.batching.set(true);
                #[cfg(test)]
                self.shared
                    .native_attempts
                    .set(self.shared.native_attempts.get() + 1);
                let native_exit =
                    unsafe { ffi::dynarmic_run(self.inst, remaining(), &mut executed) };
                self.shared.batching.set(false);
                self.shared.transfer.set(None);
                self.shared.account_read_window();

                if executed > remaining()
                    && self.execution_policy.get() == fujimod_emulator_cpu::ExecutionPolicy::Exact
                {
                    return Err("Native instruction budget overrun".into());
                }
                self.last_progress.set(self.last_progress.get() + executed);
                #[cfg(test)]
                self.shared
                    .native_entries
                    .set(self.shared.native_entries.get() + executed);
                if let Some(error) = self.shared.fault.borrow_mut().take() {
                    return Err(error);
                }
                if let Some(completed) = self.shared.completed_inline_mmio.take() {
                    debug_assert!(self.shared.replay_base.get().is_none());
                    let pc = unsafe { ffi::dynarmic_get_reg(self.inst, 15) };
                    let instruction = self.shared.fetch_with_cached_page(pc)?.map_err(
                        |_| "Unable to fetch native memory instruction after inline MMIO",
                    )?;
                    self.finish_inline_mmio(pc, instruction, completed);
                    if completed.stop || self.shared.stopped.get() {
                        self.shared.stopped.set(true);
                        break ffi::DynarmicExitReason::Stopped;
                    }
                    check_irq = true;
                    continue;
                }
                if self.shared.stopped.get() {
                    break ffi::DynarmicExitReason::Stopped;
                }
                // Fetching the word and undoing base writeback cannot change
                // CPSR. Use one snapshot for Thumb and byte order, taken
                // after read accounting and discarded before the next batch.
                let memory = self
                    .shared
                    .replay_memory
                    .take()
                    .map(|address| (address, unsafe { ffi::dynarmic_replay_state(self.inst) }));
                if memory
                    .as_ref()
                    .is_some_and(|(_, state)| state.cpsr & 0x20 != 0)
                {
                    // A Thumb access the block could not serve. Its
                    // translation makes the access before it changes a
                    // register, and a refused multiple transfer has changed
                    // none; the step runs the whole instruction. The ARM
                    // decoding below does not apply to it.
                    self.shared.replay_mmio.set(None);
                    if let Some((base, value)) = self.shared.replay_base.take() {
                        unsafe { ffi::dynarmic_set_reg(self.inst, base, value) };
                    }
                    replay = true;
                } else if let Some((address, state)) = memory {
                    let prepared = self.shared.replay_mmio.take();
                    let pc = state.pc;
                    let instruction = self
                        .shared
                        .fetch_with_cached_page(pc)?
                        .map_err(|_| "Unable to fetch native memory instruction for replay")?;
                    if let Some((base, value)) = self.shared.replay_base.take() {
                        unsafe { ffi::dynarmic_set_reg(self.inst, base, value) };
                    } else if instruction & (1 << 24) == 0 {
                        let base = (instruction >> 16) & 15;
                        unsafe { ffi::dynarmic_set_reg(self.inst, base, address) };
                    }
                    // The replayed access is inside this instruction: board
                    // callbacks count it as entered, as in a single step.
                    self.shared.thumb_stepping.set(true);
                    let completed = self.complete_mmio(state, instruction, address, prepared);
                    self.shared.thumb_stepping.set(false);
                    if completed {
                        #[cfg(test)]
                        self.shared
                            .direct_transfers
                            .set(self.shared.direct_transfers.get() + 1);
                        check_irq = true;
                        if self.shared.stopped.get() {
                            break ffi::DynarmicExitReason::Stopped;
                        }
                        continue;
                    }
                    replay = true;
                } else if native_exit == ffi::DynarmicExitReason::InterruptRecheck {
                    check_irq = true;
                    continue;
                } else if native_exit == ffi::DynarmicExitReason::Replay {
                    replay = true;
                } else if native_exit == ffi::DynarmicExitReason::Undefined {
                    // The JIT counted the ARM word it refused and moved past
                    // it, whatever its condition. The step path decides.
                    let next = unsafe { ffi::dynarmic_get_reg(self.inst, 15) };
                    unsafe { ffi::dynarmic_set_reg(self.inst, 15, next.wrapping_sub(4)) };
                    self.last_progress.set(self.last_progress.get() - 1);
                    replay = true;
                } else if native_exit == ffi::DynarmicExitReason::Sev
                    && self
                        .window_events
                        .borrow()
                        .as_ref()
                        .is_some_and(|(events, _)| events.active() && events.try_send(None))
                {
                    // No processor sleeps in WFE: latch the event for every
                    // core and keep running, as the stepped path does.
                    continue;
                } else if native_exit == ffi::DynarmicExitReason::Wfe
                    && self
                        .window_events
                        .borrow()
                        .as_ref()
                        .is_some_and(|(events, core)| events.active() && wfe_consume(events, *core))
                {
                    // An event is latched for this core: WFE completes at once.
                    continue;
                } else if native_exit != ffi::DynarmicExitReason::Timeout {
                    break native_exit;
                } else if remaining() != 0 {
                    // No whole native block fits the remaining exact budget.
                    if interpret
                        && !self.shared.single_blocks.get()
                        && !self.shared.device_accessed.get()
                    {
                        // Run the rest untranslated. Single blocks or steps
                        // take over where the interpreter refuses.
                        let entries =
                            unsafe { ffi::dynarmic_interpret(self.inst, remaining(), false) };
                        if entries != 0 {
                            self.last_progress.set(self.last_progress.get() + entries);
                            continue;
                        }
                    }
                    if self.model == Model::CortexA7
                        && !self.shared.single_blocks.get()
                        && remaining() >= 2
                        && unsafe { ffi::dynarmic_get_cpsr(self.inst) } & 0x20 == 0
                    {
                        // Run the rest in blocks of one instruction, which
                        // fit any budget. They execute as ordinary blocks
                        // do and are translated once, apart from those.
                        // Thumb blocks are not cut: their tails step.
                        self.shared.set_single_blocks(true);
                        #[cfg(test)]
                        self.shared
                            .single_block_tails
                            .set(self.shared.single_block_tails.get() + 1);
                    } else {
                        // Step the few instructions left, as a retry from
                        // each of them would first compile a block starting
                        // there.
                        tail = remaining() <= NATIVE_TAIL_STEPS;
                        replay = true;
                    }
                }
                continue;
            }
            let pc = unsafe { ffi::dynarmic_get_reg(self.inst, 15) };
            if request.until == Some(u64::from(pc)) {
                break ffi::DynarmicExitReason::Timeout;
            }
            let cpsr = unsafe { ffi::dynarmic_get_cpsr(self.inst) };
            let thumb = cpsr & 0x20 != 0;
            // Only a Cortex-A7 translates Thumb blocks. On another core a
            // Thumb block would exit before its first instruction: step the
            // next one too.
            replay = thumb && self.model != Model::CortexA7;
            let fetch = |address: u32| {
                let fetched = if allow_batch {
                    self.shared.fetch_with_cached_page(address)
                } else {
                    self.shared.fetch(address)
                };
                fetched.map_err(|message| ExecutionError::Memory {
                    fault: Fault::FetchUnmapped,
                    message,
                })
            };
            // A Thumb instruction is one halfword or two, with the first in
            // the low bits; the second may sit in the next word.
            let mut fetched = fetch(pc & !3)?;
            let mut bytes = 4;
            if thumb && let Ok(word) = fetched {
                let first = (word >> ((pc & 2) * 8)) & 0xffff;
                if !athumb::wide(first as u16) {
                    fetched = Ok(first);
                    bytes = 2;
                } else if pc & 2 != 0 {
                    let second = pc.wrapping_add(2);
                    fetched = match fetch(second)? {
                        Ok(next) => Ok(first | next << 16),
                        Err(status) => {
                            self.enter_prefetch_abort(second, status)?;
                            return Ok(Exit::Stopped);
                        }
                    };
                }
            }
            let word = match fetched {
                Ok(word) => word,
                Err(status) => {
                    self.enter_prefetch_abort(pc, status)?;
                    return Ok(Exit::Stopped);
                }
            };
            #[cfg(test)]
            if thumb {
                self.shared
                    .thumb_steps
                    .set(self.shared.thumb_steps.get() + 1);
            }
            self.shared.stopped.set(false);
            self.shared.observe_instruction(pc, bytes);
            if self.shared.stopped.get() || remaining() == 0 {
                break ffi::DynarmicExitReason::Stopped;
            }
            // Most stepped instructions are plain: none of the handlers below
            // decodes them, so they skip the lot.
            let plain = !thumb && plain_step_word(word);
            #[cfg(test)]
            let plain = plain && !self.shared.full_steps_only.get();
            #[cfg(debug_assertions)]
            if plain {
                self.assert_plain_step(pc, cpsr, word)?;
            }
            #[cfg(test)]
            self.shared
                .plain_steps
                .set(self.shared.plain_steps.get() + u64::from(plain));
            // A32 words only: the decoder does not know Thumb halfwords.
            if !plain
                && !thumb
                && let Some(aborted) = self.execute_unprivileged_transfer(pc, cpsr, word)?
            {
                if aborted {
                    return Ok(Exit::Stopped);
                }
                check_irq = true;
                continue;
            }
            let mut boundary = false;
            if thumb {
                match self.thumb_operation(pc, cpsr, word)? {
                    athumb::Step::Retired { boundary } => {
                        if boundary {
                            check_irq = true;
                            check_context = true;
                        }
                        continue;
                    }
                    athumb::Step::Board(word) => return Ok(Exit::BeforeInstruction(word)),
                    athumb::Step::Aborted => return Ok(Exit::Stopped),
                    athumb::Step::Jit { boundary: ends } => boundary = ends,
                }
            }
            if !plain
                && !thumb
                && stable
                && request.until.is_none()
                && self.shared.rprofile.is_some()
                && fujimod_emulator_cpu::armv7r::pmu::poll::ClockPoll::is_read(word)
                && self.advance_clock_poll(pc, word, cpsr, remaining())?
            {
                check_irq = true;
                continue;
            }
            if !plain
                && !thumb
                && stable
                && word & 0x0f80_0000 == 0x0a80_0000
                && request.until.is_none()
                && self.advance_loop(pc, cpsr, word, remaining(), allow_batch)?
            {
                continue;
            }
            if !plain
                && !thumb
                && ((self.shared.rprofile.is_some() || allow_batch)
                    && self.board_owns_instructions.get()
                    || (!self.board_owns_instructions.get() && self.shared.parallel_ram.get()))
                && armv7a::exclusive_instruction(word)
                && !self.shared.exclusive_write_observed(word)
                && let Some(context) = self.shared.exclusive.borrow().clone()
            {
                if (word >> 28 == 15 || arm::condition_passes(word >> 28, cpsr))
                    && let Some(fault) = self.execute_exclusive_fast(word, cpsr, &context)?
                {
                    self.enter_exclusive_abort(pc, fault)?;
                    return Ok(Exit::Stopped);
                }
                unsafe { ffi::dynarmic_set_reg(self.inst, 15, pc.wrapping_add(4)) };
                self.last_progress.set(self.last_progress.get() + 1);
                #[cfg(test)]
                self.shared
                    .inlined_exclusives
                    .set(self.shared.inlined_exclusives.get() + 1);
                // Unicorn exits before an owned exclusive. Once the board
                // charges its last entry there is no next block this turn.
                if self.model == Model::CortexA7
                    && self.board_owns_instructions.get()
                    && remaining() == 0
                {
                    return Ok(Exit::Stopped);
                }
                continue;
            }
            if !plain
                && !thumb
                && self.shared.parallel_ram.get()
                && self.shared.rprofile.is_none()
                && matches!(word & 0x0fff_ffff, 0x0320_f002..=0x0320_f004)
            {
                unsafe { ffi::dynarmic_set_reg(self.inst, 15, pc.wrapping_add(4)) };
                self.last_progress.set(self.last_progress.get() + 1);
                if word >> 28 != 15 && !arm::condition_passes(word >> 28, cpsr) {
                    continue;
                }
                match word & 0x0fff_ffff {
                    0x0320_f002 => {
                        if self
                            .window_events
                            .borrow()
                            .as_ref()
                            .is_some_and(|(ev, core)| ev.active() && wfe_consume(ev, *core))
                        {
                            continue;
                        }
                        return Ok(Exit::Hint(Hint::WaitForEvent));
                    }
                    0x0320_f003 => return Ok(Exit::Hint(Hint::WaitForInterrupt)),
                    0x0320_f004 => {
                        if self
                            .window_events
                            .borrow()
                            .as_ref()
                            .is_some_and(|(ev, _)| ev.active() && ev.try_send(None))
                        {
                            continue;
                        }
                        return Ok(Exit::Hint(Hint::SendEvent));
                    }
                    _ => unreachable!(),
                }
            }
            // The checks below read an ARM word. A Thumb instruction the
            // board owns left through `thumb_operation` with its ARM
            // encoding; any other pair of halfwords only looks like one
            // (AND r3, r3, #0x20 reads as a conditional WFI).
            if !plain
                && !thumb
                && self.shared.parallel_ram.get()
                && self.shared.rprofile.is_none()
                && (word & 0x0f00_0f10 == 0x0e00_0f10)
                && ((word >> 16) & 15 == 9)
                && ((word >> 21) & 7 == 0)
                && matches!(word & 15, 12 | 13)
            {
                let rd = (word >> 12) & 15;
                if rd != 15 {
                    if word >> 28 == 15 || arm::condition_passes(word >> 28, cpsr) {
                        let crm = word & 15;
                        let op2 = (word >> 5) & 7;
                        let read = word & (1 << 20) != 0;
                        let now = self
                            .shared
                            .guest_clock
                            .get()
                            .and_then(|clock| clock.after(self.last_progress.get()).ok())
                            .map_or(0, |clock| clock.now);
                        let mut pmu = self.local_pmu.get();
                        let counter = pmu.cycles(now);
                        let mut handled = true;
                        if read {
                            let val = match (crm, op2) {
                                (12, 0) => Some(0x4103_3000 | pmu.pmcr),
                                (12, 1 | 2) => Some(u32::from(pmu.enabled) << 31),
                                (13, 0) => Some(counter),
                                _ => None,
                            };
                            if let Some(v) = val {
                                unsafe { ffi::dynarmic_set_reg(self.inst, rd, v) };
                            } else {
                                handled = false;
                            }
                        } else {
                            let val = unsafe { ffi::dynarmic_get_reg(self.inst, rd) };
                            pmu.counter = counter;
                            pmu.anchor = now;
                            match (crm, op2) {
                                (12, 0) if val & !15 == 0 => {
                                    pmu.pmcr = val & 9;
                                    if val & 4 != 0 {
                                        pmu.counter = 0;
                                    }
                                }
                                (12, 1) if val & !0x8000_0000 == 0 => pmu.enabled |= val != 0,
                                (12, 2) if val & !0x8000_0000 == 0 => pmu.enabled &= val == 0,
                                (13, 0) => pmu.counter = val,
                                _ => handled = false,
                            }
                            if handled {
                                self.local_pmu.set(pmu);
                            }
                        }
                        if handled {
                            unsafe { ffi::dynarmic_set_reg(self.inst, 15, pc.wrapping_add(4)) };
                            self.last_progress.set(self.last_progress.get() + 1);
                            continue;
                        }
                    } else {
                        unsafe { ffi::dynarmic_set_reg(self.inst, 15, pc.wrapping_add(4)) };
                        self.last_progress.set(self.last_progress.get() + 1);
                        continue;
                    }
                }
            }
            if !plain
                && !thumb
                && (self.board_owns_instructions.get() || self.shared.parallel_ram.get())
                && self.shared.rprofile.is_none()
                && ((armv7a::framework_instruction(word)
                    && !armv7a::mpidr_read(word)
                    // Unicorn answers only unconditional CBAR reads in
                    // the engine. The board retires conditional ones.
                    && (!armv7a::cbar_read(word)
                        || (word >> 28 < 14 && self.configuration_base.get().is_some())))
                    || (self.board_owns_instructions.get() && armv7a::exclusive_instruction(word)))
            {
                // An SEV nothing waits for only latches event registers,
                // which the board does when the run returns.
                if word == armv7a::SEV
                    && self
                        .shared
                        .send_events
                        .borrow()
                        .as_ref()
                        .is_some_and(|events| events.complete())
                {
                    unsafe { ffi::dynarmic_set_reg(self.inst, 15, pc.wrapping_add(4)) };
                    self.last_progress.set(self.last_progress.get() + 1);
                    // As a new run would: interrupts and context first.
                    check_irq = true;
                    check_context = true;
                    continue;
                }
                return Ok(Exit::BeforeInstruction(word));
            }
            if !thumb
                && word >> 28 == 15
                && let Some(outcome) = self.return_state_operation(word, pc.wrapping_add(4))?
            {
                self.last_progress.set(self.last_progress.get() + 1);
                match outcome {
                    status::ReturnState::Retired { next, .. } => {
                        unsafe { ffi::dynarmic_set_reg(self.inst, 15, next) };
                        check_irq = true;
                        check_context = true;
                        continue;
                    }
                    status::ReturnState::Aborted => return Ok(Exit::Stopped),
                }
            }
            if !plain
                && !thumb
                && let Some(outcome) = self
                    .status_instruction(pc, word)
                    .map_err(|error| format!("{error} (instruction {word:#010x} at {pc:#010x})"))?
            {
                if outcome.irq_check {
                    check_irq = true;
                }
                if outcome.context_changed {
                    check_context = true;
                }
                unsafe { ffi::dynarmic_set_reg(self.inst, 15, outcome.next) };
                self.last_progress.set(self.last_progress.get() + 1);
                continue;
            }
            if !plain && !thumb && coprocessor_unanswered(word, self.shared.rprofile.is_some()) {
                self.last_progress.set(self.last_progress.get() + 1);
                if word >> 28 != 15 && !arm::condition_passes(word >> 28, cpsr) {
                    // A failed condition retires it unexecuted, as Unicorn does.
                    unsafe { ffi::dynarmic_set_reg(self.inst, 15, pc.wrapping_add(4)) };
                    continue;
                }
                // Entered, then refused with the PC on it, as Unicorn reports it.
                return Err(ExecutionError::InvalidInstruction(format!(
                    "coprocessor instruction {word:#010x} at {pc:#010x}"
                )));
            }
            if !plain
                && !thumb
                && armv7a::is_vfp_instruction(word)
                && (word >> 28 == 15 || arm::condition_passes(word >> 28, cpsr))
                && !self.vfp_accessible()
            {
                if self.shared.rprofile.is_some() && armv7a::enter_disabled_vfp(self)? {
                    self.shared.clear_reservation()?;
                    let mut entries = self.exception_entries.get();
                    entries.undefined += 1;
                    self.exception_entries.set(entries);
                    self.last_progress.set(self.last_progress.get() + 1);
                    self.shared
                        .notify_exception(arm::Exception::UndefinedInstruction);
                    return Ok(Exit::Stopped);
                }
                // The refused instruction was entered, as Unicorn counts it
                // before reporting it invalid; the board then takes the
                // undefined exception and the handler runs it again.
                self.last_progress.set(self.last_progress.get() + 1);
                return Err(ExecutionError::InvalidInstruction(format!(
                    "VFP or Advanced SIMD disabled at {pc:#010x}"
                )));
            }
            if !plain && self.model == Model::CortexA7 {
                // T32 stores the halfwords of the same encoding reversed, and
                // its failed IT condition retired it above.
                let encoding = if thumb { word.rotate_left(16) } else { word };
                if armv7a::data_cache_by_address(encoding)
                    && (!thumb || encoding >> 28 == 14)
                    && arm::condition_passes(encoding >> 28, cpsr)
                    && self.data_cache_operand_aborts(encoding)?
                {
                    // Charged like any A7 instruction whose access aborts.
                    self.last_progress.set(self.last_progress.get() + 1);
                    return Ok(Exit::Stopped);
                }
            }
            let mut executed = 0;
            if !must_step
                && allow_batch
                && !self.shared.device_accessed.get()
                && remaining() >= 2
                && !thumb
                && batch_instruction(word) != 0
            {
                continue;
            }
            self.shared.fault.replace(None);
            self.shared.abort.set(None);
            self.tightened.set(false);
            if !plain && (boundary || !thumb && armv7a::block_boundary(word)) {
                check_irq = true;
                check_context = true;
            }
            // Board callbacks during the step count this instruction as
            // entered, as the Thumb step and batch positions do.
            self.shared.thumb_stepping.set(true);
            let status = if !thumb && word >> 28 != 15 && !arm::condition_passes(word >> 28, cpsr) {
                // A failed condition retires the word whatever it encodes. The
                // JIT refuses some words before it looks at their condition.
                unsafe { ffi::dynarmic_set_reg(self.inst, 15, pc.wrapping_add(4)) };
                executed = 1;
                ffi::DynarmicExitReason::Timeout
            } else if self.step_doubleword(pc, cpsr, word)? {
                executed = 1;
                if self.shared.stopped.get() {
                    ffi::DynarmicExitReason::Stopped
                } else {
                    ffi::DynarmicExitReason::Timeout
                }
            } else {
                // VFP multiple transfers use the same early writeback
                // in both encodings. T32 stores the halfwords reversed.
                let encoding = if thumb { word.rotate_left(16) } else { word };
                let vfp_writeback = encoding & 0x0e20_0e00 == 0x0c20_0a00;
                if self.model == Model::CortexA7
                    && (vfp_writeback || !thumb && a32_indexed_transfer(word))
                {
                    let rn = (encoding >> 16) & 15;
                    self.shared.step_base.set(Some((rn, self.reg(rn))));
                }
                // JIT store-exclusive callbacks return only success/failure.
                // On a permission abort the JIT still writes failure to Rd
                // and retires the instruction. Undo both before deriving
                // LR_abt and SPSR from the faulting instruction.
                let rd = if self.model != Model::CortexA7 || self.board_owns_instructions.get() {
                    None
                } else if thumb {
                    armv7a::abort::thumb_store_exclusive(word).map(|(rd, _, _)| rd)
                } else {
                    (word & 0x0f90_0ff0 == 0x0180_0f90).then_some(word >> 12 & 15)
                };
                let saved = rd.map(|rd| (rd, self.reg(rd)));
                // A multiple load with the base in its list has written
                // the loaded word to it when a later word aborts. The
                // handler finds the base as it was.
                let listed = (self.model == Model::CortexA7)
                    .then(|| listed_load_base(thumb, word))
                    .flatten()
                    .map(|base| (base, self.reg(base)));
                let status = unsafe { ffi::dynarmic_step(self.inst, &mut executed) };
                self.shared.step_base.set(None);
                if let Some((base, value)) = listed
                    && self.shared.abort.get().is_some()
                {
                    self.set_reg(base, value);
                }
                if let Some((rd, value)) = saved
                    && self.shared.abort.get().is_some()
                {
                    unsafe { ffi::dynarmic_set_cpsr(self.inst, cpsr) };
                    self.set_reg(rd, value);
                    self.set_reg(15, pc);
                }
                status
            };
            self.shared.thumb_stepping.set(false);

            if self.shared.device_accessed.replace(false)
                && (self.tightened.get() || self.shared.parallel_ram.get())
            {
                // The device callback refreshed the board's deadline. The
                // next observer entry checks the newly published IRQ pins.
                check_irq = true;
            }
            if let Some((address, status, access)) = self.shared.abort.take() {
                // Unicorn charges the A7 instruction that made a faulting
                // data access. The vector fetch belongs to the next run.
                if self.model == Model::CortexA7 && access != Access::Fetch {
                    self.last_progress.set(self.last_progress.get() + 1);
                }
                armv7a::abort::enter_reported(self, address, status, access)
                    .map_err(|error| format!("ARMv7 abort at {pc:#010x}, {access:?} {address:#010x}, FSR {status:#04x}: {error}"))?;
                self.end_reservation_at_exception()?;
                self.count_abort_entry(access);
                self.shared.notify_exception(if access == Access::Fetch {
                    arm::Exception::PrefetchAbort
                } else {
                    arm::Exception::DataAbort
                });
                return Ok(Exit::Stopped);
            }
            if let Some(error) = self.shared.fault.take() {
                // The memory callback runs after Dynarmic has entered this
                // instruction. Preserve its tick even though the access
                // aborts the step and returns an error.
                self.last_progress
                    .set(self.last_progress.get() + executed.max(1));
                return Err(error);
            }
            self.last_progress.set(self.last_progress.get() + executed);
            if matches!(
                status,
                ffi::DynarmicExitReason::Undefined | ffi::DynarmicExitReason::Unpredictable
            ) {
                // Refuse the instruction with its original PC and ITSTATE.
                unsafe {
                    ffi::dynarmic_set_reg(self.inst, 15, pc);
                    ffi::dynarmic_set_cpsr(self.inst, cpsr);
                }
            }
            if status != ffi::DynarmicExitReason::Timeout {
                break status;
            }
            if executed == 0 {
                return Err(format!("Dynarmic did not advance at {pc:#010x}").into());
            }
        };

        self.finish_run(status)
    }

    fn run_mprofile_batch(
        &self,
        request: Run,
        observe: &mut MProfileObserver<'_>,
    ) -> Result<Exit, ExecutionError> {
        if self.model != Model::CortexM4 {
            return Err("M-profile batch requires a Cortex-M4".into());
        }
        self.thumb_batches.set(self.thumb_batches.get() + 1);
        self.run_thumb(request, Some(observe), None)
    }

    fn run_mprofile_batch_with_exits(
        &self,
        request: Run,
        observe: &mut MProfileObserver<'_>,
        exit: &mut MProfileExitObserver<'_>,
    ) -> Result<Exit, ExecutionError> {
        if self.model != Model::CortexM4 {
            return Err("M-profile batch requires a Cortex-M4".into());
        }
        self.thumb_batches.set(self.thumb_batches.get() + 1);
        self.run_thumb(request, Some(observe), Some(exit))
    }

    fn set_loop_window(&self, stable: bool) -> Result<(), String> {
        self.loops.stable.set(stable);
        Ok(())
    }

    fn admits_loop_hold(&self, begin: u64, end: u64) -> bool {
        // An asserted IRQ the processor does not mask is taken at its next
        // instruction, whoever asserted it.
        // Shared interrupt pins are live; a run copies their level.
        let takes_irq = self.shared.live_irq() && self.cpsr() & 0x80 == 0;
        self.loops.mode.get() == fujimod_emulator_cpu::loops::LoopMode::Accelerate
            && !self.loop_observed(begin, end)
            && !takes_irq
    }
    fn set_loop_mode(&self, mode: fujimod_emulator_cpu::loops::LoopMode) -> Result<(), String> {
        if self.model == Model::CortexM4 && mode != fujimod_emulator_cpu::loops::LoopMode::Disabled
        {
            return Err("Dynarmic Cortex-M4 has no loop acceleration".into());
        }
        use fujimod_emulator_cpu::loops::LoopMode;
        let previous = self.loops.mode.replace(mode);
        let enabled = mode == LoopMode::Accelerate;
        if (previous == LoopMode::Accelerate) != enabled {
            unsafe { ffi::dynarmic_set_native_loop_acceleration(self.inst, enabled) };
        }
        Ok(())
    }

    fn tighten_instruction_limit(&self, total_entries: u64) -> Result<(), String> {
        let cap = self.run_limit.get().ok_or("Dynarmic has no active run")?;
        let limit = cap.min(total_entries);
        if self.shared.access_progress.get().is_some()
            && limit < self.shared.native_base.get() + self.shared.native_budget.get()
        {
            self.shared.limit_lowered.set(true);
        }
        self.run_limit.set(Some(limit));
        self.tightened.set(true);
        Ok(())
    }

    fn recheck_mprofile_interrupts_after_access(&self) -> Result<(), String> {
        // A stepped device access already rechecks before the next instruction.
        // For native Thumb memory blocks, finish this access and recheck in
        // the same run at its exact retired-entry count.
        if self.shared.access_progress.get().is_some() {
            self.shared.served_in_batch.set(true);
            unsafe { ffi::dynarmic_halt_after_access(self.inst) };
        }
        Ok(())
    }

    fn instruction_progress(&self) -> Option<u64> {
        Some(self.shared.entered_progress(self.last_progress.get()))
    }

    fn stop_before_instruction(&self) -> Result<(), String> {
        // Observers run before the step, so the stopped entry stays
        // unexecuted and uncounted, and the next run starts at it.
        if !self.shared.observing_entry.get() || self.shared.stopped.get() {
            return Err("instruction interception requires a live entry".into());
        }
        self.stop()
    }

    fn stop(&self) -> Result<(), String> {
        self.shared.stopped.set(true);
        unsafe { ffi::dynarmic_stop(self.inst) };
        Ok(())
    }

    fn stop_after_current_block(&self) -> Result<(), String> {
        self.stop()
    }

    fn snapshot(&self, previous: Option<&dyn Snapshot>) -> Result<Box<dyn Snapshot>, String> {
        if previous.is_some_and(|saved| saved.owner() != self.identity) {
            return Err("Dynarmic CPU snapshot belongs to another processor".into());
        }
        if self.model != Model::CortexM4 {
            return snapshot::Saved::capture(self);
        }
        let regs = std::array::from_fn(|i| self.reg(i as u32));
        let cpsr = self.cpsr();
        let fpscr = unsafe { ffi::dynarmic_get_fpscr(self.inst) };
        Ok(Box::new(SnapshotData {
            owner: self.identity,
            state: MProfileState {
                regs,
                cpsr,
                fpscr,
                banks: self.banks.borrow().clone(),
                fpexc: self.shared.fpexc.get(),
                mprofile: self.snapshot_mprofile(),
            },
        }))
    }

    fn restore(&self, snapshot: &dyn Snapshot) -> Result<(), String> {
        if self.model != Model::CortexM4 {
            return snapshot::Saved::restore(self, snapshot);
        }
        if snapshot.owner() != self.identity {
            return Err("Dynarmic CPU snapshot belongs to another processor".into());
        }
        let state = &snapshot
            .as_any()
            .downcast_ref::<SnapshotData>()
            .ok_or("invalid snapshot type")?
            .state;
        *self.banks.borrow_mut() = state.banks.clone();
        self.shared.fpexc.set(state.fpexc);
        for (i, &val) in state.regs.iter().enumerate() {
            self.set_reg(i as u32, val);
        }
        unsafe {
            ffi::dynarmic_set_cpsr(self.inst, state.cpsr);
            ffi::dynarmic_set_fpscr(self.inst, state.fpscr);
        }
        self.restore_mprofile(&state.mprofile);
        self.invalidate_code(None)
    }

    fn import_snapshot(&self, bytes: &[u8]) -> Result<Box<dyn Snapshot>, String> {
        if self.model == Model::CortexM4 {
            let bytes = bytes
                .strip_prefix(MPROFILE_SNAPSHOT_FORMAT)
                .ok_or("expected a Dynarmic Cortex-M4 snapshot")?;
            let (state, rest): (MProfileState, _) =
                postcard::take_from_bytes(bytes).map_err(|error| error.to_string())?;
            status::bank(state.cpsr)?;
            state.mprofile.validate()?;
            if !rest.is_empty() || state.fpexc & !0x4000_0000 != 0 || state.regs[15] & 1 != 0 {
                return Err("invalid Dynarmic Cortex-M4 snapshot state".into());
            }
            return Ok(Box::new(SnapshotData {
                owner: self.identity,
                state,
            }));
        }
        snapshot::Saved::import(self, bytes)
    }

    unsafe fn install_scheduler_hook(
        &self,
        callback: unsafe fn(u64, u32, *mut c_void),
        data: *mut c_void,
    ) -> Result<HookId, String> {
        let hook = unsafe {
            self.install_hook(Hook::Instruction {
                callback,
                data,
                range: HookRange::All,
            })?
        };
        self.scheduler_hook.set(Some(hook));
        Ok(hook)
    }

    unsafe fn install_hook(&self, hook: Hook) -> Result<HookId, String> {
        let key = self.shared.next_hook_id.get() + 1;
        self.shared.next_hook_id.set(key);
        if matches!(hook, Hook::Exception { .. }) && self.model == Model::CortexM4 {
            return Err("Dynarmic Cortex-M4 does not support architectural exception hooks".into());
        }
        if matches!(hook, Hook::Exception { .. }) {
            self.shared.exception_hooks.borrow_mut().push((key, hook));
        } else if let Hook::Fault { callback, data } = hook {
            self.shared.fault_hooks.borrow_mut().push(FaultHook {
                id: key,
                callback,
                data,
            });
        } else if matches!(hook, Hook::Instruction { .. } | Hook::Memory { .. }) {
            self.shared.observers.borrow_mut().push((key, hook));
            self.shared.watched.replace(None);
        } else if matches!(hook, Hook::Synchronization { .. }) && self.shared.parallel_ram.get() {
            // Windowed workers pump synchronization barriers on the owner thread
            // around MMIO callbacks and window boundaries.
        } else {
            return Err("Dynarmic does not support this CPU hook".into());
        }
        Ok(HookId {
            owner: self.identity,
            key,
        })
    }

    fn remove_hook(&self, hook: HookId) -> Result<(), String> {
        if hook.owner == self.identity {
            self.shared
                .observers
                .borrow_mut()
                .retain(|(id, _)| *id != hook.key);
            self.shared
                .exception_hooks
                .borrow_mut()
                .retain(|(id, _)| *id != hook.key);
            self.shared.watched.replace(None);
            self.shared
                .fault_hooks
                .borrow_mut()
                .retain(|h| h.id != hook.key);
        }
        Ok(())
    }

    unsafe fn translation_hooks(&self, _hooks: Option<TranslationHooks>) -> Result<(), String> {
        Ok(())
    }

    fn retry_block(&self, _instructions: u32) -> Result<(), String> {
        Ok(())
    }

    fn request_restart(&self) -> Result<(), String> {
        Ok(())
    }

    fn accounting(&self) -> Option<NonNull<BlockAccounting>> {
        None
    }

    unsafe fn observe_backings(&self, ranges: &[BackingObserver]) -> Result<(), String> {
        if ranges.iter().any(|range| {
            range.page_shift != 12
                || range.backing.as_ptr().addr() & 4095 != 0
                || range.bytes & 4095 != 0
        }) {
            return Err("Dynarmic backing observers require aligned 4 KiB pages".into());
        }
        let mut observers = self.shared.observed_backings.borrow_mut();
        observers.clear();
        observers.extend_from_slice(ranges);
        self.shared.has_observed_backings.set(!observers.is_empty());
        self.shared.last_marked_page.set(0);
        drop(observers);
        self.shared.clear_inline_pages();
        Ok(())
    }

    fn watch_stores(&self, _address: u64, _bytes: u64) -> Result<(), String> {
        Ok(())
    }

    fn hook_watched(&self, _hook: HookId, _watched: bool) -> Result<(), String> {
        Ok(())
    }

    fn precise_store_pc(&self, _on: bool) -> Result<(), String> {
        Ok(())
    }

    fn exit_counters(&self) -> Result<BTreeMap<&'static str, u64>, String> {
        let mut counters = BTreeMap::from([
            ("loop_accelerated_instructions", self.loops.skipped.get()),
            ("loop_clock_poll_instructions", self.loops.clock_poll.get()),
            ("projected_mmio_reads", self.shared.projected_reads.get()),
        ]);
        if self.model == Model::CortexA7 {
            counters.insert("translated_code_bytes", unsafe {
                ffi::dynarmic_code_cache_bytes(self.inst)
            } as u64);
            counters.insert("block_translations", unsafe {
                ffi::dynarmic_block_translations(self.inst)
            });
        }
        if self.model == Model::CortexM4 {
            counters.insert("mprofile_batches", self.thumb_batches.get());
        }
        Ok(counters)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod budget_tails;
    mod code_store;
    mod system_ops;
    mod transfers;
    mod write_watch;

    #[test]
    fn replayed_device_transfers_match_unicorn() {
        use fujimod_emulator_cpu_unicorn::{Library, aprofile};
        #[derive(Debug, PartialEq, Eq)]
        struct Access {
            transfer: (u64, u32, Option<u64>),
            registers: [u64; 5],
            entered: u64,
        }
        struct Device<'a> {
            cpu: &'a dyn Cpu,
            log: Vec<Access>,
        }
        impl Device<'_> {
            fn record(&mut self, offset: u64, width: u32, value: Option<u64>) {
                let mut registers = [0; 5];
                self.cpu
                    .read_scalars(
                        &[
                            Register::Pc,
                            arm::CORE[0],
                            arm::CORE[1],
                            arm::CORE[2],
                            arm::CORE[3],
                        ],
                        &mut registers,
                    )
                    .unwrap();
                self.log.push(Access {
                    transfer: (offset, width, value),
                    registers,
                    entered: self.cpu.instruction_progress().unwrap(),
                });
            }
        }
        unsafe fn read(offset: u64, width: u32, data: *mut c_void) -> u64 {
            unsafe { &mut *data.cast::<Device>() }.record(offset, width, None);
            0x1234_abcd
        }
        unsafe fn write(offset: u64, width: u32, value: u64, data: *mut c_void) {
            unsafe { &mut *data.cast::<Device>() }.record(offset, width, Some(value));
        }
        fn run(cpu: &dyn Cpu, thumb: bool, code: &[u32]) -> (Vec<Access>, [u64; 5], Option<u64>) {
            cpu.set_execution_policy(ExecutionPolicy::Exact).unwrap();
            cpu.map_zeroed(0, 4096, 7).unwrap();
            let mut device = Device { cpu, log: vec![] };
            // The callbacks run synchronously and are removed before device moves.
            unsafe {
                cpu.map_mmio(
                    0x8000,
                    4096,
                    Mmio {
                        read,
                        write,
                        data: (&raw mut device).cast(),
                    },
                )
                .unwrap();
            }
            cpu.write_register(
                arm::CPSR,
                &(if thumb { 0xf3u32 } else { 0xd3 }).to_le_bytes(),
            )
            .unwrap();
            cpu.write_register(arm::CORE[0], &0x8000u32.to_le_bytes())
                .unwrap();
            for (i, word) in code.iter().enumerate() {
                cpu.write_memory(4 * i as u64, &word.to_le_bytes()).unwrap();
            }
            cpu.set_loop_window(true).unwrap();
            let exit = cpu
                .run(Run {
                    begin: u64::from(thumb),
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(code.len()),
                })
                .unwrap();
            assert!(matches!(exit, Exit::Stopped), "{exit:?}");
            let mut regs = [0; 5];
            cpu.read_scalars(
                &[
                    Register::Pc,
                    arm::CORE[0],
                    arm::CORE[1],
                    arm::CORE[2],
                    arm::CORE[3],
                ],
                &mut regs,
            )
            .unwrap();
            let progress = cpu.instruction_progress();
            cpu.unmap(0x8000, 4096).unwrap();
            (device.log, regs, progress)
        }
        fn reference() -> aprofile::Core {
            let raw = Library::linked()
                .unwrap()
                .open(Model::CortexA7, 1 << 20)
                .unwrap();
            aprofile::Core::new(raw, Default::default()).unwrap()
        }
        let code = [
            0xe5d0_1001u32, // ldrb r1,[r0,#1]
            0xe580_1004,    // str r1,[r0,#4]
            0xe590_2008,    // ldr r2,[r0,#8]
            0xe5c0_2002,    // strb r2,[r0,#2]
            0xe490_3004,    // ldr r3,[r0],#4 (writeback)
            0xe281_1001,    // add r1,r1,#1
        ];
        let expected = run(&reference(), false, &code);
        // The callback sees the current PC and counts this entry, before
        // the load destination or the post-indexed base changes.
        assert_eq!(expected.0.len(), 5);
        for (i, access) in expected.0.iter().enumerate() {
            assert_eq!(access.registers[0], 4 * i as u64);
            assert_eq!(access.entered, i as u64 + 1);
        }
        assert_eq!(expected.0[0].registers, [0, 0x8000, 0, 0, 0]);
        assert_eq!(expected.0[1].registers, [4, 0x8000, 0xcd, 0, 0]);
        assert_eq!(expected.0[4].registers, [16, 0x8000, 0xcd, 0x1234_abcd, 0]);
        assert_eq!(expected.1, [24, 0x8004, 0xce, 0x1234_abcd, 0x1234_abcd]);
        assert_eq!(expected.2, Some(6));
        let cpu = Core::new(Model::CortexA7).unwrap();
        assert_eq!(run(&cpu, false, &code), expected);
        assert_eq!(cpu.shared.batch_accesses.get(), 5);
        assert_eq!(cpu.shared.direct_transfers.get(), 0);

        // Each column is the same sequence in ARM and wide Thumb encodings.
        // Keep the base aligned for the next access and overwrite it last.
        let pairs: [[u32; 2]; 9] = [
            [0xe490_3004, 0x3b04_f850], // ldr r3,[r0],#4
            [0xe5b0_2004, 0x2f04_f850], // ldr r2,[r0,#4]!
            [0xe480_3004, 0x3b04_f840], // str r3,[r0],#4
            [0xe4d0_1001, 0x1b01_f810], // ldrb r1,[r0],#1
            [0xe5e0_1001, 0x1f01_f800], // strb r1,[r0,#1]!
            [0xe0d0_10b2, 0x1b02_f830], // ldrh r1,[r0],#2
            [0xe1e0_10b2, 0x1f02_f820], // strh r1,[r0,#2]!
            [0xe590_0002, 0x0002_f8d0], // ldr r0,[r0,#2] (no writeback)
            [0xe281_1001, 0x0101_f101], // add r1,r1,#1
        ];
        for thumb in [false, true] {
            let code = pairs.map(|pair| pair[usize::from(thumb)]);
            let expected = run(&reference(), thumb, &code);
            assert_eq!(expected.0.len(), 8);
            let core = Core::new(Model::CortexA7).unwrap();
            assert_eq!(run(&core, thumb, &code), expected, "thumb={thumb}");
        }

        // Compare every device call, including the register state during
        // each word of a doubleword transfer.
        let doublewords: [[u32; 2]; 3] = [
            [0xe0c0_20d8, 0x2302_e8f0], // ldrd r2,r3,[r0],#8
            [0xe0c0_20f8, 0x2302_e8e0], // strd r2,r3,[r0],#8
            [0xe281_1001, 0x0101_f101], // add r1,r1,#1
        ];
        let compare = |cpu: &dyn Cpu, thumb: bool| {
            let code = doublewords.map(|pair| pair[usize::from(thumb)]);
            run(cpu, thumb, &code)
        };
        let expected = [false, true].map(|thumb| compare(&reference(), thumb));
        let actual =
            [false, true].map(|thumb| compare(&Core::new(Model::CortexA7).unwrap(), thumb));
        assert_eq!(actual, expected);
    }

    #[test]
    fn stepped_mmu_enable_changes_the_next_native_turn() {
        use fujimod_emulator_cpu_unicorn::{Library, aprofile};

        fn run(cpu: &dyn Cpu) -> [u64; 3] {
            cpu.set_execution_policy(ExecutionPolicy::Exact).unwrap();
            cpu.map_zeroed(0, 0x104000, 7).unwrap();
            cpu.write_register(arm::CPSR, &0xd3u32.to_le_bytes())
                .unwrap();
            // Set up a section that moves the entire first MiB. The last
            // instruction of the first turn enables translation.
            let code = [
                0xe3a0_1901u32, // mov r1,#0x4000
                0xee02_1f10,    // mcr TTBR0
                0xe3a0_2003,    // mov r2,#3
                0xee03_2f10,    // mcr DACR
                0xee11_0f10,    // mrc SCTLR
                0xe380_0001,    // orr r0,r0,#1
                0xee01_0f10,    // mcr SCTLR
            ];
            for (i, word) in code.into_iter().enumerate() {
                cpu.write_memory(0x1000 + 4 * i as u64, &word.to_le_bytes())
                    .unwrap();
            }
            cpu.write_memory(0x4000, &0x0010_0c02u32.to_le_bytes())
                .unwrap();
            for (p, add) in [(0x2000, 0xe283_3001u32), (0x102000, 0xe283_3002)] {
                cpu.write_memory(p, &add.to_le_bytes()).unwrap();
                cpu.write_memory(p + 4, &0xeaff_fffdu32.to_le_bytes())
                    .unwrap();
            }
            for (begin, instructions) in [(0x1000, code.len()), (0x2000, 8), (0x2000, 8)] {
                cpu.set_loop_window(true).unwrap();
                let exit = cpu
                    .run(Run {
                        begin,
                        until: None,
                        watchdog_us: 0,
                        instructions: Some(instructions),
                    })
                    .unwrap();
                assert!(matches!(exit, Exit::Stopped), "{exit:?}");
                assert_eq!(cpu.instruction_progress(), Some(instructions as u64));
            }
            let mut regs = [0; 3];
            cpu.read_scalars(&[arm::CORE[3], Register::Pc, arm::CPSR], &mut regs)
                .unwrap();
            regs
        }

        let raw = Library::linked()
            .unwrap()
            .open(Model::CortexA7, 1 << 20)
            .unwrap();
        let reference = aprofile::Core::new(raw, Default::default()).unwrap();
        let expected = run(&reference);
        assert_eq!(expected[0], 16);
        assert_eq!(run(&Core::new(Model::CortexA7).unwrap()), expected);
    }

    #[test]
    fn budget_fetch_checks_a_thumb_second_half_only_when_wide() {
        use fujimod_emulator_cpu_unicorn::{Library, aprofile};

        fn run(cpu: &dyn Cpu, first: u16) -> (Option<Fault>, u64, u64, u64) {
            cpu.set_execution_policy(ExecutionPolicy::Exact).unwrap();
            cpu.map_zeroed(0, 0x1000, 7).unwrap();
            cpu.write_register(arm::CPSR, &0xd3u32.to_le_bytes())
                .unwrap();
            cpu.write_register(arm::CORE[0], &0xfffu32.to_le_bytes())
                .unwrap();
            cpu.write_memory(0, &0xe281_1001u32.to_le_bytes()).unwrap(); // add r1,r1,#1
            cpu.write_memory(4, &0xe12f_ff10u32.to_le_bytes()).unwrap(); // bx r0
            cpu.write_memory(0xffe, &first.to_le_bytes()).unwrap();
            cpu.set_loop_window(true).unwrap();
            let fault = match cpu.run(Run {
                begin: 0,
                until: None,
                watchdog_us: 0,
                instructions: Some(2),
            }) {
                Ok(Exit::Stopped) => None,
                Err(ExecutionError::Memory { fault, .. }) => Some(fault),
                other => panic!("unexpected exit {other:?}"),
            };
            let mut regs = [0; 2];
            cpu.read_scalars(&[Register::Pc, arm::CPSR], &mut regs)
                .unwrap();
            (
                fault,
                cpu.instruction_progress().unwrap(),
                regs[0] & !1,
                regs[1],
            )
        }

        for first in [0x2129, 0xf240] {
            // MOVS or the first half of MOVW
            let raw = Library::linked()
                .unwrap()
                .open(Model::CortexA7, 1 << 20)
                .unwrap();
            let reference = aprofile::Core::new(raw, Default::default()).unwrap();
            let expected = run(&reference, first);
            assert_eq!(
                expected.0,
                (first == 0xf240).then_some(Fault::FetchUnmapped)
            );
            assert_eq!(expected.1, 2);
            assert_eq!(run(&Core::new(Model::CortexA7).unwrap(), first), expected);
        }
    }

    #[test]
    fn unpredictable_instruction_stops_at_the_word() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 0x1000, 7).unwrap();
        // CLZ r0, pc is unpredictable because the source is the PC.
        cpu.write_memory(0x1000, &0xe16f_0f1fu32.to_le_bytes())
            .unwrap();
        for count in [1, 4] {
            cpu.set_loop_window(count > 1).unwrap();
            let error = cpu
                .run(Run {
                    begin: 0x1000,
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(count),
                })
                .unwrap_err();
            assert!(matches!(error, ExecutionError::Backend(_)));
            assert_eq!(
                error.to_string(),
                "unpredictable ARM instruction 0xe16f0f1f at 0x00001000"
            );
            assert_eq!(cpu.reg(15), 0x1000);
            assert_eq!(cpu.instruction_progress(), Some(1));
        }
    }

    #[test]
    fn unpredictable_instruction_in_thumb_state() {
        for model in [Model::CortexA7, Model::CortexR5F, Model::CortexM4] {
            let cpu = Core::new(model).unwrap();
            cpu.map_zeroed(0x1000, 0x2000, 7).unwrap();
            if model != Model::CortexM4 {
                cpu.set_cpsr(0x1f3).unwrap();
            }
            // The two source fields of CLZ disagree across the page boundary.
            cpu.write_memory(0x1ffe, &[0xb1, 0xfa, 0x82, 0xf0]).unwrap();
            let error = cpu
                .run(Run {
                    begin: 0x1fff,
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(2),
                })
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                "unpredictable Thumb instruction 0xfab1f082 at 0x00001ffe"
            );
            assert_eq!(cpu.reg(15), 0x1ffe);
        }
    }

    #[test]
    fn thumb_push_tracks_every_word_in_a_batch_with_shared_ram() {
        let cpu = Core::new(Model::CortexM4).unwrap();
        let monitors = exclusive::Shared::default();
        let owner = monitors.lock().unwrap().register(64).unwrap();
        cpu.enable_parallel_ram(monitors.clone(), false);
        cpu.map_zeroed(0x1000, 0x1000, 7).unwrap();
        cpu.map_zeroed(0x4000, 0x1000, 3).unwrap();
        cpu.write_memory(0x1000, &[0x03, 0xb4]).unwrap(); // PUSH {R0,R1}
        cpu.set_reg(0, 19);
        cpu.set_reg(1, 29);
        cpu.set_reg(13, 0x4100);
        {
            let mut monitors = monitors.lock().unwrap();
            monitors.load(owner, 0x40fc, 4);
            monitors.begin_write_watch_window();
        }
        cpu.run_mprofile_batch(
            Run {
                begin: 0x1001,
                until: None,
                watchdog_us: 0,
                instructions: Some(1),
            },
            &mut |_| Ok(MProfileAction::Execute),
        )
        .unwrap();
        assert_eq!(cpu.instruction_progress(), Some(1));
        assert_eq!(cpu.shared.thumb_ram_store_callbacks.get(), 2);
        assert_eq!(cpu.reg(13), 0x40f8);
        let mut bytes = [0; 8];
        cpu.read_memory(0x40f8, &mut bytes).unwrap();
        assert_eq!(bytes, [19, 0, 0, 0, 29, 0, 0, 0]);
        assert_eq!(monitors.lock().unwrap().reservation(owner), None);
        monitors.lock().unwrap().end_write_watch_window();

        unsafe fn device_read(_: u64, _: u32, _: *mut c_void) -> u64 {
            0
        }
        unsafe fn device_write(_: u64, _: u32, _: u64, _: *mut c_void) {}
        unsafe {
            cpu.map_mmio(
                0x40fc,
                4,
                Mmio {
                    read: device_read,
                    write: device_write,
                    data: std::ptr::null_mut(),
                },
            )
            .unwrap();
        }
        assert!(cpu.shared.tracked_thumb_store_span(0x40f8, 8).is_none());
    }

    #[test]
    fn thumb_wide_transfers_match_stepping_within_and_across_pages() {
        for (stack, data) in [(0x6100u32, 0x3100u32), (0x6100, 0x3104), (0x6004, 0x3ffc)] {
            for step in [false, true] {
                let cpu = Core::new(Model::CortexM4).unwrap();
                cpu.map_zeroed(0x1000, 0x2000, 7).unwrap();
                cpu.map_zeroed(0x3000, 0x2000, 3).unwrap();
                cpu.map_zeroed(0x5000, 0x2000, 3).unwrap();
                // PUSH.W {r4,r5}; POP.W {r6,r7}; STRD r6,r7,[r0,#4];
                // LDRD r8,r9,[r0,#4]. The first opcode spans code pages.
                let code = [
                    0xe92du16, 0x0030, 0xe8bd, 0x00c0, 0xe9c0, 0x6701, 0xe9d0, 0x8901,
                ];
                let program: Vec<_> = code.into_iter().flat_map(u16::to_le_bytes).collect();
                cpu.write_memory(0x1ffe, &program).unwrap();
                cpu.set_reg(0, data - 4);
                cpu.set_reg(4, 0x1234_5678);
                cpu.set_reg(5, 0x9abc_def0);
                cpu.set_reg(13, stack);

                let exit = cpu
                    .run_mprofile_batch(
                        Run {
                            begin: 0x1fff,
                            until: step.then_some(0x200e),
                            watchdog_us: 0,
                            instructions: Some(4),
                        },
                        &mut |_| Ok(MProfileAction::Execute),
                    )
                    .unwrap();

                assert!(matches!(exit, Exit::Stopped));
                assert_eq!(cpu.instruction_progress(), Some(4));
                assert_eq!(cpu.reg(15), 0x200e);
                assert_eq!(cpu.reg(13), stack);
                assert_eq!((cpu.reg(6), cpu.reg(7)), (0x1234_5678, 0x9abc_def0));
                assert_eq!((cpu.reg(8), cpu.reg(9)), (0x1234_5678, 0x9abc_def0));
                for address in [stack - 8, data] {
                    let mut bytes = [0; 8];
                    cpu.read_memory(u64::from(address), &mut bytes).unwrap();
                    assert_eq!(u64::from_le_bytes(bytes), 0x9abc_def0_1234_5678);
                }
            }
        }
    }

    #[test]
    fn thumb_wide_pop_preserves_the_return_pc() {
        for step in [false, true] {
            let cpu = Core::new(Model::CortexM4).unwrap();
            cpu.map_zeroed(0x1000, 0x1000, 7).unwrap();
            cpu.map_zeroed(0x3000, 0x1000, 3).unwrap();
            // POP.W {r4-r11,pc}; WFI.
            cpu.write_memory(0x1000, &[0xbd, 0xe8, 0xf0, 0x8f, 0x30, 0xbf])
                .unwrap();
            let stack: Vec<_> = (0x2200u32..0x2208)
                .chain([0x1005])
                .flat_map(u32::to_le_bytes)
                .collect();
            cpu.write_memory(0x3100, &stack).unwrap();
            cpu.set_reg(13, 0x3100);

            let exit = cpu
                .run_mprofile_batch(
                    Run {
                        begin: 0x1001,
                        until: step.then_some(0x1004),
                        watchdog_us: 0,
                        instructions: Some(1),
                    },
                    &mut |_| Ok(MProfileAction::Execute),
                )
                .unwrap();
            assert!(matches!(exit, Exit::Stopped), "{exit:?}");
            assert_eq!(cpu.instruction_progress(), Some(1));
            assert_eq!(cpu.reg(15), 0x1004);
            assert_eq!(cpu.reg(13), 0x3124);
            assert_eq!(cpu.reg(4), 0x2200);
            assert_eq!(cpu.reg(11), 0x2207);
        }
    }

    #[test]
    fn thumb_wide_pop_replays_before_an_inline_device_read() {
        unsafe fn read(offset: u64, size: u32, data: *mut c_void) -> u64 {
            assert_eq!(size, 4);
            let reads = unsafe { &*data.cast::<Cell<u32>>() };
            reads.set(reads.get() + 1);
            10 + offset
        }
        unsafe fn write(_: u64, _: u32, _: u64, _: *mut c_void) {
            unreachable!()
        }

        let cpu = Core::new(Model::CortexM4).unwrap();
        let reads = Cell::new(0u32);
        cpu.map_zeroed(0x1000, 0x1000, 7).unwrap();
        unsafe {
            cpu.map_mmio(
                0x3000,
                0x1000,
                Mmio {
                    read,
                    write,
                    data: (&raw const reads).cast_mut().cast(),
                },
            )
            .unwrap();
        }
        let inline_reads = std::rc::Rc::new(Cell::new(0u32));
        let recorded_inline_reads = inline_reads.clone();
        cpu.set_inline_device(InlineDevice {
            base: 0x3000,
            bytes: 0x1000,
            access: std::rc::Rc::new(move |_, _, _| {
                recorded_inline_reads.set(recorded_inline_reads.get() + 1);
                Some(0)
            }),
        })
        .unwrap();
        // POP.W {r4,r5}; WFI.
        cpu.write_memory(0x1000, &[0xbd, 0xe8, 0x30, 0, 0x30, 0xbf])
            .unwrap();
        cpu.set_reg(13, 0x3000);
        let exit = cpu
            .run_mprofile_batch(
                Run {
                    begin: 0x1001,
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(2),
                },
                &mut |_| Ok(MProfileAction::Execute),
            )
            .unwrap();
        assert!(matches!(
            exit,
            Exit::Hint(fujimod_emulator_cpu::Hint::WaitForInterrupt)
        ));
        assert_eq!(inline_reads.get(), 0);
        assert_eq!(reads.get(), 2);
        assert_eq!((cpu.reg(4), cpu.reg(5)), (10, 14));
        assert_eq!(cpu.reg(13), 0x3008);
        assert_eq!(cpu.instruction_progress(), Some(2));
    }

    #[test]
    fn tracked_stores_examine_the_entire_canonical_reservation_range() {
        const RESERVED: u64 = 0x5000;
        let cpu = Core::new(Model::CortexM4).unwrap();
        let monitors = exclusive::Shared::default();
        let owner = monitors.lock().unwrap().register(64).unwrap();
        cpu.enable_parallel_ram(monitors.clone(), false);
        {
            let mut monitors = monitors.lock().unwrap();
            monitors.load(owner, RESERVED, 4);
            assert_eq!(
                monitors.begin_write_watch_window(),
                BTreeSet::from([RESERVED])
            );
        }
        // Only an x86-64 Thumb core rechecks its stores against peers' watches.
        assert_eq!(
            cpu.shared.refresh_write_watches().unwrap(),
            cfg!(target_arch = "x86_64")
        );
        let saved = monitors.lock().unwrap().save(owner);
        cpu.shared.note_guest_store(RESERVED - 2, 2);
        {
            let mut monitors = monitors.lock().unwrap();
            monitors.restore(owner, saved);
            assert!(monitors.reservation(owner).is_some());
        }
        cpu.shared.note_guest_store(RESERVED - 2, 4);
        assert_eq!(monitors.lock().unwrap().reservation(owner), None);
    }

    #[test]
    #[cfg(target_arch = "aarch64")]
    fn a_peer_can_join_without_flushing_the_thumb_ram_entry() {
        const DATA: u32 = 0x3000;
        const RESERVED: u64 = 0x5000;
        let cpu = Core::new(Model::CortexM4).unwrap();
        let monitors = exclusive::Shared::default();
        let owner = monitors.lock().unwrap().register(64).unwrap();
        cpu.enable_parallel_ram(monitors.clone(), false);
        cpu.map_zeroed(0x1000, 0x1000, 7).unwrap();
        cpu.map_zeroed(u64::from(DATA), 0x1000, 3).unwrap();
        // str r1, [r0]; b 0x1000
        cpu.write_memory(0x1000, &[0x01, 0x60, 0xfd, 0xe7]).unwrap();
        cpu.set_reg(0, DATA);
        cpu.set_reg(1, 47);
        let run = |sole| {
            cpu.set_window_sole_processor(sole);
            cpu.run_mprofile_batch(
                Run {
                    begin: 0x1001,
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(8),
                },
                &mut |_| Ok(MProfileAction::Execute),
            )
            .unwrap();
        };
        {
            let mut monitors = monitors.lock().unwrap();
            monitors.load(owner, RESERVED, 4);
            assert_eq!(
                monitors.begin_write_watch_window(),
                BTreeSet::from([RESERVED])
            );
        }
        run(true);
        let cached = cpu.shared.inline_page(DATA);
        assert_eq!(cached.addr() & 1, 0);
        assert!(!cached.is_null());
        let saved = monitors.lock().unwrap().save(owner);
        run(false);
        assert_eq!(cpu.shared.inline_page(DATA), cached);
        {
            let mut monitors = monitors.lock().unwrap();
            // The new run invalidated snapshots before its unmonitored stores.
            monitors.restore(owner, saved);
            assert_eq!(monitors.reservation(owner), None);
        }
        run(true);
        assert_eq!(cpu.shared.inline_page(DATA), cached);
        monitors.lock().unwrap().end_write_watch_window();
    }

    #[test]
    fn thumb_primask_updates_recheck_on_the_next_instruction() {
        for control in [0u32, 1] {
            let cpu = Core::new(Model::CortexM4).unwrap();
            cpu.map_zeroed(0x1000, 4096, 7).unwrap();
            cpu.write_register(
                Register::Arm32(arm::Register::Control),
                &control.to_le_bytes(),
            )
            .unwrap();
            // CPSID i; CPSID i; MSR PRIMASK,r0; CPSIE i; MOVS r2,#7.
            let code = [0xb672u16, 0xb672, 0xf380, 0x8810, 0xb662, 0x2207];
            cpu.write_memory(
                0x1000,
                &code
                    .into_iter()
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            cpu.set_reg(0, 0);
            let mut checks = Vec::new();
            cpu.run_mprofile_batch(
                Run {
                    begin: 0x1001,
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(5),
                },
                &mut |observation| {
                    if let MProfileObservation::Recheck { pc } = observation {
                        let mut mask = [0; 4];
                        cpu.read_register(Register::Arm32(arm::Register::Primask), &mut mask)
                            .unwrap();
                        checks.push((pc, u32::from_le_bytes(mask)));
                    }
                    Ok(MProfileAction::Execute)
                },
            )
            .unwrap();
            // Only the cleared mask is rechecked; CPSID raises it.
            let expected: &[(u32, u32)] = if control == 0 { &[(0x1008, 0)] } else { &[] };
            assert_eq!(checks, expected);
            assert_eq!(cpu.instruction_progress(), Some(5));
            assert_eq!(cpu.reg(15), 0x100c);
            assert_eq!(cpu.reg(2), 7);
        }
    }

    #[test]
    fn translated_coprocessor_instructions_without_an_answer_end_the_run() {
        // The host step refuses these first. Translated anyway, each must end
        // the run as undefined instead of stopping the process.
        let words = [
            0xee00_0710u32, // mcr p7, 0, r0, c0, c0, 0
            0xee00_0f00,    // cdp p15, 0, c0, c0, c0, 0
            0xec51_0f0f,    // mrrc p15, 0, r0, r1, c15
            0xed90_2e00,    // ldc p14, c2, [r0]
            0xfe10_0f10,    // mrc2 p15, 0, r0, c0, c0, 0
        ];
        for word in words {
            let cpu = Core::new(Model::CortexA7).unwrap();
            cpu.map_zeroed(0x1000, 4096, 7).unwrap();
            cpu.write_memory(0x1000, &word.to_le_bytes()).unwrap();
            cpu.set_reg(15, 0x1000);
            let mut executed = 0;
            let status = unsafe { ffi::dynarmic_step(cpu.inst, &mut executed) };
            assert!(
                matches!(status, ffi::DynarmicExitReason::Undefined),
                "{word:#010x}"
            );
        }
    }

    #[test]
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    fn fused_thumb_access_replays_after_retiring_the_mixed_width_prefix() {
        let cpu = Core::new(Model::CortexM4).unwrap();
        cpu.map_zeroed(0x1000, 4096, 7).unwrap();
        // MOVS R0,#1; ADD.W R0,R0,#2; LDR R2,[R1]; WFI.
        let code = [0x2001u16, 0xf100, 0x0002, 0x680a, 0xbf30];
        cpu.write_memory(
            0x1000,
            &code
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        cpu.set_reg(0, 0);
        cpu.set_reg(1, 0x3000); // Unmapped, so the checked access needs replay.
        cpu.set_reg(2, 55);
        cpu.set_reg(15, 0x1000);
        cpu.shared.batching.set(true);
        unsafe { ffi::dynarmic_enable_thumb_access_fusion(cpu.inst) };

        let mut executed = 0;
        unsafe { ffi::dynarmic_run(cpu.inst, 2, &mut executed) };
        assert_eq!(executed, 0, "the fused block must respect its full budget");
        assert_eq!(cpu.reg(15), 0x1000);

        unsafe { ffi::dynarmic_run(cpu.inst, 3, &mut executed) };
        assert_eq!(executed, 2);
        assert_eq!(cpu.reg(0), 3);
        assert_eq!(cpu.reg(2), 55);
        assert_eq!(cpu.reg(15), 0x1006);
        assert_eq!(cpu.shared.replay_memory.take(), Some(0x3000));
    }

    #[test]
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    fn thumb_halfword_reads_use_the_entry_tick_and_fall_back_at_the_deadline() {
        unsafe fn fallback(_: u64, _: u32, _: *mut c_void) -> u64 {
            0xabcd
        }
        unsafe fn write(_: u64, _: u32, _: u64, _: *mut c_void) {
            unreachable!()
        }

        let cpu = Core::new(Model::CortexM4).unwrap();
        unsafe { ffi::dynarmic_enable_thumb_access_fusion(cpu.inst) };
        cpu.map_zeroed(0x1000, 4096, 7).unwrap();
        let ticks = Arc::new(std::sync::Mutex::new(Vec::new()));
        let observed = ticks.clone();
        let read = FastMmioRead::clocked_u16(
            0,
            Arc::new(move |tick| {
                observed.lock().unwrap().push(tick);
                (tick < 104).then_some(0x1234)
            }),
        );
        read.set_enabled(true);
        unsafe {
            cpu.map_mmio_fast(
                0x3000,
                4096,
                Mmio {
                    read: fallback,
                    write,
                    data: std::ptr::null_mut(),
                },
                vec![read],
            )
            .unwrap();
        }
        // MOVS R3,#1; LDRH R0,[R1]; ADDS R3,#1; LDRH R2,[R1]; WFI.
        let code = [0x2301u16, 0x8808, 0x3301, 0x880a, 0xbf30];
        cpu.write_memory(
            0x1000,
            &code
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        cpu.set_reg(1, 0x3000);
        cpu.set_guest_clock(Clock {
            now: 100,
            phase: 0,
            ratio: timeline::Ratio::new(1, 1).unwrap(),
        })
        .unwrap();
        cpu.run_mprofile_batch(
            Run {
                begin: 0x1001,
                until: None,
                watchdog_us: 0,
                instructions: Some(8),
            },
            &mut |_| Ok(MProfileAction::Execute),
        )
        .unwrap();

        assert_eq!(*ticks.lock().unwrap(), [102, 104]);
        assert_eq!(cpu.reg(0), 0x1234);
        assert_eq!(cpu.reg(2), 0xabcd);
    }

    #[test]
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    fn thumb_polled_reads_follow_a_remapped_device() {
        unsafe fn fallback(_: u64, _: u32, _: *mut c_void) -> u64 {
            unreachable!()
        }
        unsafe fn write(_: u64, _: u32, _: u64, _: *mut c_void) {
            unreachable!()
        }
        let mmio = Mmio {
            read: fallback,
            write,
            data: std::ptr::null_mut(),
        };
        let fixed = |value| {
            let read =
                FastMmioRead::atomic_u32(0, Arc::new(std::sync::atomic::AtomicU32::new(value)));
            read.set_enabled(true);
            read
        };

        let cpu = Core::new(Model::CortexM4).unwrap();
        unsafe { ffi::dynarmic_enable_thumb_access_fusion(cpu.inst) };
        cpu.map_zeroed(0x1000, 4096, 7).unwrap();
        unsafe {
            cpu.map_mmio_fast(0x3000, 4096, mmio, vec![fixed(0x11)])
                .unwrap()
        };
        // LDR R0,[R1]; LDR R2,[R1]; WFI.
        let code = [0x6808u16, 0x680a, 0xbf30];
        cpu.write_memory(
            0x1000,
            &code
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        let run = |cpu: &Core| {
            cpu.set_reg(1, 0x3000);
            cpu.run_mprofile_batch(
                Run {
                    begin: 0x1001,
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(3),
                },
                &mut |_| Ok(MProfileAction::Execute),
            )
            .unwrap();
            (cpu.reg(0), cpu.reg(2))
        };
        assert_eq!(run(&cpu), (0x11, 0x11));

        cpu.unmap(0x3000, 4096).unwrap();
        unsafe {
            cpu.map_mmio_fast(0x3000, 4096, mmio, vec![fixed(0x22)])
                .unwrap()
        };
        assert_eq!(run(&cpu), (0x22, 0x22));
    }

    #[test]
    fn mprofile_store_guard_keeps_cached_pages_on_the_hook_path() {
        unsafe fn count_store(_: Access, _: u64, _: i32, _: i64, data: *mut c_void) {
            let count = unsafe { &*data.cast::<Cell<u64>>() };
            count.set(count.get() + 1);
        }
        let cpu = Core::new(Model::CortexM4).unwrap();
        cpu.map_zeroed(0x1000, 0x1000, 7).unwrap();
        let data = Backing::aligned_zeros(0x1000, 0x1000).unwrap();
        unsafe {
            cpu.map_physical(
                0x3000,
                0xa000,
                0x1000,
                3,
                NonNull::new(data.as_ptr()).unwrap(),
            )
            .unwrap();
        }
        // str r1, [r0]; b 0x1000
        cpu.write_memory(0x1000, &[0x01, 0x60, 0xfd, 0xe7]).unwrap();
        let stores = Cell::new(0u64);
        unsafe {
            cpu.install_hook(Hook::Memory {
                callback: count_store,
                data: (&stores as *const Cell<u64>).cast_mut().cast(),
                read: false,
                write: true,
                range: HookRange::All,
            })
            .unwrap();
        }
        let domain = exclusive::Shared::default();
        let peer = domain.lock().unwrap().register(64).unwrap();
        assert!(cpu.gate_store_hooks(Some(domain.clone())).unwrap());
        // A peer's live reservation raises the guard. Stores through a cached
        // writable page must still reach the hook.
        domain.lock().unwrap().load(peer, 0xa800, 4);
        cpu.set_reg(0, 0x3000);
        for value in 1..4u32 {
            cpu.set_reg(1, value);
            cpu.shared
                .install_inline_page(0x3000, data.as_ptr(), Access::Write);
            let before = stores.get();
            cpu.run_mprofile_batch(
                Run {
                    begin: 0x1001,
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(8),
                },
                &mut |_| Ok(MProfileAction::Execute),
            )
            .unwrap();
            assert!(stores.get() > before);
            let mut stored = [0; 4];
            cpu.read_memory(0x3000, &mut stored).unwrap();
            assert_eq!(u32::from_le_bytes(stored), value);
        }
    }

    #[test]
    #[cfg(target_arch = "aarch64")]
    fn mprofile_inline_shared_stores_respect_new_physical_watches() {
        let cpu = Core::new(Model::CortexM4).unwrap();
        let monitors = exclusive::Shared::default();
        let owner = monitors.lock().unwrap().register(64).unwrap();
        cpu.enable_parallel_ram(monitors.clone(), true);
        cpu.map_zeroed(0x1000, 0x1000, 7).unwrap();
        let data = Backing::aligned_zeros(0x1000, 0x1000).unwrap();
        unsafe {
            cpu.map_physical(
                0x3000,
                0xa000 - 4,
                0x1000,
                3,
                NonNull::new(data.as_ptr()).unwrap(),
            )
            .unwrap();
        }
        // str r1, [r0]; b 0x1000
        cpu.write_memory(0x1000, &[0x01, 0x60, 0xfd, 0xe7]).unwrap();
        cpu.set_reg(0, 0x3000);
        cpu.set_reg(1, 47);
        let run = || {
            cpu.run_mprofile_batch(
                Run {
                    begin: 0x1001,
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(8),
                },
                &mut |_| Ok(MProfileAction::Execute),
            )
            .unwrap();
            let mut stored = [0; 4];
            cpu.read_memory(0x3000, &mut stored).unwrap();
            assert_eq!(u32::from_le_bytes(stored), 47);
            assert_eq!(cpu.instruction_progress(), Some(8));
        };
        assert!(
            monitors
                .lock()
                .unwrap()
                .begin_write_watch_window()
                .is_empty()
        );
        run();
        assert_eq!(cpu.shared.inline_page(0x3000), data.as_ptr());
        {
            let mut monitors = monitors.lock().unwrap();
            monitors.load(owner, 0xa000, 4);
            assert_eq!(monitors.reservation(owner), None);
            monitors.end_write_watch_window();
            assert_eq!(
                monitors.begin_write_watch_window(),
                BTreeSet::from([0xa000])
            );
            monitors.load(owner, 0xa000, 4);
            assert!(monitors.reservation(owner).is_some());
        }
        // The backing starts on the previous physical page. A store there
        // can install the cached entry used by the following watched store.
        run();
        assert_eq!(cpu.shared.inline_page(0x3000).addr() & 1, 1);
        assert!(monitors.lock().unwrap().reservation(owner).is_some());
        cpu.set_reg(0, 0x3004);
        run();
        assert_eq!(monitors.lock().unwrap().reservation(owner), None);
        monitors.lock().unwrap().end_write_watch_window();
    }

    #[test]
    #[cfg(target_arch = "aarch64")]
    fn mprofile_inline_shared_store_demotes_an_executable_alias_when_translated() {
        let cpu = Core::new(Model::CortexM4).unwrap();
        let monitors = exclusive::Shared::default();
        cpu.enable_parallel_ram(monitors.clone(), true);
        cpu.map_zeroed(0x1000, 0x1000, 7).unwrap();
        let data = Backing::aligned_zeros(0x1000, 0x1000).unwrap();
        for (address, permissions) in [(0x3000, 3), (0x5000, 5)] {
            unsafe {
                cpu.map_physical(
                    address,
                    0xa000,
                    0x1000,
                    permissions,
                    NonNull::new(data.as_ptr()).unwrap(),
                )
                .unwrap();
            }
        }
        // str r1, [r0]; b 0x1000
        cpu.write_memory(0x1000, &[0x01, 0x60, 0xfd, 0xe7]).unwrap();
        let run = |begin| {
            cpu.run_mprofile_batch(
                Run {
                    begin,
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(8),
                },
                &mut |_| Ok(MProfileAction::Execute),
            )
            .unwrap();
            assert_eq!(cpu.instruction_progress(), Some(8));
        };
        monitors.lock().unwrap().begin_write_watch_window();
        cpu.set_reg(0, 0x3000);
        cpu.set_reg(1, 0xe7fe_2001); // movs r0, #1; b .
        run(0x1001);
        assert_eq!(cpu.shared.inline_page(0x3000), data.as_ptr());
        run(0x5001);
        assert_eq!(cpu.reg(0), 1);
        assert!(cpu.shared.inline_page(0x3000).is_null());
        cpu.set_reg(0, 0x3000);
        cpu.set_reg(1, 0xe7fe_2009); // movs r0, #9; b .
        run(0x1001);
        run(0x5001);
        assert_eq!(cpu.reg(0), 9);
        monitors.lock().unwrap().end_write_watch_window();
    }

    #[test]
    #[cfg(target_arch = "aarch64")]
    fn mprofile_native_stores_consult_new_word_watches_in_an_existing_alias() {
        let cpu = Core::new(Model::CortexM4).unwrap();
        let monitors = exclusive::Shared::default();
        cpu.enable_parallel_ram(monitors.clone(), true);
        cpu.map_zeroed(0x1000, 0x1000, 7).unwrap();

        let backing = Backing::aligned_zeros(0x1000, 0x1000).unwrap();
        for (address, permissions) in [(0x3000, 3), (0x5000, 5)] {
            unsafe {
                cpu.map_physical(
                    address,
                    0xa000,
                    0x1000,
                    permissions,
                    NonNull::new(backing.as_ptr()).unwrap(),
                )
                .unwrap();
            }
        }
        // str r1,[r0]; b 0x1000.
        cpu.write_memory(0x1000, &[0x01, 0x60, 0xfd, 0xe7]).unwrap();
        cpu.write_memory(0x3000, &[0xfe, 0xe7]).unwrap(); // b .
        let run = |begin, instructions| {
            cpu.run_mprofile_batch(
                Run {
                    begin,
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(instructions),
                },
                &mut |_| Ok(MProfileAction::Execute),
            )
            .unwrap();
            assert_eq!(cpu.instruction_progress(), Some(instructions as u64));
        };

        monitors.lock().unwrap().begin_write_watch_window();
        run(0x5001, 8);
        cpu.set_reg(0, 0x3100);
        cpu.set_reg(1, 0xe7fe_2201); // movs r2,#1; b .
        run(0x1001, 8);
        let inline = cpu.shared.inline_page(0x3100);
        assert_eq!(inline.addr() & 3, 3);
        assert_eq!(cpu.shared.thumb_ram_store_callbacks.get(), 1);

        run(0x5101, 8); // Adds words to the existing backing-page bitmap.
        assert_eq!(cpu.reg(2), 1);
        // Use the same cached virtual page and store through its writable alias.
        assert_eq!(cpu.shared.inline_page(0x3100), inline);
        cpu.set_reg(1, 0xe7fe_2209);
        run(0x1001, 8);
        run(0x5101, 8);
        assert_eq!(cpu.reg(2), 9);
        monitors.lock().unwrap().end_write_watch_window();
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn mprofile_stores_unwatched_words_inline_while_peers_translate() {
        let cpu = Core::new(Model::CortexM4).unwrap();
        let monitors = exclusive::Shared::default();
        // Peers may register code watches: no sole translator.
        cpu.enable_parallel_ram(monitors.clone(), false);
        cpu.map_zeroed(0x1000, 0x1000, 7).unwrap();

        let backing = Backing::aligned_zeros(0x1000, 0x1000).unwrap();
        for (address, permissions) in [(0x3000, 3), (0x5000, 5)] {
            unsafe {
                cpu.map_physical(
                    address,
                    0xa000,
                    0x1000,
                    permissions,
                    NonNull::new(backing.as_ptr()).unwrap(),
                )
                .unwrap();
            }
        }
        // str r1,[r0]; b 0x1000.
        cpu.write_memory(0x1000, &[0x01, 0x60, 0xfd, 0xe7]).unwrap();
        cpu.write_memory(0x3000, &[0xfe, 0xe7]).unwrap(); // b .
        let run = |begin, instructions| {
            cpu.run_mprofile_batch(
                Run {
                    begin,
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(instructions),
                },
                &mut |_| Ok(MProfileAction::Execute),
            )
            .unwrap();
            assert_eq!(cpu.instruction_progress(), Some(instructions as u64));
        };

        monitors.lock().unwrap().begin_write_watch_window();
        run(0x5001, 8); // Watches the word at backing 0x000.
        cpu.set_reg(0, 0x3100);
        cpu.set_reg(1, 0xe7fe_2201); // movs r2,#1; b .
        run(0x1001, 8);
        // The first store installs the guarded page; the rest stay inline.
        assert_eq!(cpu.shared.inline_page(0x3100).addr() & 3, 3);
        assert_eq!(cpu.shared.thumb_ram_store_callbacks.get(), 1);
        run(0x1001, 8);
        assert_eq!(cpu.shared.thumb_ram_store_callbacks.get(), 1);

        run(0x5101, 8); // Watches the stored word too.
        assert_eq!(cpu.reg(2), 1);
        cpu.set_reg(1, 0xe7fe_2209);
        run(0x1001, 8); // The watched word takes the checked path.
        run(0x5101, 8);
        assert_eq!(cpu.reg(2), 9);

        // A peer watching another word of an already watched page raises no
        // guard; it only sets the word's bit in the live bitmap, which
        // translated stores check before and after storing. Stores to
        // unwatched words stay inline.
        cpu.set_reg(0, 0x3200);
        run(0x1001, 8);
        let settled = cpu.shared.thumb_ram_store_callbacks.get();
        let peer_word = unsafe { backing.as_ptr().add(0x204) };
        let bytes = cpu.shared.load_ram_word(peer_word.cast());
        assert_eq!(cpu.shared.code_tracker.watch_bytes(peer_word, &bytes), None);
        run(0x1001, 8);
        assert_eq!(cpu.shared.thumb_ram_store_callbacks.get(), settled);
        assert_eq!(cpu.shared.inline_page(0x3200).addr() & 3, 3);

        // A store that raced a peer's registration is reported and settles
        // the raised guard.
        cpu.shared.code_watch_guard.store(1, Ordering::SeqCst);
        cpu.shared.observed_store(0x3200, 4);
        assert_eq!(cpu.shared.code_watch_guard.load(Ordering::SeqCst), 0);
        monitors.lock().unwrap().end_write_watch_window();
    }

    #[test]
    fn thumb_revalidation_covers_both_pages_of_an_instruction_and_their_aliases() {
        let ram = Backing::aligned_zeros(0x2000, 0x1000).unwrap();
        let cpu = Core::new(Model::CortexM4).unwrap();
        for base in [0x1000, 0x4000] {
            unsafe { cpu.map_backing(base, 0x2000, 7, NonNull::new(ram.as_ptr()).unwrap()) }
                .unwrap();
        }
        cpu.enable_unreported_writes();
        // movw r0, #1 across a page boundary, then a branch to itself.
        cpu.write_memory(0x1ffe, &[0x40, 0xf2, 1, 0, 0xfe, 0xe7])
            .unwrap();
        let run = |begin, expected| {
            cpu.run_mprofile_batch(
                Run {
                    begin,
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(2),
                },
                &mut |_| Ok(MProfileAction::Execute),
            )
            .unwrap();
            assert_eq!(cpu.instruction_progress(), Some(2));
            assert_eq!(cpu.reg(0), expected);
        };
        run(0x1fff, 1);
        run(0x4fff, 1);

        // A peer backend writes backing directly, without calling note_write.
        unsafe { ram.as_ptr().add(0x1000).write(9) };
        cpu.revalidate_code().unwrap();
        run(0x1fff, 9);
        run(0x4fff, 9);
    }

    #[test]
    fn cached_mark_covers_one_backing_page_until_rearm() {
        let data = Backing::aligned_zeros(8192, 4096).unwrap();
        let tracker = memory::pages::Tracker::new(data.len());
        let pointer = NonNull::new(data.as_ptr()).unwrap();
        let observer = tracker.observer(pointer).unwrap();
        let cpu = Core::new(Model::CortexA7).unwrap();
        unsafe {
            cpu.map_backing(0x1000, data.len(), 3, pointer).unwrap();
            cpu.map_backing(0x4000, data.len(), 3, pointer).unwrap();
            cpu.observe_backings(&[observer]).unwrap();
        }
        tracker.assume_uniform(0);
        cpu.write_memory(0x1000, &[1]).unwrap();
        // An alias can reuse the mark, but a write that extends into the
        // next page must still set the second bit.
        let read_alias = || {
            cpu.shared
                .install_inline_page(0x4000, data.as_ptr(), Access::Read);
            let slot = cpu.shared.inline_page(0x4000);
            assert!(!slot.is_null());
            slot.addr() & 1
        };
        assert_eq!(read_alias(), 0);
        cpu.write_memory(0x4ffe, &[2, 3, 4, 5]).unwrap();
        let saved = unsafe { tracker.capture(data.as_ptr()) };
        assert_eq!(saved.page(0).unwrap()[4094..], [2, 3]);
        assert_eq!(saved.page(1).unwrap()[..2], [4, 5]);
        unsafe { cpu.observe_backings(&[observer]) }.unwrap();
        assert_eq!(read_alias(), 1);
    }

    #[test]
    fn rearmed_backing_tracks_inline_thumb_push() {
        let stack = Backing::aligned_zeros(4096, 4096).unwrap();
        let tracker = memory::pages::Tracker::new(stack.len());
        let pointer = NonNull::new(stack.as_ptr()).unwrap();
        let cpu = Core::new(Model::CortexM4).unwrap();
        cpu.map_zeroed(0x1000, 4096, 7).unwrap();
        unsafe { cpu.map_backing(0x4000, stack.len(), 3, pointer) }.unwrap();
        // LDR r2, [sp] installs a read-only slot before PUSH {r0,r1}.
        cpu.write_memory(0x1000, &[0x00, 0x9a, 0x03, 0xb4, 0xfe, 0xe7])
            .unwrap();
        tracker.assume_uniform(0);
        for value in [19u32, 42] {
            unsafe { cpu.observe_backings(&[tracker.observer(pointer).unwrap()]) }.unwrap();
            cpu.set_reg(0, value);
            cpu.set_reg(1, value + 1);
            cpu.set_reg(13, 0x4100);
            cpu.run_mprofile_batch(
                Run {
                    begin: 0x1001,
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(3),
                },
                &mut |_| Ok(MProfileAction::Execute),
            )
            .unwrap();
            assert_eq!(cpu.reg(13), 0x40f8);
            assert_eq!(cpu.shared.thumb_ram_store_callbacks.get(), 0);
            let saved = unsafe { tracker.capture(stack.as_ptr()) };
            assert_eq!(
                saved.page(0).unwrap()[0xf8..0x100],
                [value, value + 1].map(u32::to_le_bytes).concat()
            );
        }
    }

    #[test]
    fn a_stepped_strex_marks_the_page_even_if_monitor_accounting_fails() {
        let data = Backing::aligned_zeros(4096, 4096).unwrap();
        let tracker = memory::pages::Tracker::new(data.len());
        let pointer = NonNull::new(data.as_ptr()).unwrap();
        let (cpu, monitors, owner, _) = owned_exclusive_core(&[]);
        unsafe { cpu.map_backing(0x8000, data.len(), 3, pointer) }.unwrap();
        tracker.assume_uniform(0);
        unsafe { cpu.observe_backings(&[tracker.observer(pointer).unwrap()]) }.unwrap();

        // Inject a range error in the monitor only. A real mapping rejects
        // this canonical base; the host pointer and offset remain valid.
        let canonical = u64::MAX - 3;
        let mut mappings = cpu.shared.mappings.borrow_mut();
        let Mapping::Backing { canonical_base, .. } = mappings.get_mut(&0x8000).unwrap() else {
            unreachable!()
        };
        *canonical_base = canonical;
        drop(mappings);
        monitors.lock().unwrap().load(owner, canonical, 4);
        cpu.set_reg(2, 0x8000);
        cpu.set_reg(0, 42);
        let context = BoardExclusive { monitors, owner };
        let result = cpu.execute_exclusive_fast(0xe182_4f90, cpu.cpsr(), &context);
        assert!(matches!(result, Err(message) if message == "exclusive write range overflow"));
        let saved = unsafe { tracker.capture(data.as_ptr()) };
        assert_eq!(saved.page(0).unwrap()[..4], 42u32.to_le_bytes());
    }

    #[test]
    fn rearmed_backing_keeps_exclusives_in_the_native_batch() {
        for local in [false, true] {
            let data = Backing::aligned_zeros(4096, 4096).unwrap();
            let tracker = memory::pages::Tracker::new(data.len());
            let pointer = NonNull::new(data.as_ptr()).unwrap();
            let (cpu, monitors, _, _) = owned_exclusive_core(&[
                0xe192_0f9f, // ldrex r0, [r2]
                0xe280_0001, // add r0, r0, #1
                0xe182_4f90, // strex r4, r0, [r2]
                armv7a::CLREX,
                0xeaff_fffe, // b .
            ]);
            unsafe { cpu.map_backing(0x8000, data.len(), 3, pointer) }.unwrap();
            if local {
                cpu.enable_parallel_ram(monitors.clone(), true);
                let mut monitors = monitors.lock().unwrap();
                monitors.set_value_checked(true);
                monitors.begin_write_watch_window();
            }
            cpu.set_reg(2, 0x8000);
            tracker.assume_uniform(0);
            for value in [1u32, 2] {
                unsafe { cpu.observe_backings(&[tracker.observer(pointer).unwrap()]) }.unwrap();
                let attempts = cpu.shared.native_attempts.get();
                cpu.set_loop_window(true).unwrap();
                cpu.run(Run {
                    begin: 0x1000,
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(8),
                })
                .unwrap();
                assert_eq!(cpu.instruction_progress(), Some(8));
                assert_eq!(cpu.reg(4), 0);
                // A replay can produce the same bytes but needs another JIT entry.
                assert_eq!(cpu.shared.native_attempts.get() - attempts, 1);
                let saved = unsafe { tracker.capture(data.as_ptr()) };
                assert_eq!(saved.page(0).unwrap()[..4], value.to_le_bytes());
            }
            if local {
                monitors.lock().unwrap().end_write_watch_window();
            }
        }
    }

    #[test]
    fn rearmed_backing_tracks_the_first_store_even_after_an_inline_read() {
        let backing = Backing::aligned_zeros(8192, 4096).unwrap();
        let tracker = memory::pages::Tracker::new(backing.len());
        let cpu = Core::new(Model::CortexA7).unwrap();
        let pointer = NonNull::new(backing.as_ptr()).unwrap();
        unsafe { cpu.map_backing(0x1000, backing.len(), 7, pointer) }.unwrap();
        assert_eq!(cpu.checkpoint_backings().unwrap(), [(pointer, 8192)]);
        for (offset, word) in [
            0xe591_2000u32, // ldr r2, [r1]
            0xe581_0000,    // str r0, [r1]
            0xe581_0004,    // str r0, [r1, #4]
        ]
        .into_iter()
        .enumerate()
        {
            cpu.write_memory(0x1000 + offset as u64 * 4, &word.to_le_bytes())
                .unwrap();
        }
        let observer = tracker.observer(pointer).unwrap();
        let mut previous = 0u32;
        for value in [17u32, 42] {
            let before = unsafe { tracker.capture(backing.as_ptr()) };
            unsafe { cpu.observe_backings(&[observer]) }.unwrap();
            cpu.write_register(arm::CORE[0], &value.to_le_bytes())
                .unwrap();
            cpu.write_register(arm::CORE[1], &0x2000u32.to_le_bytes())
                .unwrap();
            cpu.set_loop_window(true).unwrap();
            cpu.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(3),
            })
            .unwrap();
            let after = unsafe { tracker.capture(backing.as_ptr()) };
            assert_eq!(before.page(1).unwrap()[..4], previous.to_le_bytes());
            assert_eq!(after.page(1).unwrap()[..4], value.to_le_bytes());
            assert_eq!(after.page(1).unwrap()[4..8], value.to_le_bytes());
            assert_eq!(before.shared_pages(&after), 1);
            previous = value;
        }
    }

    #[test]
    fn transfers_inside_a_cached_page_skip_the_span_guard() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 0x3000, 7).unwrap();
        let code: [u32; 2] = [
            0xe888_001c, // stmia r8, {r2, r3, r4}
            0xe289_9001, // add r9, r9, #1
        ];
        cpu.write_memory(0x1000, &code.map(u32::to_le_bytes).concat())
            .unwrap();
        // The first store ends on the page boundary and caches its page. The
        // repeat stays inside it; the last one crosses into the next page.
        for (round, (base, calls)) in [(0x2ff4u32, 1), (0x2ff4, 1), (0x2ff8, 2), (0x2ff4, 3)]
            .into_iter()
            .enumerate()
        {
            let values = [0x11u32, 0x22, 0x33].map(|v| v + round as u32);
            for (register, value) in (2..5).zip(values) {
                cpu.write_register(arm::CORE[register], &value.to_le_bytes())
                    .unwrap();
            }
            cpu.write_register(arm::CORE[8], &base.to_le_bytes())
                .unwrap();
            cpu.set_loop_window(true).unwrap();
            cpu.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(code.len()),
            })
            .unwrap();
            assert_eq!(cpu.instruction_progress(), Some(code.len() as u64));
            let mut stored = [0; 12];
            cpu.read_memory(u64::from(base), &mut stored).unwrap();
            assert_eq!(stored.as_slice(), values.map(u32::to_le_bytes).concat());
            assert_eq!(cpu.shared.guarded_transfer_calls.get(), calls);
            assert_eq!(cpu.shared.inline_page(0x2000).is_null(), round == 2);
        }
    }

    #[test]
    fn batched_word_transfers_use_the_current_checked_page() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 0x4000, 7).unwrap();
        let code: [u32; 4] = [
            0xe898_00e0, // ldmia r8, {r5, r6, r7}
            0xe8a8_001c, // stmia r8!, {r2, r3, r4}
            0xe938_00e0, // ldmdb r8!, {r5, r6, r7}
            0xe289_9001, // add r9, r9, #1
        ];
        cpu.write_memory(0x1000, &code.map(u32::to_le_bytes).concat())
            .unwrap();
        for (round, base) in [0x2100u32, 0x2100, 0x2ff8, 0x4100, 0x4100, 0x1100, 0x1100]
            .into_iter()
            .enumerate()
        {
            let values = [0x11u32, 0x22, 0x33].map(|v| v + round as u32);
            for (register, value) in (2..5).zip(values) {
                cpu.write_register(arm::CORE[register], &value.to_le_bytes())
                    .unwrap();
            }
            cpu.write_register(arm::CORE[8], &base.to_le_bytes())
                .unwrap();
            cpu.set_loop_window(true).unwrap();
            cpu.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(code.len()),
            })
            .unwrap();

            let register = |index| {
                let mut value = [0; 4];
                cpu.read_register(arm::CORE[index], &mut value).unwrap();
                u32::from_le_bytes(value)
            };
            assert_eq!([register(5), register(6), register(7)], values);
            assert_eq!(register(8), base);
            assert_eq!(register(9), round as u32 + 1);
            assert_eq!(cpu.instruction_progress(), Some(code.len() as u64));
            let mut stored = [0; 12];
            cpu.read_memory(u64::from(base), &mut stored).unwrap();
            assert_eq!(stored.as_slice(), values.map(u32::to_le_bytes).concat());
        }
    }

    #[test]
    fn plain_words_reach_no_host_handler() {
        // Every A32 word of one condition: the decoders look at the
        // condition only to tell 0b1111 apart, which is never plain.
        let failures = std::sync::Mutex::new(Vec::new());
        let plain = std::sync::atomic::AtomicU64::new(0);
        std::thread::scope(|scope| {
            for part in 0..8u32 {
                let (failures, plain) = (&failures, &plain);
                scope.spawn(move || {
                    let mut count = 0;
                    for body in (part << 25)..((part + 1) << 25) {
                        for condition in [0xe, 0x0] {
                            let word = condition << 28 | body;
                            if plain_step_word(word) {
                                count += 1;
                                if !plain_word_reaches_no_decoder(word) {
                                    failures.lock().unwrap().push(word);
                                    return;
                                }
                            }
                        }
                        assert!(!plain_step_word(0xf000_0000 | body));
                    }
                    plain.fetch_add(count, Ordering::Relaxed);
                });
            }
        });
        let failures = failures.into_inner().unwrap();
        assert!(
            failures.is_empty(),
            "plain words with a host decoder: {failures:#010x?}"
        );
        // The fast path is worth nothing if it admits little: most of the
        // encoding space outside the coprocessors is plain.
        assert!(plain.into_inner() > 2 * (1 << 27));
    }

    /// Twelve instructions that touch registers, flags, the stack and the
    /// PC, and return to 0x1100.
    const STRAIGHT_LINE: [u32; 12] = [
        0xe3a0_0005, // mov r0, #5
        0xe280_1003, // add r1, r0, #3
        0xe150_0001, // cmp r0, r1
        0x0a00_0000, // beq +0 (not taken)
        0xe3a0_2001, // mov r2, #1
        0xe081_3000, // add r3, r1, r0
        0xe58d_3000, // str r3, [sp]
        0xe59d_4000, // ldr r4, [sp]
        0xe92d_0018, // push {r3, r4}
        0xe8bd_0060, // pop {r5, r6}
        0xe1a0_7084, // lsl r7, r4, #1
        0xe12f_ff1e, // bx lr
    ];

    type StraightLineState = (Vec<u32>, u32, [u8; 16]);

    /// Run [`STRAIGHT_LINE`] in runs of `budget` instructions and give the
    /// registers, CPSR and stack after each run, by instructions executed.
    fn straight_line(cpu: &Core, budget: usize) -> Vec<(usize, StraightLineState)> {
        cpu.map_zeroed(0x1000, 0x2000, 7).unwrap();
        for (index, word) in STRAIGHT_LINE.iter().enumerate() {
            cpu.write_memory(0x1000 + index as u64 * 4, &word.to_le_bytes())
                .unwrap();
        }
        cpu.set_reg(13, 0x2800);
        cpu.set_reg(14, 0x1100);
        let mut states = Vec::new();
        let (mut begin, mut done) = (0x1000, 0);
        while done < STRAIGHT_LINE.len() {
            let instructions = budget.min(STRAIGHT_LINE.len() - done);
            cpu.set_loop_window(true).unwrap();
            cpu.run(Run {
                begin,
                until: None,
                watchdog_us: 0,
                instructions: Some(instructions),
            })
            .unwrap();
            assert_eq!(cpu.instruction_progress(), Some(instructions as u64));
            assert!(!cpu.shared.single_blocks.get());
            done += instructions;
            let registers: Vec<u32> = (0..16).map(|r| cpu.reg(r)).collect();
            begin = u64::from(registers[15]);
            let mut stack = [0; 16];
            cpu.read_memory(0x27f8, &mut stack).unwrap();
            states.push((done, (registers, cpu.cpsr(), stack)));
        }
        states
    }

    #[test]
    fn a_plain_step_matches_the_full_step_path() {
        // One instruction a run: each is stepped, once past the host's
        // handlers and once through all of them.
        let plain = Core::new(Model::CortexA7).unwrap();
        let full = Core::new(Model::CortexA7).unwrap();
        full.shared.full_steps_only.set(true);
        let stepped = straight_line(&plain, 1);
        assert_eq!(stepped, straight_line(&full, 1));
        assert_eq!(plain.shared.plain_steps.get(), 12);
        assert_eq!(full.shared.plain_steps.get(), 0);
        let (registers, _, _) = &stepped.last().unwrap().1;
        assert_eq!(
            (registers[15], registers[7], registers[6]),
            (0x1100, 26, 13)
        );
    }

    #[test]
    fn a_budget_tail_in_single_blocks_matches_stepping() {
        // The reference steps every instruction through every handler.
        let reference = Core::new(Model::CortexA7).unwrap();
        reference.shared.full_steps_only.set(true);
        let reference = straight_line(&reference, 1);
        for budget in [2, 3, 4, 5, 7, 11, 12] {
            let cpu = Core::new(Model::CortexA7).unwrap();
            for (done, state) in straight_line(&cpu, budget) {
                assert_eq!(state, reference[done - 1].1, "budget {budget} at {done}");
            }
            // The ordinary blocks hold three, one, four, one and three of
            // the instructions. These budgets end inside one with two or
            // more instructions to go; all twelve end on a boundary.
            let tails = cpu.shared.single_block_tails.get();
            match budget {
                2 | 3 | 7 | 11 => assert_ne!(tails, 0, "budget {budget}"),
                12 => assert_eq!(tails, 0),
                _ => {}
            }
        }
    }

    #[test]
    fn test_dynarmic_execution() {
        let core = Core::new(Model::CortexA7).expect("create dynarmic core");
        let mut ram = vec![0u8; 0x10000];
        let ptr = NonNull::new(ram.as_mut_ptr()).unwrap();
        unsafe {
            core.map_backing(0x40000000, 0x10000, 7, ptr)
                .expect("map backing");
        }

        // ARM32 code:
        // mov r0, #42       (0xe3a0002a)
        // add r0, r0, #8    (0xe2800008)
        // wfi               (0xe320f003)
        let code: [u32; 3] = [0xe3a0002a, 0xe2800008, 0xe320f003];
        let mut code_bytes = Vec::new();
        for &w in &code {
            code_bytes.extend_from_slice(&w.to_le_bytes());
        }
        core.write_memory(0x40000000, &code_bytes)
            .expect("write code");

        let exit = core
            .run(Run {
                begin: 0x40000000,
                until: None,
                watchdog_us: 0,
                instructions: Some(10),
            })
            .expect("run");

        match exit {
            Exit::Hint(Hint::WaitForInterrupt) | Exit::Stopped => {}
            other => panic!("unexpected exit: {other:?}"),
        }

        let mut out = [0u8; 4];
        core.read_register(Register::Arm32(arm::Register::R(0)), &mut out)
            .expect("read r0");
        let r0 = u32::from_le_bytes(out);
        assert_eq!(r0, 50, "r0 should be 42 + 8 = 50");
    }

    #[test]
    fn a_translation_fault_enters_the_data_abort_vector() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0, 0x8000, 7).unwrap();
        // A first-level section maps VA 0–1 MiB to the same physical region.
        cpu.write_memory(0x4000, &(0x0000_0c02u32).to_le_bytes())
            .unwrap();
        cpu.write_memory(0x1000, &0xe591_0000u32.to_le_bytes())
            .unwrap(); // ldr r0, [r1]
        cpu.write_register(arm::CORE[1], &0x0200_0000u32.to_le_bytes())
            .unwrap();
        let cp = |crn| arm::Coprocessor {
            cp: 15,
            crn,
            crm: 0,
            opc1: 0,
            opc2: 0,
            secure: 0,
            wide: false,
        };
        cpu.coprocessor(cp(2), Some(0x4000)).unwrap();
        cpu.coprocessor(cp(3), Some(1)).unwrap();
        cpu.coprocessor(cp(1), Some(0x0080_0001)).unwrap();
        let entries_before = cpu.exception_entries().unwrap();
        assert!(matches!(
            cpu.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(1)
            })
            .unwrap(),
            Exit::Stopped
        ));
        assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 15) }, 0x10);
        assert_eq!(cpu.spsr().unwrap(), 0x4000_01d3);
        assert_eq!(cpu.coprocessor(cp(5), None).unwrap(), 5);
        assert_eq!(cpu.coprocessor(cp(6), None).unwrap(), 0x0200_0000);
        let entries_after = cpu.exception_entries().unwrap();
        assert_eq!(entries_after.data_abort, entries_before.data_abort + 1);
        assert_eq!(entries_after.prefetch_abort, entries_before.prefetch_abort);
        assert_eq!(cpu.exception_entries().unwrap(), entries_after);
    }

    /// A Cortex-A7 in Supervisor mode with VA 0-1 MiB mapped for it alone,
    /// VA 1-2 MiB mapped with no access, and nothing else; `code` is at 0x1000.
    fn one_mapped_section(code: &[u32]) -> Core {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0, 0x8000, 7).unwrap();
        cpu.write_memory(0x4000, &0x0000_0c02u32.to_le_bytes())
            .unwrap();
        cpu.write_memory(0x4004, &0x0000_0002u32.to_le_bytes())
            .unwrap();
        let bytes: Vec<u8> = code.iter().flat_map(|word| word.to_le_bytes()).collect();
        cpu.write_memory(0x1000, &bytes).unwrap();
        for (crn, value) in [(2, 0x4000), (3, 1), (1, 0x0080_0001)] {
            cpu.coprocessor(fault_register(crn), Some(value)).unwrap();
        }
        cpu
    }

    fn fault_register(crn: u32) -> arm::Coprocessor {
        arm::Coprocessor {
            cp: 15,
            crn,
            crm: 0,
            opc1: 0,
            opc2: 0,
            secure: 0,
            wide: false,
        }
    }

    const CACHE_BY_ADDRESS: [u32; 4] = [
        0xee07_1f36, // mcr p15, 0, r1, c7, c6, 1 (DCIMVAC)
        0xee07_1f3a, // mcr p15, 0, r1, c7, c10, 1 (DCCMVAC)
        0xee07_1f3b, // mcr p15, 0, r1, c7, c11, 1 (DCCMVAU)
        0xee07_1f3e, // mcr p15, 0, r1, c7, c14, 1 (DCCIMVAC)
    ];

    #[test]
    fn cache_maintenance_of_an_unmapped_address_enters_the_data_abort_vector() {
        for operation in CACHE_BY_ADDRESS {
            // Alone in its run (stepped), and inside a batch.
            for (begin, instructions) in [(0x1004, 1), (0x1000, 64)] {
                let cpu = one_mapped_section(&[
                    0xe283_3001, // add r3, r3, #1
                    operation,
                    0xe282_2001, // add r2, r2, #1
                ]);
                cpu.set_reg(1, 0x8000_0040);
                cpu.set_reg(14, 0x1234);
                let run = Run {
                    begin,
                    until: Some(0x10),
                    watchdog_us: 0,
                    instructions: Some(instructions),
                };
                assert!(matches!(cpu.run(run).unwrap(), Exit::Stopped));
                assert_eq!(cpu.reg(15), 0x10, "{operation:#010x}");
                assert_eq!(cpu.reg(14), 0x1004 + 8);
                assert_eq!(cpu.reg(2), 0, "the next instruction ran");
                let status = 5 | 1 << 11 | armv7a::FAULT_CACHE_MAINTENANCE;
                assert_eq!(
                    cpu.coprocessor(fault_register(5), None).unwrap(),
                    u64::from(status)
                );
                assert_eq!(
                    cpu.coprocessor(fault_register(6), None).unwrap(),
                    0x8000_0040
                );
                assert_eq!(cpu.exception_entries().unwrap().data_abort, 1);
                assert_eq!(
                    cpu.last_abort(),
                    Some(armv7a::AbortRecord {
                        pc: 0x1004,
                        lr: 0x1234,
                        address: 0x8000_0040,
                        status,
                        fetch: false,
                    })
                );
            }
        }
    }

    #[test]
    fn cache_maintenance_completes_where_the_address_translates() {
        for operation in CACHE_BY_ADDRESS {
            // Mapped; mapped without access, a permission matter only; and
            // unmapped under a failed condition (EQ with Z clear).
            for (word, address, cpsr) in [
                (operation, 0x2000, 0x1d3),
                (operation, 0x0010_0000, 0x1d3),
                (operation & 0x0fff_ffff, 0x8000_0000, 0x1d3),
            ] {
                let cpu = one_mapped_section(&[word, 0xe282_2001]); // add r2, r2, #1
                cpu.write_register(arm::CPSR, &u32::to_le_bytes(cpsr))
                    .unwrap();
                cpu.set_reg(1, address);
                cpu.run(Run {
                    begin: 0x1000,
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(2),
                })
                .unwrap();
                assert_eq!((cpu.reg(15), cpu.reg(2)), (0x1008, 1), "{word:#010x}");
                assert_eq!(cpu.exception_entries().unwrap().data_abort, 0);
                assert_eq!(cpu.last_abort(), None);
            }
        }
    }

    #[test]
    fn an_instruction_fetch_translation_fault_counts_once() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0, 0x8000, 7).unwrap();
        // Leave the first-level section descriptor for 0x0200_0000 absent.
        cpu.write_memory(0x4000, &(0x0000_0c02u32).to_le_bytes())
            .unwrap();
        let cp = |crn, opc2| arm::Coprocessor {
            cp: 15,
            crn,
            crm: 0,
            opc1: 0,
            opc2,
            secure: 0,
            wide: false,
        };
        cpu.coprocessor(cp(2, 0), Some(0x4000)).unwrap();
        cpu.coprocessor(cp(3, 0), Some(1)).unwrap();
        cpu.coprocessor(cp(1, 0), Some(0x0080_0001)).unwrap();
        let entries_before = cpu.exception_entries().unwrap();

        assert!(matches!(
            cpu.run(Run {
                begin: 0x0200_0000,
                until: None,
                watchdog_us: 0,
                instructions: Some(1),
            })
            .unwrap(),
            Exit::Stopped
        ));

        assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 15) }, 0x0c);
        assert_eq!(cpu.spsr().unwrap(), 0x4000_01d3);
        assert_eq!(cpu.coprocessor(cp(5, 1), None).unwrap(), 5);
        assert_eq!(cpu.coprocessor(cp(6, 2), None).unwrap(), 0x0200_0000);
        let entries_after = cpu.exception_entries().unwrap();
        assert_eq!(
            entries_after.prefetch_abort,
            entries_before.prefetch_abort + 1
        );
        assert_eq!(entries_after.data_abort, entries_before.data_abort);
        assert_eq!(cpu.exception_entries().unwrap(), entries_after);
    }

    #[test]
    fn an_unaligned_load_reads_both_translated_pages() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0, 0x8000, 7).unwrap();
        cpu.write_memory(0x4000, &0x6001u32.to_le_bytes()).unwrap(); // coarse table
        for (index, physical) in [(1, 0x1000u32), (2, 0x2000), (3, 0x5000)] {
            cpu.write_memory(0x6000 + index * 4, &(physical | 0x32).to_le_bytes())
                .unwrap();
        }
        cpu.write_memory(0x1000, &0xe591_0000u32.to_le_bytes())
            .unwrap(); // ldr r0, [r1]
        cpu.write_memory(0x2ffe, &[0x12, 0x34]).unwrap();
        cpu.write_memory(0x5000, &[0x56, 0x78]).unwrap();
        cpu.write_register(arm::CORE[1], &0x2ffeu32.to_le_bytes())
            .unwrap();
        let cp = |crn| arm::Coprocessor {
            cp: 15,
            crn,
            crm: 0,
            opc1: 0,
            opc2: 0,
            secure: 0,
            wide: false,
        };
        cpu.coprocessor(cp(2), Some(0x4000)).unwrap();
        cpu.coprocessor(cp(3), Some(1)).unwrap();
        cpu.coprocessor(cp(1), Some(0x0080_0001)).unwrap();
        cpu.run(Run {
            begin: 0x1000,
            until: None,
            watchdog_us: 0,
            instructions: Some(1),
        })
        .unwrap();
        assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 0) }, 0x7856_3412);
    }

    #[test]
    fn a_store_across_a_page_boundary_changes_only_its_own_bytes() {
        // str r0, [r1] and strh r0, [r1], each with its last byte or bytes on the next page.
        for (instruction, start, size) in [
            (0xe581_0000u32, 0x2ffdu32, 4usize),
            (0xe581_0000, 0x2ffe, 4),
            (0xe581_0000, 0x2fff, 4),
            (0xe1c1_00b0, 0x2fff, 2),
        ] {
            let cpu = Core::new(Model::CortexA7).unwrap();
            cpu.map_zeroed(0, 0x8000, 7).unwrap();
            cpu.write_memory(0x1000, &instruction.to_le_bytes())
                .unwrap();
            cpu.write_memory(0x2ff0, &[0xa5; 0x20]).unwrap();
            cpu.write_register(arm::CORE[0], &0x4433_2211u32.to_le_bytes())
                .unwrap();
            cpu.write_register(arm::CORE[1], &start.to_le_bytes())
                .unwrap();
            cpu.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(1),
            })
            .unwrap();
            let mut expected = [0xa5; 0x20];
            let at = (start - 0x2ff0) as usize;
            expected[at..at + size].copy_from_slice(&[0x11, 0x22, 0x33, 0x44][..size]);
            let mut actual = [0; 0x20];
            cpu.read_memory(0x2ff0, &mut actual).unwrap();
            assert_eq!(actual, expected, "{size} bytes at {start:#x}");
        }
    }

    #[test]
    fn a7_supersection_maps_40_bit_physical_ram_above_4gib() {
        const HIGH_PA: u64 = 0x1_6b00_0000;
        const HIGH_VA: u32 = 0xe700_0000;

        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0, 0x8000, 7).unwrap();
        cpu.map_zeroed(HIGH_PA, 0x4000, 7).unwrap();

        // Identity-map VA 0..1 MiB via section entry 0 (AP=11, domain 0).
        cpu.write_memory(0x4000, &(0x0000_0c02u32).to_le_bytes())
            .unwrap();
        // Map VA 0xe700_0000..0xe800_0000 via 16 MiB supersection -> PA 0x1_6b00_0000
        // (PA[31:24]=0x6b, PA[35:32]=1 in bits 23:20, supersection bit 18, AP=11).
        let supersection = 0x6b00_0000u32 | (1 << 20) | (1 << 18) | (3 << 10) | 2;
        for index in 0..16u64 {
            let entry_addr = 0x4000 + ((u64::from(HIGH_VA >> 20) + index) * 4);
            cpu.write_memory(entry_addr, &supersection.to_le_bytes())
                .unwrap();
        }

        // STR r2, [r1]; LDR r0, [r1]
        let code: [u32; 2] = [0xe581_2000, 0xe591_0000];
        let code_bytes: Vec<u8> = code.iter().flat_map(|w| w.to_le_bytes()).collect();
        cpu.write_memory(0x1000, &code_bytes).unwrap();
        cpu.write_register(arm::CORE[1], &(HIGH_VA + 0x120).to_le_bytes())
            .unwrap();
        cpu.write_register(arm::CORE[2], &0xcafe_babeu32.to_le_bytes())
            .unwrap();

        let cp = |crn| arm::Coprocessor {
            cp: 15,
            crn,
            crm: 0,
            opc1: 0,
            opc2: 0,
            secure: 0,
            wide: false,
        };
        cpu.coprocessor(cp(2), Some(0x4000)).unwrap();
        cpu.coprocessor(cp(3), Some(1)).unwrap();
        cpu.coprocessor(cp(1), Some(0x0080_0001)).unwrap();

        assert_eq!(
            cpu.translate(u64::from(HIGH_VA + 0x120), Access::Write)
                .unwrap(),
            HIGH_PA + 0x120
        );

        cpu.run(Run {
            begin: 0x1000,
            until: None,
            watchdog_us: 0,
            instructions: Some(2),
        })
        .unwrap();

        assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 0) }, 0xcafe_babe);
        let mut stored = [0u8; 4];
        cpu.read_memory(HIGH_PA + 0x120, &mut stored).unwrap();
        assert_eq!(u32::from_le_bytes(stored), 0xcafe_babe);

        // 32-bit targets still refuse mappings above 4 GiB.
        for model in [Model::CortexM4, Model::CortexR5F] {
            let core32 = Core::new(model).unwrap();
            assert!(core32.map_zeroed(HIGH_PA, 0x4000, 7).is_err());
        }
    }
    #[test]
    fn new_peer_code_watch_keeps_unrelated_inline_pages() {
        let backing = Backing::aligned_zeros(8192, 4096).unwrap();
        let first = backing.as_ptr();
        let second = unsafe { first.add(4096) };
        let visibility = CodeTracker::default();
        let reader = Core::new_with_code_tracker(Model::CortexA7, visibility.clone()).unwrap();
        let writer = Core::new_with_code_tracker(Model::CortexA7, visibility).unwrap();
        unsafe {
            writer
                .map_backing(0x3000, 8192, 7, NonNull::new(first).unwrap())
                .unwrap();
        }
        writer
            .shared
            .install_inline_page(0x3000, first, Access::Write);
        writer
            .shared
            .install_inline_page(0x4000, second, Access::Write);
        assert_eq!(writer.shared.inline_page(0x3000), first);
        assert_eq!(writer.shared.inline_page(0x4000), second);

        let stores = writer.shared.store_pages.get();
        assert_eq!(stores.is_null(), cfg!(target_arch = "aarch64"));
        if !stores.is_null() {
            assert_eq!(unsafe { stores.add(3).read() }, first.wrapping_sub(0x3000));
        }
        reader.shared.watch_code_backing(first);
        writer.shared.before_run(true, true);
        if !stores.is_null() {
            assert!(unsafe { stores.add(3).read() }.is_null());
            assert_eq!(unsafe { stores.add(4).read() }, second.wrapping_sub(0x4000));
        }
        assert_eq!(writer.shared.inline_page(0x4000), second);
        assert_eq!(
            writer.shared.inline_page(0x3000),
            first.map_addr(|addr| addr | 1)
        );
    }

    #[test]
    fn peer_alias_write_is_visible_after_translation() {
        for allow_native in [false, true] {
            let backing = Backing::aligned_zeros(4096, 4096).unwrap();
            let ptr = NonNull::new(backing.as_ptr()).unwrap();
            let tracker = CodeTracker::default();
            let reader = Core::new_with_code_tracker(Model::CortexA7, tracker.clone()).unwrap();
            let writer = Core::new_with_code_tracker(Model::CortexA7, tracker).unwrap();
            unsafe {
                reader.map_backing(0x1000, 4096, 7, ptr).unwrap();
                reader.map_backing(0x2000, 4096, 7, ptr).unwrap();
                writer.map_backing(0x3000, 4096, 7, ptr).unwrap();
            }
            reader
                .write_memory(0x1000, &0xe280_0001u32.to_le_bytes())
                .unwrap(); // add r0, r0, #1
            reader
                .write_memory(0x1004, &0xeaff_fffdu32.to_le_bytes())
                .unwrap(); // b 0x1000
            writer.map_zeroed(0x8000, 4096, 7).unwrap();
            writer
                .write_memory(0x8000, &0xe581_0000u32.to_le_bytes())
                .unwrap(); // str r0, [r1]
            writer
                .write_register(arm::CORE[0], &0xe280_0002u32.to_le_bytes())
                .unwrap();
            writer
                .write_register(arm::CORE[1], &0x3000u32.to_le_bytes())
                .unwrap();
            for (cpu, begin, count, window) in [
                (&reader, 0x1000, 40, allow_native),
                (&reader, 0x2000, 40, allow_native),
                (&writer, 0x8000, 1, false),
                (&reader, 0x1000, 40, allow_native),
                (&reader, 0x2000, 40, allow_native),
            ] {
                cpu.set_loop_window(window).unwrap();
                cpu.run(Run {
                    begin,
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(count),
                })
                .unwrap();
            }
            let mut bytes = [0; 4];
            reader.read_register(arm::CORE[0], &mut bytes).unwrap();
            assert_eq!(u32::from_le_bytes(bytes), 120, "native={allow_native}");

            // A device writes the backing directly and reports its physical
            // address, while both cached translations used other addresses.
            unsafe {
                ptr.cast::<[u8; 4]>()
                    .as_ptr()
                    .write(0xe280_0003u32.to_le_bytes());
                reader.backing_written(0x3000, ptr, 4).unwrap();
            }
            for begin in [0x1000, 0x2000] {
                reader.set_loop_window(allow_native).unwrap();
                reader
                    .run(Run {
                        begin,
                        until: None,
                        watchdog_us: 0,
                        instructions: Some(40),
                    })
                    .unwrap();
            }
            reader.read_register(arm::CORE[0], &mut bytes).unwrap();
            assert_eq!(u32::from_le_bytes(bytes), 240, "native={allow_native}");
        }
    }
    #[test]
    fn indirect_dispatch_refetches_code_written_through_a_peer_alias() {
        let backing = Backing::aligned_zeros(4096, 4096).unwrap();
        let ptr = NonNull::new(backing.as_ptr()).unwrap();
        let tracker = CodeTracker::default();
        let reader = Core::new_with_code_tracker(Model::CortexA7, tracker.clone()).unwrap();
        let writer = Core::new_with_code_tracker(Model::CortexA7, tracker).unwrap();
        unsafe {
            reader.map_backing(0x1000, 4096, 7, ptr).unwrap();
            writer.map_backing(0x3000, 4096, 7, ptr).unwrap();
        }
        reader
            .write_memory(0x1000, &0xe12f_ff11u32.to_le_bytes())
            .unwrap(); // bx r1
        reader
            .write_memory(0x1040, &0xe280_0001u32.to_le_bytes())
            .unwrap(); // add r0, r0, #1
        reader
            .write_memory(0x1044, &0xe12f_ff12u32.to_le_bytes())
            .unwrap(); // bx r2
        reader
            .write_register(arm::CORE[1], &0x1040u32.to_le_bytes())
            .unwrap();
        reader
            .write_register(arm::CORE[2], &0x1000u32.to_le_bytes())
            .unwrap();
        let run = || {
            reader.set_loop_window(true).unwrap();
            reader
                .run(Run {
                    begin: 0x1000,
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(60),
                })
                .unwrap();
            assert_eq!(reader.instruction_progress(), Some(60));
            unsafe { ffi::dynarmic_get_reg(reader.inst, 0) }
        };
        assert_eq!(run(), 20);
        writer
            .write_memory(0x3040, &0xe280_0002u32.to_le_bytes())
            .unwrap();
        assert_eq!(run(), 60);
        reader
            .write_memory(0x1040, &0xe280_0003u32.to_le_bytes())
            .unwrap();
        assert_eq!(run(), 120);
    }

    #[test]
    fn repeated_projected_read_observes_a_descriptor_written_in_the_same_run() {
        struct Port {
            value: u64,
            reads: Cell<u64>,
            repeats: Cell<u64>,
        }
        unsafe fn read(
            offset: u64,
            size: u32,
            _: u64,
            data: *mut c_void,
        ) -> Option<ProjectedDeviceRead> {
            assert_eq!((offset, size), (0, 4));
            let port = unsafe { &*data.cast::<Port>() };
            port.reads.set(port.reads.get() + 1);
            Some(ProjectedDeviceRead {
                value: port.value,
                window: Some(ProjectedDeviceWindow {
                    before: 100,
                    countdown_expiry: None,
                    source: 0,
                    account,
                    generation: None,
                }),
            })
        }
        unsafe fn account(_: usize, count: u64, data: *mut c_void) {
            let port = unsafe { &*data.cast::<Port>() };
            port.repeats.set(port.repeats.get() + count);
        }
        unsafe fn ordinary_read(_: u64, _: u32, _: *mut c_void) -> u64 {
            panic!("expected a projected read");
        }
        unsafe fn write(_: u64, _: u32, _: u64, _: *mut c_void) {
            panic!("the port is read only");
        }
        let left = Port {
            value: 19,
            reads: Cell::new(0),
            repeats: Cell::new(0),
        };
        let right = Port {
            value: 47,
            reads: Cell::new(0),
            repeats: Cell::new(0),
        };
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0, 0x8000, 7).unwrap();
        for (physical, port) in [(0x101000, &left), (0x201000, &right)] {
            unsafe {
                cpu.map_mmio_projected(
                    physical,
                    4096,
                    Mmio {
                        read: ordinary_read,
                        write,
                        data: (port as *const Port).cast_mut().cast(),
                    },
                    Vec::new(),
                    read,
                )
                .unwrap();
            }
        }
        cpu.write_memory(0x4000, &0x0000_0c02u32.to_le_bytes())
            .unwrap();
        cpu.write_memory(0x4004, &0x0010_0c02u32.to_le_bytes())
            .unwrap();
        let code = [
            0xe591_0000u32,
            0xe591_2000, // two reads of the first port
            0xe584_3000, // update the descriptor for the data page
            0xe591_5000,
            0xe591_6000, // the same address now selects the second port
            0xeaff_fffe,
        ];
        for (index, word) in code.into_iter().enumerate() {
            cpu.write_memory(0x1000 + index as u64 * 4, &word.to_le_bytes())
                .unwrap();
        }
        for (register, value) in [(1, 0x101000u32), (3, 0x0020_0c02), (4, 0x4004)] {
            cpu.write_register(arm::CORE[register], &value.to_le_bytes())
                .unwrap();
        }
        let cp = |crn| arm::Coprocessor {
            cp: 15,
            crn,
            crm: 0,
            opc1: 0,
            opc2: 0,
            secure: 0,
            wide: false,
        };
        cpu.coprocessor(cp(2), Some(0x4000)).unwrap();
        cpu.coprocessor(cp(3), Some(1)).unwrap();
        cpu.coprocessor(cp(1), Some(0x0080_0001)).unwrap();
        cpu.set_device_read_anchor(Some(DeviceReadAnchor {
            entries: 0,
            clock: Clock {
                now: 0,
                phase: 0,
                ratio: timeline::Ratio::new(1, 1).unwrap(),
            },
        }));
        cpu.set_loop_window(true).unwrap();
        cpu.run(Run {
            begin: 0x1000,
            until: None,
            watchdog_us: 0,
            instructions: Some(6),
        })
        .unwrap();
        let values = [0, 2, 5, 6].map(|r| unsafe { ffi::dynarmic_get_reg(cpu.inst, r) });
        assert_eq!(values, [19, 19, 47, 47]);
        assert_eq!(cpu.instruction_progress(), Some(6));
        #[cfg(target_endian = "little")]
        assert_eq!(cpu.shared.inline_device_reads.get(), 2);
        for port in [left, right] {
            assert_eq!((port.reads.get(), port.repeats.get()), (1, 1));
        }
    }

    #[test]
    fn discarded_device_loads_still_perform_each_access() {
        unsafe fn read(_: u64, size: u32, data: *mut c_void) -> u64 {
            let reads = unsafe { &*data.cast::<RefCell<Vec<u32>>>() };
            reads.borrow_mut().push(size);
            0x12
        }
        unsafe fn write(_: u64, _: u32, _: u64, _: *mut c_void) {
            panic!("the program only reads the device");
        }
        let reads = RefCell::new(Vec::<u32>::new());
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 0x1000, 7).unwrap();
        unsafe {
            cpu.map_mmio(
                0x8000000,
                4096,
                Mmio {
                    read,
                    write,
                    data: (&reads as *const RefCell<Vec<u32>>).cast_mut().cast(),
                },
            )
            .unwrap();
        }
        let code = [
            0xe5d1_0000u32, // ldrb r0, [r1]
            0xe3a0_0000,    // discard the result, but keep the device read
            0xe1d1_00b0,    // ldrh r0, [r1]
            0xe3a0_0000,
            0xe591_0000, // ldr r0, [r1]
            0xe3a0_0000,
            0xeaff_fffe,
        ];
        for (index, word) in code.into_iter().enumerate() {
            cpu.write_memory(0x1000 + index as u64 * 4, &word.to_le_bytes())
                .unwrap();
        }
        cpu.write_register(arm::CORE[1], &0x8000000u32.to_le_bytes())
            .unwrap();
        cpu.set_loop_window(true).unwrap();
        cpu.run(Run {
            begin: 0x1000,
            until: None,
            watchdog_us: 0,
            instructions: Some(6),
        })
        .unwrap();
        assert_eq!(*reads.borrow(), [1, 2, 4]);
        assert_eq!(cpu.instruction_progress(), Some(6));
    }

    #[test]
    fn cached_device_translation_follows_a_live_descriptor_write() {
        struct Probe {
            value: u64,
            reads: Cell<u32>,
        }
        unsafe fn read(offset: u64, size: u32, data: *mut c_void) -> u64 {
            let probe = unsafe { &*data.cast::<Probe>() };
            assert_eq!((offset, size), (0, 4));
            probe.reads.set(probe.reads.get() + 1);
            probe.value
        }
        unsafe fn write(_: u64, _: u32, _: u64, _: *mut c_void) {
            panic!("the program only reads the device");
        }
        let left = Probe {
            value: 19,
            reads: Cell::new(0),
        };
        let right = Probe {
            value: 47,
            reads: Cell::new(0),
        };
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0, 0x8000, 7).unwrap();
        for (physical, probe) in [(0x101000, &left), (0x201000, &right)] {
            unsafe {
                cpu.map_mmio(
                    physical,
                    4096,
                    Mmio {
                        read,
                        write,
                        data: (probe as *const Probe).cast_mut().cast(),
                    },
                )
                .unwrap();
            }
        }
        cpu.write_memory(0x4000, &0x0000_0c02u32.to_le_bytes())
            .unwrap();
        cpu.write_memory(0x4004, &0x0010_0c02u32.to_le_bytes())
            .unwrap();
        cpu.write_memory(0x1000, &0xe591_0000u32.to_le_bytes())
            .unwrap(); // ldr r0, [r1]
        cpu.write_memory(0x1004, &0xeaff_fffdu32.to_le_bytes())
            .unwrap(); // b 0x1000
        cpu.write_register(arm::CORE[1], &0x101000u32.to_le_bytes())
            .unwrap();
        let cp = |crn| arm::Coprocessor {
            cp: 15,
            crn,
            crm: 0,
            opc1: 0,
            opc2: 0,
            secure: 0,
            wide: false,
        };
        cpu.coprocessor(cp(2), Some(0x4000)).unwrap();
        cpu.coprocessor(cp(3), Some(1)).unwrap();
        cpu.coprocessor(cp(1), Some(0x0080_0001)).unwrap();
        let run = || {
            cpu.set_loop_window(true).unwrap();
            cpu.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(2),
            })
            .unwrap();
            assert_eq!(cpu.instruction_progress(), Some(2));
            unsafe { ffi::dynarmic_get_reg(cpu.inst, 0) }
        };
        assert_eq!(run(), 19);
        assert_eq!(run(), 19);
        cpu.write_memory(0x4004, &0x0020_0c02u32.to_le_bytes())
            .unwrap();
        assert_eq!(run(), 47);
        assert_eq!((left.reads.get(), right.reads.get()), (2, 1));
    }

    #[test]
    #[cfg(target_arch = "aarch64")]
    fn native_store_through_a_virtual_alias_clears_the_exclusive_reservation() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0, 0x8000, 7).unwrap();
        for address in [0x4000, 0x4004] {
            cpu.write_memory(address, &0x0000_0c02u32.to_le_bytes())
                .unwrap();
        }
        cpu.write_memory(0x2000, &47u32.to_le_bytes()).unwrap();
        let instructions = [
            0xe583_0000u32, // str r0, [r3] primes the writable translation
            0xe192_0f9f,    // ldrex r0, [r2]
            0xe583_0000,    // str r0, [r3] stores the same value via the alias
            0xe182_4f90,    // strex r4, r0, [r2]
            0xeaff_fffe,    // b .
        ];
        for (index, instruction) in instructions.into_iter().enumerate() {
            cpu.write_memory(0x1000 + 4 * index as u64, &instruction.to_le_bytes())
                .unwrap();
        }
        for (index, value) in [(0, 47u32), (2, 0x2000), (3, 0x102000)] {
            cpu.write_register(arm::CORE[index], &value.to_le_bytes())
                .unwrap();
        }
        let cp = |crn| arm::Coprocessor {
            cp: 15,
            crn,
            crm: 0,
            opc1: 0,
            opc2: 0,
            secure: 0,
            wide: false,
        };
        cpu.coprocessor(cp(2), Some(0x4000)).unwrap();
        cpu.coprocessor(cp(3), Some(1)).unwrap();
        cpu.coprocessor(cp(1), Some(0x0080_0001)).unwrap();
        let monitors = exclusive::Shared::default();
        let owner = monitors.lock().unwrap().register(64).unwrap();
        cpu.set_armv7a_owner_exclusives(true).unwrap();
        cpu.set_armv7a_exclusive_context(monitors.clone(), owner);
        cpu.set_loop_window(true).unwrap();
        cpu.run(Run {
            begin: 0x1000,
            until: None,
            watchdog_us: 0,
            instructions: Some(12),
        })
        .unwrap();
        assert_eq!(cpu.instruction_progress(), Some(12));
        assert_eq!(cpu.shared.inlined_exclusives.get(), 2);
        assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 4) }, 1);
        assert_eq!(monitors.lock().unwrap().reservation(owner), None);
    }

    fn owned_exclusive_core(
        instructions: &[u32],
    ) -> (Core, exclusive::Shared, exclusive::Owner, exclusive::Owner) {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0, 0x8000, 7).unwrap();
        for (index, instruction) in instructions.iter().enumerate() {
            cpu.write_memory(0x1000 + 4 * index as u64, &instruction.to_le_bytes())
                .unwrap();
        }
        let monitors = exclusive::Shared::default();
        let (owner, peer) = {
            let mut monitors = monitors.lock().unwrap();
            (
                monitors.register(64).unwrap(),
                monitors.register(64).unwrap(),
            )
        };
        assert!(!cpu.reports_exclusive_writes());
        cpu.set_armv7a_owner_exclusives(true).unwrap();
        cpu.set_armv7a_exclusive_context(monitors.clone(), owner);
        assert!(cpu.reports_exclusive_writes());
        (cpu, monitors, owner, peer)
    }

    #[derive(Debug, PartialEq, Eq)]
    struct ExclusiveTurn {
        fault: Option<Fault>,
        entries: u64,
        regs: [u64; 16],
        cpsr: u64,
        data: [u8; 8],
        reservation: Option<exclusive::Reservation>,
    }

    fn exclusive_turns(cpu: &dyn Cpu, word: u32, reservation: Option<usize>) -> [ExclusiveTurn; 2] {
        let monitors = exclusive::Shared::default();
        let owner = monitors.lock().unwrap().register(64).unwrap();
        cpu.set_execution_policy(ExecutionPolicy::Exact).unwrap();
        cpu.set_armv7a_owner_exclusives(true).unwrap();
        cpu.set_armv7a_exclusive_context(monitors.clone(), owner);
        cpu.map_zeroed(0, 0x8000, 7).unwrap();
        cpu.write_memory(0x7ff8, &0xe288_8001u32.to_le_bytes())
            .unwrap(); // add r8,r8,#1
        cpu.write_memory(0x7ffc, &word.to_le_bytes()).unwrap();
        cpu.write_memory(0x2000, &0x1234_5678_0000_0011u64.to_le_bytes())
            .unwrap();
        let set = |r, value: u32| cpu.write_register(r, &value.to_le_bytes()).unwrap();
        set(arm::CPSR, 0xd3); // Z clear
        set(arm::CORE[2], 0x2000);
        set(arm::CORE[4], 99);
        set(arm::CORE[6], 42);
        set(arm::CORE[7], 43);
        // Stores and CLREX start with a reservation. Loads must create one.
        if let Some(size) = reservation {
            monitors.lock().unwrap().load(owner, 0x2000, size);
        }
        let mut begin = 0x7ff8;
        [2, 1].map(|budget| {
            cpu.set_loop_window(true).unwrap();
            let result = cpu.run(Run {
                begin,
                until: None,
                watchdog_us: 0,
                instructions: Some(budget),
            });
            let mut entries = cpu.instruction_progress().unwrap();
            let mut status = [0; 2];
            cpu.read_scalars(&[arm::CPSR, Register::Pc], &mut status)
                .unwrap();
            let [cpsr, pc] = status;
            // Either engine can leave an uncharged exclusive to the board.
            // A failed condition only advances the PC and count.
            let fault = match result {
                Ok(Exit::BeforeInstruction(op)) => {
                    assert_eq!((op, entries), (word, 1));
                    assert_eq!(pc, 0x7ffc);
                    if op == armv7a::CLREX || arm::condition_passes(op >> 28, cpsr as u32) {
                        assert!(matches!(
                            armv7a::execute_exclusive(cpu, op, cpsr as u32, owner, &monitors)
                                .unwrap(),
                            armv7a::ExclusiveExecution::Completed
                        ));
                    }
                    set(Register::Pc, pc as u32 + 4);
                    entries += 1;
                    None
                }
                Ok(Exit::Stopped) => None,
                Err(ExecutionError::Memory { fault, .. }) => Some(fault),
                other => panic!("unexpected exit {other:?}"),
            };
            let mut regs = [0; 16];
            cpu.read_scalars(&arm::CORE, &mut regs).unwrap();
            begin = regs[15];
            let mut data = [0; 8];
            cpu.read_memory(0x2000, &mut data).unwrap();
            ExclusiveTurn {
                fault,
                entries,
                regs,
                cpsr,
                data,
                reservation: monitors.lock().unwrap().reservation(owner),
            }
        })
    }

    fn compare_exclusive_turns(word: u32, reservation: Option<usize>) -> Core {
        use fujimod_emulator_cpu_unicorn::{Library, aprofile};
        let raw = Library::linked()
            .unwrap()
            .open(Model::CortexA7, 1 << 20)
            .unwrap();
        let unicorn = aprofile::Core::new(raw, Default::default()).unwrap();
        let expected = exclusive_turns(&unicorn, word, reservation);
        assert_eq!((expected[0].fault, expected[0].entries), (None, 2));
        assert_eq!(
            (expected[1].fault, expected[1].entries),
            (Some(Fault::FetchUnmapped), 0)
        );
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.shared.translate_only.set(true);
        let actual = exclusive_turns(&cpu, word, reservation);
        assert_eq!(actual, expected, "{word:#010x}");
        cpu
    }

    #[test]
    fn last_exclusive_native_ldrex() {
        let cpu = compare_exclusive_turns(0xe192_6f9f, None); // ldrex r6,[r2]
        assert_eq!(cpu.shared.native_entries.get(), 2);
    }

    #[test]
    fn last_exclusive_native_strex() {
        let cpu = compare_exclusive_turns(0xe182_4f96, Some(4)); // strex r4,r6,[r2]
        assert_eq!(cpu.shared.native_entries.get(), 2);
    }

    #[test]
    fn last_exclusive_stepped_ldrexd() {
        compare_exclusive_turns(0xe1b2_6f9f, None); // ldrexd r6,r7,[r2]
    }

    #[test]
    fn last_exclusive_stepped_strexd() {
        compare_exclusive_turns(0xe1a2_4f96, Some(8)); // strexd r4,r6,r7,[r2]
    }

    #[test]
    fn last_exclusive_failed_condition() {
        compare_exclusive_turns(0x0182_4f96, Some(4)); // strexeq r4,r6,[r2]
    }

    #[test]
    fn last_exclusive_clrex() {
        compare_exclusive_turns(armv7a::CLREX, Some(4));
    }

    #[test]
    fn a_last_strex_in_a_rewritten_tail_defers_the_fetch_to_the_next_turn() {
        let run = |stepping| {
            // Rewrite the second word in a short tail to branch to STREX.
            // The store finishes this turn. The next page waits for another.
            let (cpu, monitors, owner, _) = owned_exclusive_core(&[
                0xe581_0000, // str r0, [r1]
                0xe1a0_8008, // mov r8, r8
                0xe1a0_8008,
                0xe1a0_8008,
                0xeaff_fffe,
            ]);
            cpu.write_memory(0x7ffc, &0xe182_4f93u32.to_le_bytes())
                .unwrap(); // strex r4,r3,[r2]
            cpu.set_reg(0, 0xea00_1bfc); // b 0x7ffc from 0x1004
            cpu.set_reg(1, 0x1004);
            cpu.set_reg(2, 0x2000);
            cpu.set_reg(3, 42);
            cpu.set_reg(4, 99);
            monitors.lock().unwrap().load(owner, 0x2000, 4);
            cpu.shared.full_steps_only.set(stepping);
            let mut done = 0;
            let mut pc = 0x1000;
            let result = loop {
                cpu.set_loop_window(true).unwrap();
                let exit = cpu.run(Run {
                    begin: pc,
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(if stepping { 1 } else { 3 }),
                });
                done += cpu.instruction_progress().unwrap();
                if !stepping || done >= 3 || !matches!(exit, Ok(Exit::Stopped)) {
                    break exit;
                }
                assert_eq!(cpu.instruction_progress(), Some(1));
                pc = u64::from(cpu.reg(15));
            };
            assert!(
                matches!(result, Ok(Exit::Stopped)),
                "stepping={stepping}: {result:?}"
            );
            cpu.set_loop_window(true).unwrap();
            let result = cpu.run(Run {
                begin: u64::from(cpu.reg(15)),
                until: None,
                watchdog_us: 0,
                instructions: Some(1),
            });
            assert_eq!(cpu.instruction_progress(), Some(0));
            assert!(
                matches!(
                    result,
                    Err(ExecutionError::Memory {
                        fault: Fault::FetchUnmapped,
                        ..
                    })
                ),
                "stepping={stepping}: {result:?}"
            );
            assert_eq!(cpu.shared.single_block_tails.get(), u64::from(!stepping));
            assert_eq!((done, cpu.reg(15), cpu.reg(4)), (3, 0x8000, 0));
            assert_eq!(monitors.lock().unwrap().reservation(owner), None);
            let mut data = [0; 4];
            cpu.read_memory(0x2000, &mut data).unwrap();
            assert_eq!(data, 42u32.to_le_bytes());
            (
                done,
                (0..16).map(|i| cpu.reg(i)).collect::<Vec<_>>(),
                cpu.cpsr(),
                data,
            )
        };
        assert_eq!(run(false), run(true));
    }

    #[test]
    fn native_batches_clear_a_reservation_live_before_the_run() {
        let (cpu, monitors, _, peer) = owned_exclusive_core(&[
            0xe280_0001, // add r0, r0, #1
            0xe280_0001, // add r0, r0, #1
            0xe583_0000, // str r0, [r3] inside the peer's granule
            0xe280_0001, // add r0, r0, #1
            0xeaff_fffe, // b .
        ]);
        cpu.write_register(arm::CORE[3], &0x2000u32.to_le_bytes())
            .unwrap();
        monitors.lock().unwrap().load(peer, 0x2030, 4);
        cpu.set_loop_window(true).unwrap();
        cpu.run(Run {
            begin: 0x1000,
            until: None,
            watchdog_us: 0,
            instructions: Some(8),
        })
        .unwrap();
        assert_eq!(cpu.instruction_progress(), Some(8));
        assert_eq!(cpu.reg(0), 3);
        let mut stored = [0; 4];
        cpu.read_memory(0x2000, &mut stored).unwrap();
        assert_eq!(u32::from_le_bytes(stored), 2);
        assert_eq!(monitors.lock().unwrap().reservation(peer), None);
    }

    #[test]
    fn device_stores_count_as_writes_while_a_reservation_is_live() {
        unsafe fn read(_: u64, _: u32, _: *mut c_void) -> u64 {
            0
        }
        unsafe fn write(_: u64, _: u32, _: u64, data: *mut c_void) {
            let stores = unsafe { &*data.cast::<Cell<u32>>() };
            stores.set(stores.get() + 1);
        }
        let (cpu, monitors, owner, _) = owned_exclusive_core(&[
            0xe584_0000, // str r0, [r4] to the device
            0xeaff_fffe, // b .
        ]);
        let stores = Cell::new(0u32);
        unsafe {
            cpu.map_mmio(
                0x9000,
                4096,
                Mmio {
                    read,
                    write,
                    data: (&stores as *const Cell<u32>).cast_mut().cast(),
                },
            )
        }
        .unwrap();
        cpu.write_register(arm::CORE[4], &0x9000u32.to_le_bytes())
            .unwrap();
        let reservation = {
            let mut monitors = monitors.lock().unwrap();
            monitors.load(owner, 0x2000, 4);
            monitors.save(owner)
        };
        cpu.set_loop_window(true).unwrap();
        cpu.run(Run {
            begin: 0x1000,
            until: None,
            watchdog_us: 0,
            instructions: Some(1),
        })
        .unwrap();
        assert_eq!(stores.get(), 1);
        let mut monitors = monitors.lock().unwrap();
        // The device store leaves the RAM reservation, but a CPU-only
        // restore from before it no longer keeps the reservation.
        assert!(monitors.reservation(owner).is_some());
        monitors.restore(owner, reservation);
        assert_eq!(monitors.reservation(owner), None);
    }

    #[test]
    fn native_load_after_register_updates_uses_its_own_entry_tick() {
        unsafe fn normal_read(_: u64, _: u32, _: *mut c_void) -> u64 {
            panic!("the projected read should not fall back");
        }
        unsafe fn write(_: u64, _: u32, _: u64, _: *mut c_void) {
            panic!("the program only reads");
        }
        unsafe fn read(
            offset: u64,
            size: u32,
            tick: u64,
            data: *mut c_void,
        ) -> Option<ProjectedDeviceRead> {
            assert_eq!((offset, size), (0, 4));
            let observed = unsafe { &*data.cast::<RefCell<Vec<u64>>>() };
            observed.borrow_mut().push(tick);
            Some(ProjectedDeviceRead {
                value: 42,
                window: None,
            })
        }
        for (mapped, post_indexed, exclusive) in [
            (true, false, false),
            (false, false, false),
            (true, true, false),
            (false, true, false),
            (true, false, true),
        ] {
            // A non-final exclusive synchronizes the native tick counter.
            // The following loads still count from the start of the run.
            let cpu = if exclusive {
                owned_exclusive_core(&[]).0
            } else {
                let cpu = Core::new(Model::CortexA7).unwrap();
                cpu.map_zeroed(0x1000, 4096, 7).unwrap();
                cpu
            };
            let instructions = [
                0xe3a0_0005u32,
                if exclusive {
                    armv7a::CLREX
                } else {
                    0xe280_0007
                },
                if post_indexed {
                    0xe491_0004
                } else {
                    0xe591_0000
                },
                0xe280_0001,
                0xe592_0000,
                0xeaff_fffe,
            ];
            for (index, instruction) in instructions.into_iter().enumerate() {
                cpu.write_memory(0x1000 + 4 * index as u64, &instruction.to_le_bytes())
                    .unwrap();
            }
            cpu.write_register(arm::CORE[1], &0x8000u32.to_le_bytes())
                .unwrap();
            cpu.write_register(arm::CORE[2], &0x8000u32.to_le_bytes())
                .unwrap();
            let observed = RefCell::new(Vec::<u64>::new());
            if mapped {
                unsafe {
                    cpu.map_mmio_projected(
                        0x8000,
                        4096,
                        Mmio {
                            read: normal_read,
                            write,
                            data: (&observed as *const RefCell<Vec<u64>>).cast_mut().cast(),
                        },
                        Vec::new(),
                        read,
                    )
                    .unwrap();
                }
            }
            cpu.set_device_read_anchor(Some(DeviceReadAnchor {
                entries: 0,
                clock: Clock {
                    now: 100,
                    phase: 0,
                    ratio: timeline::Ratio::new(1, 1).unwrap(),
                },
            }));
            cpu.set_loop_window(true).unwrap();
            let result = cpu.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(8),
            });
            let loaded = unsafe { ffi::dynarmic_get_reg(cpu.inst, 0) };
            let base = unsafe { ffi::dynarmic_get_reg(cpu.inst, 1) };
            if mapped {
                result.unwrap();
                // The loads are the third and fifth instructions; each
                // counts as entered while it reads, as on Unicorn.
                assert_eq!(*observed.borrow(), [103, 105]);
                assert_eq!(cpu.instruction_progress(), Some(8));
                assert_eq!(loaded, 42);
                assert_eq!(base, if post_indexed { 0x8004 } else { 0x8000 });
            } else {
                assert!(matches!(
                    result,
                    Err(ExecutionError::Memory {
                        fault: Fault::ReadUnmapped,
                        ..
                    })
                ));
                // The failed third load is entered before its read faults.
                assert_eq!(cpu.instruction_progress(), Some(3));
                assert_eq!(loaded, 12);
            }
        }
    }

    #[test]
    fn disabled_mmu_and_enabled_translation_use_distinct_keys() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0, 0x102000, 7).unwrap();
        for (address, add) in [(0x1000, 0xe280_0001u32), (0x101000, 0xe280_0002u32)] {
            cpu.write_memory(address, &add.to_le_bytes()).unwrap();
            cpu.write_memory(address + 4, &0xeaff_fffdu32.to_le_bytes())
                .unwrap();
        }
        cpu.write_memory(0x4000, &0x0010_0c02u32.to_le_bytes())
            .unwrap();
        let cp = |crn| arm::Coprocessor {
            cp: 15,
            crn,
            crm: 0,
            opc1: 0,
            opc2: 0,
            secure: 0,
            wide: false,
        };
        let run = |expected| {
            cpu.set_loop_window(true).unwrap();
            cpu.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(8),
            })
            .unwrap();
            assert_eq!(cpu.instruction_progress(), Some(8));
            assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 0) }, expected);
        };
        run(4);
        cpu.coprocessor(cp(2), Some(0x4000)).unwrap();
        cpu.coprocessor(cp(3), Some(1)).unwrap();
        cpu.coprocessor(cp(1), Some(0x0080_0001)).unwrap();
        run(12);
        cpu.coprocessor(cp(2), Some(0x4008)).unwrap();
        cpu.coprocessor(cp(1), Some(0x0080_1001)).unwrap();
        run(20);
        cpu.coprocessor(cp(1), Some(0x0080_1000)).unwrap();
        run(24);
        assert_eq!(cpu.shared.contexts.borrow().len(), 2);
        assert_eq!(cpu.shared.control_flushes.get(), 3);
    }

    #[test]
    fn cpsr_reads_and_writes_keep_the_translation_context() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0, 0x102000, 7).unwrap();
        for (address, word) in [
            (0x1000, 0xe280_0001u32), // add r0, r0, #1
            (0x1004, 0xeaff_ffff),    // b 0x1008
            (0x1008, 0xe280_0001),    // add r0, r0, #1
            (0x100c, 0xeaff_fffb),    // b 0x1000
            // The same virtual addresses with translation on.
            (0x101000, 0xe10f_1000), // mrs r1, cpsr
            (0x101004, 0xe128_f002), // msr cpsr_f, r2
            (0x101008, 0xe280_0005), // add r0, r0, #5
            (0x10100c, 0xeaff_fffb), // b 0x1000
            (0x4000, 0x0010_0c02),
            (0x8000, 0x0010_0c02),
        ] {
            cpu.write_memory(address, &word.to_le_bytes()).unwrap();
        }
        cpu.write_register(arm::CORE[2], &0x2000_0000u32.to_le_bytes())
            .unwrap();
        let cp = |crn| arm::Coprocessor {
            cp: 15,
            crn,
            crm: 0,
            opc1: 0,
            opc2: 0,
            secure: 0,
            wide: false,
        };
        let run = |expected| {
            cpu.set_loop_window(true).unwrap();
            cpu.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(8),
            })
            .unwrap();
            assert_eq!(cpu.instruction_progress(), Some(8));
            assert_eq!(cpu.reg(0), expected);
        };
        // The untranslated code at 0x1008 stays compiled in the first
        // context.
        run(4);
        cpu.coprocessor(cp(2), Some(0x4000)).unwrap();
        cpu.coprocessor(cp(3), Some(1)).unwrap();
        cpu.coprocessor(cp(1), Some(0x0080_0001)).unwrap();
        run(14);
        // A third context sets a higher context bit. The CPSR write must
        // keep it, and a CPSR read must not see it.
        cpu.coprocessor(cp(2), Some(0x8000)).unwrap();
        run(24);
        assert_eq!(cpu.shared.contexts.borrow().len(), 3);
        let cpsr = unsafe { ffi::dynarmic_get_cpsr(cpu.inst) };
        assert_eq!(cpu.reg(1), cpsr);
        assert_eq!(cpsr & 0xf000_0220, 0x2000_0000);
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn native_link_stops_before_zero_cycle_replay_when_budget_is_exhausted() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 4096, 7).unwrap();
        for (address, word) in [
            (0x1000, 0xe280_0001u32), // add r0, r0, #1
            (0x1004, 0xea00_003d),    // b 0x1100
            (0x1100, 0xe320_f003),    // wfi, an exact replay entry
        ] {
            cpu.write_memory(address, &word.to_le_bytes()).unwrap();
        }
        cpu.set_loop_window(true).unwrap();
        let warm = cpu
            .run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(3),
            })
            .unwrap();
        assert!(matches!(warm, Exit::Hint(Hint::WaitForInterrupt)));

        let mut executed = 0;
        let exit = unsafe {
            ffi::dynarmic_set_reg(cpu.inst, 15, 0x1000);
            ffi::dynarmic_run(cpu.inst, 2, &mut executed)
        };
        assert!(matches!(exit, ffi::DynarmicExitReason::Timeout));
        assert_eq!(executed, 2);
        assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 15) }, 0x1100);
    }

    #[test]
    fn native_run_and_step_discard_cached_code_after_a_host_write() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 4096, 7).unwrap();
        let set_increment = |increment: u32| {
            let add = 0xe280_0000u32 | increment;
            cpu.write_memory(0x1000, &add.to_le_bytes()).unwrap();
        };
        // add r0, r0, #2
        cpu.write_memory(0x1004, &0xe280_0002u32.to_le_bytes())
            .unwrap();
        // b .
        cpu.write_memory(0x1008, &0xeaff_fffeu32.to_le_bytes())
            .unwrap();
        let run = |count, expected| {
            cpu.set_loop_window(true).unwrap();
            cpu.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(count),
            })
            .unwrap();
            assert_eq!(cpu.instruction_progress(), Some(count as u64));
            assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 0) }, expected);
        };

        set_increment(1);
        run(2, 3);
        run(1, 4);
        run(2, 7);
        run(1, 8);
        set_increment(4);
        run(1, 12);
        run(2, 18);
    }

    #[test]
    fn native_conditional_block_stops_at_the_instruction_budget() {
        for (cpsr, expected) in [(0x4000_00d3u32, 2), (0x0000_00d3, 0)] {
            let core = Core::new(Model::CortexA7).unwrap();
            core.map_zeroed(0x1000, 4096, 7).unwrap();
            for address in [0x1000, 0x1004, 0x1008, 0x100c] {
                // addeq r0, r0, #1
                core.write_memory(address, &0x0280_0001u32.to_le_bytes())
                    .unwrap();
            }
            // b .
            core.write_memory(0x1010, &0xeaff_fffeu32.to_le_bytes())
                .unwrap();
            core.write_register(arm::CPSR, &cpsr.to_le_bytes()).unwrap();
            core.set_loop_window(true).unwrap();
            core.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(2),
            })
            .unwrap();
            assert_eq!(core.instruction_progress(), Some(2));
            assert_eq!(unsafe { ffi::dynarmic_get_reg(core.inst, 0) }, expected);
            assert_eq!(unsafe { ffi::dynarmic_get_reg(core.inst, 15) }, 0x1008);
        }
    }

    #[test]
    fn predicated_alu_keeps_live_flags_and_respects_short_budgets() {
        let run = |batch, count| {
            let cpu = Core::new(Model::CortexA7).unwrap();
            cpu.map_zeroed(0x1000, 4096, 7).unwrap();
            for (index, word) in [
                0xe150_0121u32, // cmp r0, r1, lsr #2
                0x2040_0121,    // subcs r0, r0, r1, lsr #2
                0x2182_2003,    // orrcs r2, r2, r3
                0x33a0_4048,    // movcc r4, #72
                0xe150_0121,    // cmp r0, r1, lsr #2
                0x2040_0121,    // subcs r0, r0, r1, lsr #2
                0x2182_20a3,    // orrcs r2, r2, r3, lsr #1
                0x31a0_4001,    // movcc r4, r1
                0x23a0_4050,    // movcs r4, #80
                0x4284_4005,    // addmi r4, r4, #5
                0x4084_4083,    // addmi r4, r4, r3, lsl #1
                0x4264_4064,    // rsbmi r4, r4, #100
                0x4060_0083,    // rsbmi r0, r0, r3, lsl #1
            ]
            .into_iter()
            .enumerate()
            {
                cpu.write_memory(0x1000 + index as u64 * 4, &word.to_le_bytes())
                    .unwrap();
            }
            for (reg, value) in [17u32, 44, 1, 8, 7].into_iter().enumerate() {
                cpu.write_register(arm::CORE[reg], &value.to_le_bytes())
                    .unwrap();
            }
            cpu.set_loop_window(batch).unwrap();
            cpu.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(count),
            })
            .unwrap();
            assert_eq!(cpu.instruction_progress(), Some(count as u64));
            let regs = [0, 2, 4, 15].map(|reg| unsafe { ffi::dynarmic_get_reg(cpu.inst, reg) });
            let flags = unsafe { ffi::dynarmic_get_cpsr(cpu.inst) } >> 28;
            (regs, flags)
        };
        for count in 1..=13 {
            assert_eq!(run(true, count), run(false, count), "budget {count}");
        }
        assert_eq!(run(true, 13), ([10, 9, 35, 0x1034], 8));
    }

    #[test]
    fn flags_before_a_memory_fault_remain_visible_after_a_predicated_select() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 4096, 7).unwrap();
        for (index, word) in [
            0xe150_0000u32, // cmp r0, r0
            0x03a0_0005,    // moveq r0, #5
            0xe591_2000,    // ldr r2, [r1]
            0xe350_0000,    // cmp r0, #0
        ]
        .into_iter()
        .enumerate()
        {
            cpu.write_memory(0x1000 + index as u64 * 4, &word.to_le_bytes())
                .unwrap();
        }
        cpu.write_register(arm::CORE[1], &0x2000u32.to_le_bytes())
            .unwrap();
        cpu.set_loop_window(true).unwrap();
        let result = cpu.run(Run {
            begin: 0x1000,
            until: None,
            watchdog_us: 0,
            instructions: Some(4),
        });
        assert!(matches!(
            result,
            Err(ExecutionError::Memory {
                fault: Fault::ReadUnmapped,
                ..
            })
        ));
        assert_eq!(cpu.instruction_progress(), Some(3));
        assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 0) }, 5);
        assert_eq!(unsafe { ffi::dynarmic_get_cpsr(cpu.inst) } >> 28, 6);
    }

    #[test]
    fn faulting_single_step_read_counts_once_without_retry() {
        unsafe fn record_unmapped_read(
            fault: Fault,
            address: u64,
            size: i32,
            _: i64,
            data: *mut c_void,
        ) -> bool {
            assert_eq!(fault, Fault::ReadUnmapped);
            assert_eq!(address, 0x4000);
            assert_eq!(size, 4);
            let calls = unsafe { &*data.cast::<Cell<u32>>() };
            calls.set(calls.get() + 1);
            false
        }

        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 4096, 7).unwrap();
        cpu.write_memory(0x1000, &0xe591_0000u32.to_le_bytes())
            .unwrap(); // ldr r0, [r1]
        cpu.write_memory(0x1004, &0xe282_2001u32.to_le_bytes())
            .unwrap(); // add r2, r2, #1
        cpu.write_register(arm::CORE[1], &0x4000u32.to_le_bytes())
            .unwrap();
        let calls = Cell::<u32>::new(0);
        let hook = unsafe {
            cpu.install_hook(Hook::Fault {
                callback: record_unmapped_read,
                data: (&calls as *const Cell<u32>).cast_mut().cast(),
            })
        }
        .unwrap();

        let result = cpu.run(Run {
            begin: 0x1000,
            until: None,
            watchdog_us: 0,
            instructions: Some(1),
        });

        assert!(matches!(
            result,
            Err(ExecutionError::Memory {
                fault: Fault::ReadUnmapped,
                ..
            })
        ));
        assert_eq!(calls.get(), 1);
        assert_eq!(cpu.instruction_progress(), Some(1));
        assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 2) }, 0);
        cpu.remove_hook(hook).unwrap();
    }

    #[test]
    fn native_shift_counting_matches_single_step_at_each_boundary() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 4096, 7).unwrap();
        for (index, word) in [
            0xe1a0_2122u32, // mov r2, r2, lsr #2
            0xe284_4003,    // add r4, r4, #3
            0xe352_0003,    // cmp r2, #3
            0x8aff_fffb,    // bhi 0x1000
            0xe3a0_500c,    // mov r5, #12
            0xeaff_fffe,    // b .
        ]
        .into_iter()
        .enumerate()
        {
            cpu.write_memory(0x1000 + index as u64 * 4, &word.to_le_bytes())
                .unwrap();
        }
        let run = |batch, value: u32, budget| {
            for (reg, value) in [(2, value), (4, u32::MAX - 1), (5, 0)] {
                cpu.write_register(arm::CORE[reg], &value.to_le_bytes())
                    .unwrap();
            }
            cpu.set_cpsr(0x0800_00d3).unwrap();
            cpu.set_loop_window(batch).unwrap();
            cpu.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(budget),
            })
            .unwrap();
            assert_eq!(cpu.instruction_progress(), Some(budget as u64));
            let regs = [2, 4, 5, 15].map(|reg| unsafe { ffi::dynarmic_get_reg(cpu.inst, reg) });
            (regs, unsafe { ffi::dynarmic_get_cpsr(cpu.inst) })
        };
        let mut skipped_inside_loop = false;
        for value in [0, 16, 0x7fff_ffff, u32::MAX] {
            for budget in 1..=65 {
                let skipped = cpu.loops.skipped.get();
                assert_eq!(run(true, value, budget), run(false, value, budget));
                if value == u32::MAX && budget < 60 {
                    skipped_inside_loop |= cpu.loops.skipped.get() > skipped;
                }
            }
        }
        assert!(skipped_inside_loop);
    }

    #[test]
    fn shift_count_loop_keeps_exact_budget_and_code_visibility() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 4096, 7).unwrap();
        for (index, word) in [
            0xe1a0_1001u32, // mov r1, r1
            0xe1a0_6006,    // mov r6, r6
            0xe1a0_20a2,    // mov r2, r2, lsr #1
            0xe284_4001,    // add r4, r4, #1
            0xe352_0001,    // cmp r2, #1
            0x8aff_fffb,    // bhi 0x1008
            0xe3a0_500c,    // mov r5, #12
            0xeaff_fffe,    // b .
        ]
        .into_iter()
        .enumerate()
        {
            cpu.write_memory(0x1000 + index as u64 * 4, &word.to_le_bytes())
                .unwrap();
        }
        let run = |batch, value: u32, budget| {
            for (reg, value) in [(2, value), (4, u32::MAX - 1), (5, 0)] {
                cpu.write_register(arm::CORE[reg], &value.to_le_bytes())
                    .unwrap();
            }
            cpu.set_cpsr(0x0800_00d3).unwrap();
            cpu.set_loop_window(batch).unwrap();
            cpu.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(budget),
            })
            .unwrap();
            assert_eq!(cpu.instruction_progress(), Some(budget as u64));
            let regs = [2, 4, 5, 15].map(|reg| unsafe { ffi::dynarmic_get_reg(cpu.inst, reg) });
            (regs, unsafe { ffi::dynarmic_get_cpsr(cpu.inst) })
        };
        for value in [0, 1, 2, 16, 0x8000_0021, u32::MAX] {
            for budget in 1..=129 {
                assert_eq!(run(true, value, budget), run(false, value, budget));
            }
        }
        // After the prefix, the budget fits exactly the complete loop. It can
        // finish in native code without the Rust loop handler or self-branch.
        let skipped = cpu.loops.skipped.get();
        assert_eq!(run(true, u32::MAX, 126), run(false, u32::MAX, 126));
        assert_eq!(cpu.loops.skipped.get(), skipped);

        // Changing the watched comparison must invalidate the proof.
        cpu.write_memory(0x1010, &0xe352_0003u32.to_le_bytes())
            .unwrap();
        assert_eq!(run(true, u32::MAX, 126), run(false, u32::MAX, 126));
    }

    #[test]
    fn native_cpsie_checks_pending_irq_before_the_next_instruction() {
        for model in [Model::CortexA7, Model::CortexR5F] {
            let cpu = Core::new(model).unwrap();
            cpu.map_zeroed(0, 4096, 7).unwrap();
            cpu.write_memory(0x100, &0xf108_0080u32.to_le_bytes())
                .unwrap();
            cpu.write_memory(0x104, &0xe3a0_0007u32.to_le_bytes())
                .unwrap();
            cpu.set_loop_window(true).unwrap();
            cpu.set_interrupt(Interrupt::Irq, true).unwrap();
            cpu.set_cpsr(0xd3).unwrap();
            cpu.run(Run {
                begin: 0x100,
                until: None,
                watchdog_us: 0,
                instructions: Some(2),
            })
            .unwrap();
            assert_eq!(cpu.instruction_progress(), Some(1));
            assert_eq!(cpu.reg(0), 0);
            assert_eq!(cpu.reg(15), 0x18);
            assert_eq!(cpu.reg(14), 0x108);
            assert_eq!(cpu.spsr().unwrap(), 0x53);
            // User mode cannot change interrupt masks, including at a cached PC.
            cpu.set_loop_window(true).unwrap();
            cpu.set_cpsr(0xd0).unwrap();
            cpu.run(Run {
                begin: 0x100,
                until: None,
                watchdog_us: 0,
                instructions: Some(2),
            })
            .unwrap();
            assert_eq!(cpu.reg(0), 7);
            assert_eq!(cpu.cpsr(), 0xd0);
        }
    }

    #[test]
    fn native_irq_entry_keeps_the_admitted_budget_in_the_handler() {
        for model in [Model::CortexA7, Model::CortexR5F] {
            let cpu = Core::new(model).unwrap();
            cpu.map_zeroed(0, 4096, 7).unwrap();
            for (address, word) in [(0x18, 0xe3a0_0007u32), (0x1c, 0xe280_0001)] {
                cpu.write_memory(address, &word.to_le_bytes()).unwrap();
            }
            let run = |begin, native| {
                cpu.set_loop_window(native).unwrap();
                cpu.run(Run {
                    begin,
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(2),
                })
                .unwrap()
            };
            for native in [false, true] {
                cpu.set_cpsr(0x13).unwrap();
                cpu.set_interrupt(Interrupt::Irq, true).unwrap();
                let before = cpu.exception_entries().unwrap().irq;
                assert!(matches!(run(0x100, native), Exit::Stopped));
                if !native {
                    assert_eq!(cpu.instruction_progress(), Some(0));
                    assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 15) }, 0x18);
                    assert!(matches!(run(0x18, false), Exit::Stopped));
                }
                assert_eq!(cpu.exception_entries().unwrap().irq, before + 1);
                assert_eq!(cpu.instruction_progress(), Some(2));
                assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 0) }, 8);
                assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 14) }, 0x104);
                assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 15) }, 0x20);
                assert_eq!(unsafe { ffi::dynarmic_get_cpsr(cpu.inst) } & 0x9f, 0x92);
            }
        }
    }

    #[test]
    fn architectural_exception_hook_observes_irq_entry_without_watching_instructions() {
        struct Probe {
            cpu: *const Core,
            hook: Cell<Option<HookId>>,
            later_hook: Cell<Option<HookId>>,
            seen: RefCell<Vec<(arm::Exception, u32, u32, u32, u32)>>,
        }
        unsafe fn entered(exception: arm::Exception, data: *mut c_void) {
            let probe = unsafe { &*data.cast::<Probe>() };
            let cpu = unsafe { &*probe.cpu };
            let mut spsr = [0; 4];
            cpu.read_register(arm::SPSR, &mut spsr).unwrap();
            probe.seen.borrow_mut().push((
                exception,
                cpu.reg(15),
                cpu.reg(14),
                cpu.cpsr(),
                u32::from_le_bytes(spsr),
            ));
            // Removing a hook from its callback must not hold a borrow across
            // callback invocation or invalidate instruction observers.
            cpu.remove_hook(probe.hook.get().unwrap()).unwrap();
            cpu.remove_hook(probe.later_hook.get().unwrap()).unwrap();
        }
        unsafe fn removed(exception: arm::Exception, data: *mut c_void) {
            assert_eq!(exception, arm::Exception::Irq);
            let calls = unsafe { &*data.cast::<Cell<u32>>() };
            calls.set(calls.get() + 1);
        }

        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0, 4096, 7).unwrap();
        cpu.write_memory(0x18, &0xe3a0_0007u32.to_le_bytes())
            .unwrap(); // mov r0, #7
        cpu.write_memory(0x1c, &0xe280_0001u32.to_le_bytes())
            .unwrap(); // add r0, r0, #1
        let probe = Probe {
            cpu: &cpu,
            hook: Cell::new(None),
            later_hook: Cell::new(None),
            seen: RefCell::new(Vec::new()),
        };
        let hook = unsafe {
            cpu.install_hook(Hook::Exception {
                callback: entered,
                data: (&probe as *const Probe).cast_mut().cast(),
            })
        }
        .unwrap();
        probe.hook.set(Some(hook));
        let later_calls = Cell::<u32>::new(0);
        let later_hook = unsafe {
            cpu.install_hook(Hook::Exception {
                callback: removed,
                data: (&later_calls as *const Cell<u32>).cast_mut().cast(),
            })
        }
        .unwrap();
        probe.later_hook.set(Some(later_hook));

        assert!(cpu.shared.prepare_watches());
        assert_eq!(*cpu.shared.watched.borrow(), Some(Some(vec![])));
        cpu.set_loop_window(true).unwrap();
        cpu.set_cpsr(0x13).unwrap();
        cpu.set_interrupt(Interrupt::Irq, true).unwrap();
        cpu.run(Run {
            begin: 0x100,
            until: None,
            watchdog_us: 0,
            instructions: Some(2),
        })
        .unwrap();

        assert_eq!(
            probe.seen.borrow().as_slice(),
            &[(arm::Exception::Irq, 0x18, 0x104, 0x192, 0x13)]
        );
        assert!(cpu.shared.exception_hooks.borrow().is_empty());
        assert_eq!(later_calls.get(), 0);
        assert_eq!(cpu.reg(0), 8);
    }

    #[test]
    fn native_word_fill_matches_single_step_across_ram_pages() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 0x3000, 7).unwrap();
        for (index, word) in [
            0xe480_1004u32, // str r1, [r0], #4
            0xe252_2001,    // subs r2, r2, #1
            0x1aff_fffc,    // bne 0x1000
            0xe280_1001,    // add r1, r0, #1
        ]
        .into_iter()
        .enumerate()
        {
            cpu.write_memory(0x1000 + index as u64 * 4, &word.to_le_bytes())
                .unwrap();
        }
        let run = |batch, budget| {
            cpu.write_memory(0x2ff0, &[0x7d; 48]).unwrap();
            for (reg, value) in [0x2ff0u32, 0x89ab_cdef, 9].into_iter().enumerate() {
                cpu.write_register(arm::CORE[reg], &value.to_le_bytes())
                    .unwrap();
            }
            cpu.set_cpsr(0xd3).unwrap();
            cpu.set_loop_window(batch).unwrap();
            cpu.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(budget),
            })
            .unwrap();
            assert_eq!(cpu.instruction_progress(), Some(budget as u64));
            let mut memory = [0; 48];
            cpu.read_memory(0x2ff0, &mut memory).unwrap();
            let regs = [0, 1, 2, 15].map(|reg| unsafe { ffi::dynarmic_get_reg(cpu.inst, reg) });
            (memory, regs, unsafe { ffi::dynarmic_get_cpsr(cpu.inst) })
        };
        for budget in 1..=28 {
            assert_eq!(run(true, budget), run(false, budget), "budget {budget}");
        }
        assert!(cpu.loops.skipped.get() > 0);
    }

    #[test]
    fn native_doubleword_copy_matches_single_step_across_pages_and_aliases() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 0x6000, 7).unwrap();
        for (index, word) in [
            0xe0c0_20d8u32, // ldrd r2, r3, [r0], #8
            0xe0c1_20f8,    // strd r2, r3, [r1], #8
            0xe254_4001,    // subs r4, r4, #1
            0x1aff_fffb,    // bne 0x1000
            0xeaff_fffe,    // b .
        ]
        .into_iter()
        .enumerate()
        {
            cpu.write_memory(0x1000 + 4 * index as u64, &word.to_le_bytes())
                .unwrap();
        }
        let before = std::array::from_fn::<_, 96, _>(|i| i as u8);
        let run = |batch, budget, destination: u32| {
            cpu.write_memory(destination.into(), &[0x7d; 96]).unwrap();
            cpu.write_memory(0x2ff0, &before).unwrap();
            for (reg, value) in [(0, 0x2ff0u32), (1, destination), (2, 0), (3, 0), (4, 9)] {
                cpu.write_register(arm::CORE[reg], &value.to_le_bytes())
                    .unwrap();
            }
            cpu.set_cpsr(0xd3).unwrap();
            cpu.set_loop_window(batch).unwrap();
            cpu.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(budget),
            })
            .unwrap();
            assert_eq!(cpu.instruction_progress(), Some(budget as u64));
            let mut source = [0; 96];
            let mut copied = [0; 96];
            cpu.read_memory(0x2ff0, &mut source).unwrap();
            cpu.read_memory(destination.into(), &mut copied).unwrap();
            let regs =
                [0, 1, 2, 3, 4, 15].map(|reg| unsafe { ffi::dynarmic_get_reg(cpu.inst, reg) });
            (source, copied, regs, unsafe {
                ffi::dynarmic_get_cpsr(cpu.inst)
            })
        };
        for destination in [0x4ff8, 0x2ff8] {
            for budget in 1..=39 {
                assert_eq!(
                    run(true, budget, destination),
                    run(false, budget, destination),
                    "destination {destination:#x}, budget {budget}"
                );
            }
        }
        let skipped = cpu.loops.skipped.get();
        run(true, 34, 0x4ff8);
        // This budget ends before the branch following the copy can run.
        assert!(cpu.loops.skipped.get() > skipped);
    }

    #[test]
    fn native_backward_branch_counts_taken_and_fallthrough_paths() {
        let core = Core::new(Model::CortexA7).unwrap();
        core.map_zeroed(0x1000, 4096, 7).unwrap();
        for (offset, word) in [
            (0, 0xe280_0001u32), // add r0, r0, #1
            (4, 0xaaff_fffd),    // bge 0x1000
            (8, 0xe280_0002),    // add r0, r0, #2
            (12, 0xeaff_fffe),   // b .
        ] {
            core.write_memory(0x1000 + offset, &word.to_le_bytes())
                .unwrap();
        }
        for (cpsr, expected_pc, expected_value) in
            [(0x0000_00d3, 0x1004, 1), (0x8000_00d3, 0x100c, 2)]
        {
            core.set_cpsr(cpsr).unwrap();
            core.write_register(arm::CORE[0], &0u32.to_le_bytes())
                .unwrap();
            core.set_loop_window(true).unwrap();
            core.run(Run {
                begin: 0x1004,
                until: None,
                watchdog_us: 0,
                instructions: Some(2),
            })
            .unwrap();
            assert_eq!(core.instruction_progress(), Some(2));
            assert_eq!(
                unsafe { ffi::dynarmic_get_reg(core.inst, 0) },
                expected_value
            );
            assert_eq!(unsafe { ffi::dynarmic_get_reg(core.inst, 15) }, expected_pc);
        }
    }

    #[test]
    fn native_conditional_branch_observes_flags_set_by_its_prefix() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 4096, 7).unwrap();
        for (offset, word) in [
            (0, 0xe350_0000u32), // cmp r0, #0
            (4, 0x0a00_0000),    // beq 0x100c
            (8, 0xe3a0_1001),    // mov r1, #1
            (12, 0xe3a0_1002),   // mov r1, #2
        ] {
            cpu.write_memory(0x1000 + offset, &word.to_le_bytes())
                .unwrap();
        }
        for (r0, initial_flags, branch_target) in [(0u32, 0, 0x100c), (1, 1 << 30, 0x1008)] {
            for (count, pc) in [(1, 0x1004), (2, branch_target), (3, branch_target + 4)] {
                cpu.set_cpsr(initial_flags | 0xd3).unwrap();
                cpu.write_register(arm::CORE[0], &r0.to_le_bytes()).unwrap();
                cpu.set_loop_window(true).unwrap();
                cpu.run(Run {
                    begin: 0x1000,
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(count),
                })
                .unwrap();
                assert_eq!(cpu.instruction_progress(), Some(count as u64));
                assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 15) }, pc);
            }
        }
    }

    #[test]
    fn native_branches_test_each_saved_flag_and_its_inverse() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 4096, 7).unwrap();
        cpu.write_memory(0x1000, &0xe1a0_0000u32.to_le_bytes())
            .unwrap(); // mov r0, r0
        for condition in 0..=7 {
            let word = (condition << 28) | 0x0a00_0000u32;
            cpu.write_memory(0x1004, &word.to_le_bytes()).unwrap();
            for flags in [0, 1 << 28, 1 << 29, 1 << 30, 1 << 31] {
                let cpsr = flags | 0xd3;
                cpu.set_cpsr(cpsr).unwrap();
                cpu.set_loop_window(true).unwrap();
                cpu.run(Run {
                    begin: 0x1000,
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(2),
                })
                .unwrap();
                let target = if arm::condition_passes(condition, cpsr) {
                    0x100c
                } else {
                    0x1008
                };
                assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 15) }, target);
                assert_eq!(unsafe { ffi::dynarmic_get_cpsr(cpu.inst) }, cpsr);
            }
        }
    }

    #[test]
    fn restoring_division_matches_steps_and_watches_its_back_edge() {
        let code = 0x1000;
        let remainder = 7;
        let divisor = 4;
        let place = 6;
        let quotient = 3;
        let mut words = [0xe1a0_0000u32; 64];
        for shift in 0..4 {
            let operand_shift = if shift == 0 { 0 } else { (shift << 7) | 32 };
            words[shift as usize * 3] = 0xe150_0000 | remainder << 16 | divisor | operand_shift;
            words[shift as usize * 3 + 1] =
                0x2040_0000 | remainder << 16 | remainder << 12 | divisor | operand_shift;
            words[shift as usize * 3 + 2] =
                0x2180_0000 | quotient << 16 | quotient << 12 | place | operand_shift;
        }
        words[12] = 0xe350_0000 | remainder << 16;
        words[13] = 0x11b0_0220 | place << 12 | place;
        words[14] = 0x11a0_0220 | divisor << 12 | divisor;
        words[15] = 0x1aff_ffef;
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(code, 4096, 7).unwrap();
        let raw: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        cpu.write_memory(code, &raw).unwrap();
        let run = |batched, budget, operands: [u32; 4]| {
            for (register, value) in [remainder, divisor, place, quotient]
                .into_iter()
                .zip(operands)
            {
                unsafe { ffi::dynarmic_set_reg(cpu.inst, register, value) };
            }
            cpu.set_cpsr(0xb000_00d3).unwrap();
            cpu.set_loop_window(batched).unwrap();
            cpu.run(Run {
                begin: code,
                until: None,
                watchdog_us: 0,
                instructions: Some(budget),
            })
            .unwrap();
            assert_eq!(cpu.instruction_progress(), Some(budget as u64));
            let registers = [remainder, divisor, place, quotient, 15]
                .map(|reg| unsafe { ffi::dynarmic_get_reg(cpu.inst, reg) });
            (registers, unsafe { ffi::dynarmic_get_cpsr(cpu.inst) })
        };
        for operands in [
            [5678, 17 << 8, 1 << 8, 0x8000_0000], // Remainder after a partial final group.
            [255 * 17, 17 << 8, 1 << 8, 0],       // Exact division.
            [256 * 17, 17 << 8, 1 << 8, 0],       // Early exit after the first group.
            [5678, 17 << 8, 3 << 8, 0],           // Multiple bits in the place.
            [9000, 17 << 8 | 3, 1 << 8, 0],       // Unaligned divisor.
            [u32::MAX, 17 << 8, 1 << 8, 0],       // Quotient exceeds the place range.
        ] {
            for budget in [9, 15, 16, 17, 32, 48, 49] {
                assert_eq!(run(true, budget, operands), run(false, budget, operands));
            }
        }
        // Change a word beyond the initial translated prefix and verify that
        // the warmed fast entry observes the new fall-through behavior.
        cpu.write_memory(code + 60, &0xe1a0_0000u32.to_le_bytes())
            .unwrap();
        let operands = [5678, 17 << 8, 1 << 8, 0];
        assert_eq!(run(true, 48, operands), run(false, 48, operands));
    }

    #[test]
    fn native_post_indexed_halfword_matches_single_step_on_completion_and_fault() {
        let run = |batch, address: u32| {
            let cpu = Core::new(Model::CortexA7).unwrap();
            cpu.map_zeroed(0x1000, 4096, 7).unwrap();
            cpu.map_zeroed(0x2000, 4096, 3).unwrap();
            cpu.write_memory(0x2000, &0x8001u16.to_le_bytes()).unwrap();
            for (index, word) in [
                0xe3a0_0005u32, // mov r0, #5
                0xe0d1_20f2,    // ldrsh r2, [r1], #2
                0xe280_0007,    // add r0, r0, #7
            ]
            .into_iter()
            .enumerate()
            {
                cpu.write_memory(0x1000 + 4 * index as u64, &word.to_le_bytes())
                    .unwrap();
            }
            cpu.write_register(arm::CORE[1], &address.to_le_bytes())
                .unwrap();
            cpu.set_cpsr(0xd3).unwrap();
            cpu.set_loop_window(batch).unwrap();
            let outcome = cpu
                .run(Run {
                    begin: 0x1000,
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(3),
                })
                .map(|_| ())
                .map_err(|error| error.kind());
            let registers =
                [0, 1, 2, 15].map(|index| unsafe { ffi::dynarmic_get_reg(cpu.inst, index) });
            (outcome, cpu.instruction_progress(), registers)
        };
        let mapped = run(true, 0x2000);
        assert!(mapped.0.is_ok());
        assert_eq!(mapped.1, Some(3));
        assert_eq!(mapped.2, [12, 0x2002, 0xffff_8001, 0x100c]);
        assert_eq!(mapped, run(false, 0x2000));
        let unmapped = run(true, 0x4000);
        assert_eq!(unmapped.0.unwrap_err(), "read-unmapped");
        assert_eq!(unmapped.1, Some(2));
        assert_eq!(unmapped, run(false, 0x4000));
    }

    #[test]
    fn predicated_halfword_transfers_run_natively_and_suppress_false_accesses() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        let address = 0x1000;
        let ram = 0x2000;
        cpu.map_zeroed(address, 4096, 7).unwrap();
        cpu.map_zeroed(ram, 4096, 3).unwrap();
        for (offset, word) in [
            (0, 0xe350_0000u32), // cmp r0, #0
            (4, 0xc1c1_20b0),    // strhgt r2, [r1]
            (8, 0xc1d1_30f0),    // ldrshgt r3, [r1]
            (12, 0xe280_0001),   // add r0, r0, #1
        ] {
            cpu.write_memory(address + offset, &word.to_le_bytes())
                .unwrap();
        }
        cpu.set_cpsr(0xd3).unwrap();
        for (condition, base, expected) in [(1, ram as u32, 0xffff_8001), (0, 0x4000, 0x55)] {
            let mut executed = 0;
            cpu.shared.batching.set(true);
            let reason = unsafe {
                ffi::dynarmic_set_reg(cpu.inst, 0, condition);
                ffi::dynarmic_set_reg(cpu.inst, 1, base);
                ffi::dynarmic_set_reg(cpu.inst, 2, 0x8001);
                ffi::dynarmic_set_reg(cpu.inst, 3, 0x55);
                ffi::dynarmic_set_reg(cpu.inst, 15, address as u32);
                ffi::dynarmic_run(cpu.inst, 4, &mut executed)
            };
            cpu.shared.batching.set(false);
            assert_eq!(reason, ffi::DynarmicExitReason::Timeout);
            assert_eq!(executed, 4);
            assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 0) }, condition + 1);
            assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 3) }, expected);
            assert!(cpu.shared.replay_memory.get().is_none());
        }
        let mut output = [0; 2];
        cpu.read_memory(ram, &mut output).unwrap();
        assert_eq!(u16::from_le_bytes(output), 0x8001);

        #[cfg(target_arch = "aarch64")]
        {
            cpu.set_cpsr(0x2000_00d3).unwrap();
            let mut executed = 0;
            cpu.shared.batching.set(true);
            let reason = unsafe {
                ffi::dynarmic_set_reg(cpu.inst, 1, ram as u32);
                ffi::dynarmic_set_reg(cpu.inst, 15, address as u32 + 4);
                ffi::dynarmic_run(cpu.inst, 1, &mut executed)
            };
            cpu.shared.batching.set(false);
            assert_eq!(reason, ffi::DynarmicExitReason::Timeout);
            assert_eq!(executed, 0); // Both stores and loads now share a single predicate.
        }

        // Fault the second transfer after the first has retired. The first
        // store and preceding compare must remain visible at the exact exit.
        cpu.write_memory(address + 8, &0xc1d4_30f0u32.to_le_bytes())
            .unwrap(); // ldrshgt r3, [r4]
        for (register, value) in [(0, 1), (1, ram as u32), (2, 0x8002), (4, 0x4000)] {
            unsafe { ffi::dynarmic_set_reg(cpu.inst, register, value) };
        }
        cpu.set_loop_window(true).unwrap();
        let result = cpu.run(Run {
            begin: address,
            until: None,
            watchdog_us: 0,
            instructions: Some(4),
        });
        assert!(matches!(
            result,
            Err(ExecutionError::Memory {
                fault: Fault::ReadUnmapped,
                ..
            })
        ));
        assert_eq!(cpu.instruction_progress(), Some(3));
        assert_eq!(unsafe { ffi::dynarmic_get_cpsr(cpu.inst) } >> 28, 2);
        cpu.read_memory(ram, &mut output).unwrap();
        assert_eq!(u16::from_le_bytes(output), 0x8002);
    }

    #[test]
    #[cfg(target_arch = "aarch64")]
    fn a_vfp_enable_change_keeps_inline_pages() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 0x3000, 7).unwrap();
        cpu.coprocessor(
            arm::Coprocessor {
                cp: 15,
                crn: 1,
                crm: 0,
                opc1: 0,
                opc2: 2,
                secure: 0,
                wide: false,
            },
            Some(0x0050_0000),
        )
        .unwrap();
        cpu.set_cpsr(0xd3).unwrap();
        cpu.write_memory(0x1000, &0xe580_1000u32.to_le_bytes()) // str r1, [r0]
            .unwrap();
        cpu.write_memory(0x1004, &0xeaff_fffeu32.to_le_bytes()) // b .
            .unwrap();
        cpu.set_reg(0, 0x3000);
        let run = |begin, count| {
            cpu.set_loop_window(true).unwrap();
            cpu.run(Run {
                begin,
                until: None,
                watchdog_us: 0,
                instructions: Some(count),
            })
            .unwrap();
        };
        run(0x1000, 2);
        let inline = cpu.shared.inline_page(0x3000);
        assert!(!inline.is_null());
        let flushes = cpu.shared.control_flushes.get();
        cpu.set_fpexc(1 << 30).unwrap();
        run(0x1004, 2);
        assert_eq!(cpu.shared.control_flushes.get(), flushes);
        assert_eq!(cpu.shared.inline_page(0x3000), inline);
        // Leaving the privileged mode changes page permissions.
        cpu.set_cpsr(0xd0).unwrap();
        run(0x1004, 2);
        assert!(cpu.shared.inline_page(0x3000).is_null());
    }

    #[test]
    fn a7_reset_cpacr_permissions_control_vfp_access() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 4096, 7).unwrap();
        let actlr = arm::Coprocessor {
            cp: 15,
            crn: 1,
            crm: 0,
            opc1: 0,
            opc2: 1,
            secure: 0,
            wide: false,
        };
        assert_eq!(cpu.coprocessor(actlr, None).unwrap(), 0);
        let scr = arm::Coprocessor {
            cp: 15,
            crn: 1,
            crm: 1,
            opc1: 0,
            opc2: 0,
            secure: 0,
            wide: false,
        };
        let nsacr = arm::Coprocessor {
            cp: 15,
            crn: 1,
            crm: 1,
            opc1: 0,
            opc2: 2,
            secure: 0,
            wide: false,
        };
        assert_eq!(cpu.coprocessor(scr, None).unwrap(), 0);
        assert_eq!(cpu.coprocessor(nsacr, None).unwrap(), 0);
        // Supervisor-only access to CP10 and CP11.
        let cpacr = arm::Coprocessor {
            cp: 15,
            crn: 1,
            crm: 0,
            opc1: 0,
            opc2: 2,
            secure: 0,
            wide: false,
        };
        assert_eq!(cpu.coprocessor(cpacr, None).unwrap(), 0);
        cpu.set_cpsr(0xd3).unwrap();
        cpu.set_fpexc(1 << 30).unwrap();
        for (index, word) in [
            0xee00_0a10u32, // vmov s0, r0
            0xee00_1a90,    // vmov s1, r1
            0xee30_0a20,    // vadd.f32 s0, s0, s1
            0xee30_0a20,    // vadd.f32 s0, s0, s1
            0xee10_2a10,    // vmov r2, s0
        ]
        .into_iter()
        .enumerate()
        {
            cpu.write_memory(0x1000 + index as u64 * 4, &word.to_le_bytes())
                .unwrap();
        }
        cpu.write_register(arm::CORE[0], &1.0f32.to_bits().to_le_bytes())
            .unwrap();
        cpu.write_register(arm::CORE[1], &2.0f32.to_bits().to_le_bytes())
            .unwrap();
        cpu.write_register(arm::CORE[2], &0xdead_beefu32.to_le_bytes())
            .unwrap();
        let run = |begin, count| {
            cpu.set_loop_window(true).unwrap();
            cpu.run(Run {
                begin,
                until: None,
                watchdog_us: 0,
                instructions: Some(count),
            })
        };
        assert!(matches!(
            run(0x1010, 1),
            Err(ExecutionError::InvalidInstruction(_))
        ));
        let mut r2 = [0; 4];
        cpu.read_register(arm::CORE[2], &mut r2).unwrap();
        assert_eq!(u32::from_le_bytes(r2), 0xdead_beef);
        let mut pc = [0; 4];
        cpu.read_register(arm::PC, &mut pc).unwrap();
        assert_eq!(u32::from_le_bytes(pc), 0x1010);
        cpu.coprocessor(cpacr, Some(0x0050_0000)).unwrap();
        assert_eq!(cpu.coprocessor(cpacr, None).unwrap(), 0x0050_0000);
        run(0x1000, 5).unwrap();
        assert_eq!(
            unsafe { ffi::dynarmic_get_reg(cpu.inst, 2) },
            5.0f32.to_bits()
        );
        // Warm the entry point that the following requests will try to reuse.
        run(0x1008, 3).unwrap();
        assert_eq!(
            unsafe { ffi::dynarmic_get_reg(cpu.inst, 2) },
            9.0f32.to_bits()
        );
        cpu.set_cpsr(0xd0).unwrap();
        assert!(matches!(
            run(0x1008, 3),
            Err(ExecutionError::InvalidInstruction(_))
        ));
        cpu.set_cpsr(0xd3).unwrap();
        cpu.set_fpexc(0).unwrap();
        assert!(matches!(
            run(0x1008, 3),
            Err(ExecutionError::InvalidInstruction(_))
        ));
        cpu.set_fpexc(1 << 30).unwrap();
        run(0x1008, 3).unwrap();
        assert_eq!(
            unsafe { ffi::dynarmic_get_reg(cpu.inst, 2) },
            13.0f32.to_bits()
        );
        cpu.write_register(arm::CORE[2], &0xdead_beefu32.to_le_bytes())
            .unwrap();
        cpu.coprocessor(cpacr, Some(0)).unwrap();
        assert_eq!(cpu.coprocessor(cpacr, None).unwrap(), 0);
        assert!(matches!(
            run(0x1010, 1),
            Err(ExecutionError::InvalidInstruction(_))
        ));
        cpu.read_register(arm::CORE[2], &mut r2).unwrap();
        assert_eq!(u32::from_le_bytes(r2), 0xdead_beef);
        cpu.read_register(arm::PC, &mut pc).unwrap();
        assert_eq!(u32::from_le_bytes(pc), 0x1010);
        // The following host-rounding comparison requires guest CP10/CP11
        // access, so declare that permission explicitly.
        cpu.coprocessor(cpacr, Some(0x0050_0000)).unwrap();

        #[cfg(target_arch = "aarch64")]
        {
            let read_fpcr = || {
                let value: u64;
                unsafe { std::arch::asm!("mrs {value}, fpcr", value = out(reg) value) };
                value
            };
            let saved = read_fpcr();
            let round_up = 1 << 22;
            let host = saved & !(3 << 22) | round_up;
            cpu.write_register(arm::CORE[0], &1.0f32.to_bits().to_le_bytes())
                .unwrap();
            cpu.write_register(arm::CORE[1], &0x3380_0000u32.to_le_bytes())
                .unwrap(); // Half an ULP at 1.0.
            unsafe { ffi::dynarmic_set_fpscr(cpu.inst, 0) };
            unsafe { std::arch::asm!("msr fpcr, {value}", value = in(reg) host) };
            let different_modes = run(0x1000, 5);
            let different_host = read_fpcr();
            let nearest = unsafe { ffi::dynarmic_get_reg(cpu.inst, 2) };
            unsafe { ffi::dynarmic_set_fpscr(cpu.inst, round_up as u32) };
            let equal_modes = run(0x1000, 5);
            let equal_host = read_fpcr();
            let upward = unsafe { ffi::dynarmic_get_reg(cpu.inst, 2) };
            unsafe { std::arch::asm!("msr fpcr, {value}", value = in(reg) saved) };
            different_modes.unwrap();
            equal_modes.unwrap();
            assert_eq!(different_host, host);
            assert_eq!(equal_host, host);
            assert_eq!(nearest, 1.0f32.to_bits());
            assert_eq!(upward, 1.0f32.to_bits() + 2);
        }

        #[cfg(target_arch = "x86_64")]
        {
            let read_mxcsr = || {
                let mut value = 0u32;
                let pointer: *mut u32 = &mut value;
                unsafe { std::arch::asm!("stmxcsr dword ptr [{p}]", p = in(reg) pointer) };
                value
            };
            let write_mxcsr = |value: u32| {
                let pointer: *const u32 = &value;
                unsafe { std::arch::asm!("ldmxcsr dword ptr [{p}]", p = in(reg) pointer) };
            };
            let saved = read_mxcsr();
            // Exceptions masked, no flags and rounding upwards: the guest's
            // MXCSR for an FPSCR that only selects round towards plus infinity.
            let host = 0x5f80;
            let round_up = 1 << 22;
            cpu.write_register(arm::CORE[0], &1.0f32.to_bits().to_le_bytes())
                .unwrap();
            cpu.write_register(arm::CORE[1], &0x3380_0000u32.to_le_bytes())
                .unwrap(); // Half an ULP at 1.0.
            // Translating the blocks first keeps the translator's own flags
            // out of the host MXCSR that the runs below start with.
            unsafe { ffi::dynarmic_set_fpscr(cpu.inst, round_up) };
            run(0x1000, 5).unwrap();
            unsafe { ffi::dynarmic_set_fpscr(cpu.inst, 0) };
            write_mxcsr(host);
            let different_modes = run(0x1000, 5);
            let different_host = read_mxcsr();
            let nearest = unsafe { ffi::dynarmic_get_reg(cpu.inst, 2) };
            unsafe { ffi::dynarmic_set_fpscr(cpu.inst, round_up) };
            write_mxcsr(host);
            let equal_modes = run(0x1000, 5);
            let equal_host = read_mxcsr();
            let upward = unsafe { ffi::dynarmic_get_reg(cpu.inst, 2) };
            let fpscr = unsafe { ffi::dynarmic_get_fpscr(cpu.inst) };
            write_mxcsr(saved);
            different_modes.unwrap();
            equal_modes.unwrap();
            assert_eq!(different_host, host);
            assert_eq!(equal_host, host);
            assert_eq!(nearest, 1.0f32.to_bits());
            assert_eq!(upward, 1.0f32.to_bits() + 2);
            // The guest records the inexact sum, but the host's MXCSR keeps
            // no flag from it.
            assert_ne!(fpscr & 0x10, 0);
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum DeviceFpAccess {
        Load,
        ByteLoad,
        Store,
        ExclusiveStore,
        ProjectedLoad,
    }

    fn check_device_fp(access: DeviceFpAccess, fpscr: u32) {
        use std::hint::black_box;

        unsafe fn calculate(data: *mut c_void) {
            let seen = unsafe { &*data.cast::<Cell<[u64; 2]>>() };
            let tenth = black_box(1.0f64) / black_box(10.0); // Inexact.
            let small = black_box(f64::MIN_POSITIVE) / black_box(2.0); // Subnormal.
            seen.set([tenth.to_bits(), small.to_bits()]);
        }
        unsafe fn read(_: u64, _: u32, data: *mut c_void) -> u64 {
            unsafe { calculate(data) };
            0x12
        }
        unsafe fn write(_: u64, _: u32, _: u64, data: *mut c_void) {
            unsafe { calculate(data) };
        }
        unsafe fn project(
            _: u64,
            _: u32,
            _: u64,
            data: *mut c_void,
        ) -> Option<ProjectedDeviceRead> {
            unsafe { calculate(data) };
            // A replay through the ordinary read must fail the register check.
            Some(ProjectedDeviceRead {
                value: 0x34,
                window: None,
            })
        }

        // The callbacks only record results in this cell, which outlives the CPU.
        let seen = Cell::new([0u64; 2]);
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 4096, 7).unwrap();
        let device = Mmio {
            read,
            write,
            data: (&seen as *const Cell<[u64; 2]>).cast_mut().cast(),
        };
        // Step ordinary accesses so the device runs inside translated code.
        // A word load can use the timed callback even in a step. LDRB cannot.
        let (instruction, budget, expected_r0) = match access {
            DeviceFpAccess::Load => (0xe591_0000u32, 1, 0x12), // ldr r0, [r1]
            DeviceFpAccess::ByteLoad => (0xe5d1_0000, 1, 0x12), // ldrb r0, [r1]
            DeviceFpAccess::Store => (0xe581_0000, 1, 0x56),   // str r0, [r1]
            DeviceFpAccess::ExclusiveStore => (0xe191_2f9f, 2, 0x56), // ldrex r2, [r1]
            DeviceFpAccess::ProjectedLoad => (0xe591_0000, 2, 0x34),
        };
        if matches!(access, DeviceFpAccess::ProjectedLoad) {
            unsafe {
                cpu.map_mmio_projected(0x8000, 4096, device, Vec::new(), project)
                    .unwrap();
            }
            cpu.set_device_read_anchor(Some(DeviceReadAnchor {
                entries: 0,
                clock: Clock {
                    now: 0,
                    phase: 0,
                    ratio: timeline::Ratio::new(1, 1).unwrap(),
                },
            }));
            cpu.set_loop_window(true).unwrap();
        } else {
            unsafe { cpu.map_mmio(0x8000, 4096, device).unwrap() };
        }
        cpu.write_memory(0x1000, &instruction.to_le_bytes())
            .unwrap();
        cpu.write_memory(0x1004, &0xeaff_fffeu32.to_le_bytes())
            .unwrap(); // b .
        if matches!(access, DeviceFpAccess::ExclusiveStore) {
            // The store-exclusive reaches the device through its own callback.
            cpu.write_memory(0x1004, &0xe181_3f90u32.to_le_bytes())
                .unwrap(); // strex r3, r0, [r1]
            cpu.write_memory(0x1008, &0xeaff_fffeu32.to_le_bytes())
                .unwrap(); // b .
            cpu.set_reg(3, 0x77);
        }
        cpu.set_reg(0, 0x56);
        cpu.set_reg(1, 0x8000);
        unsafe { ffi::dynarmic_set_fpscr(cpu.inst, fpscr) };
        cpu.run(Run {
            begin: 0x1000,
            until: None,
            watchdog_us: 0,
            instructions: Some(budget),
        })
        .unwrap();
        assert_eq!(cpu.reg(0), expected_r0, "{access:?}");
        if matches!(access, DeviceFpAccess::ExclusiveStore) {
            assert_eq!(cpu.reg(2), 0x12, "{access:?}");
            assert_eq!(cpu.reg(3), 0, "the exclusive store succeeds");
        }
        assert_eq!(
            seen.get(),
            [0x3fb9_9999_9999_999a, 0x0008_0000_0000_0000],
            "{access:?}"
        );
        let after = unsafe { ffi::dynarmic_get_fpscr(cpu.inst) };
        assert_eq!(after, fpscr, "{access:?}");
    }

    #[test]
    fn device_loads_do_not_set_guest_fpscr_flags() {
        check_device_fp(DeviceFpAccess::Load, 0);
        check_device_fp(DeviceFpAccess::ByteLoad, 0);
    }

    #[test]
    fn device_stores_do_not_set_guest_fpscr_flags() {
        check_device_fp(DeviceFpAccess::Store, 0);
    }

    #[test]
    fn device_exclusive_stores_do_not_set_guest_fpscr_flags() {
        check_device_fp(DeviceFpAccess::ExclusiveStore, 0);
    }

    #[test]
    fn projected_device_reads_do_not_set_guest_fpscr_flags() {
        check_device_fp(DeviceFpAccess::ProjectedLoad, 0);
    }

    // The arm64 backend does not yet guard the host FPCR during callbacks.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn device_accesses_ignore_guest_rounding_and_flush_to_zero() {
        let toward_zero_and_flush = (3 << 22) | (1 << 24);
        for access in [
            DeviceFpAccess::Load,
            DeviceFpAccess::ByteLoad,
            DeviceFpAccess::Store,
            DeviceFpAccess::ExclusiveStore,
            DeviceFpAccess::ProjectedLoad,
        ] {
            check_device_fp(access, toward_zero_and_flush);
        }
    }

    #[test]
    fn a7_guest_actlr_writes_obey_nonsecure_nsacr_permission() {
        const SMP: u32 = 1 << 6;
        const NS_SMP: u32 = 1 << 18;
        const ACTLR_MASK: u32 = 0x1000_fc40;
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 4096, 7).unwrap();
        cpu.write_memory(0x1000, &0xee01_0f30u32.to_le_bytes())
            .unwrap(); // mcr p15, 0, r0, c1, c0, 1: ACTLR.
        cpu.set_cpsr(0xd3).unwrap();

        let cp15 = |crn, crm, opc2| arm::Coprocessor {
            cp: 15,
            opc1: 0,
            crn,
            crm,
            opc2,
            secure: 0,
            wide: false,
        };
        let actlr = cp15(1, 0, 1);
        let scr = cp15(1, 1, 0);
        let nsacr = cp15(1, 1, 2);
        let guest_write = |value: u32| {
            cpu.write_register(arm::CORE[0], &value.to_le_bytes())
                .unwrap();
            cpu.set_loop_window(true).unwrap();
            cpu.run(Run {
                begin: 0x1000,
                until: Some(0x1004),
                watchdog_us: 0,
                instructions: Some(1),
            })
            .unwrap();
        };

        // Host register setup remains raw apart from architectural writable bits.
        cpu.coprocessor(actlr, Some(u64::from(u32::MAX))).unwrap();
        assert_eq!(cpu.coprocessor(actlr, None).unwrap(), u64::from(ACTLR_MASK));

        // Non-secure SVC cannot alter ACTLR without NSACR.NS_SMP.
        cpu.coprocessor(scr, Some(1)).unwrap();
        cpu.coprocessor(nsacr, Some(0)).unwrap();
        guest_write(0);
        assert_eq!(cpu.coprocessor(actlr, None).unwrap(), u64::from(ACTLR_MASK));

        // With NSACR.NS_SMP set, Non-secure code can alter SMP only.
        cpu.coprocessor(nsacr, Some(u64::from(NS_SMP))).unwrap();
        guest_write(0);
        assert_eq!(
            cpu.coprocessor(actlr, None).unwrap(),
            u64::from(ACTLR_MASK & !SMP)
        );

        // Monitor is Secure even while SCR.NS is set, so it can write all bits.
        cpu.coprocessor(actlr, Some(u64::from(ACTLR_MASK))).unwrap();
        cpu.coprocessor(nsacr, Some(0)).unwrap();
        cpu.set_cpsr(0xd6).unwrap();
        guest_write(0);
        assert_eq!(cpu.coprocessor(actlr, None).unwrap(), 0);

        // Hyp follows SCR.NS and cannot bypass the same denied Non-secure write.
        cpu.coprocessor(actlr, Some(u64::from(ACTLR_MASK))).unwrap();
        // This wrapper does not expose Hyp mode through its public bank model;
        // set only the backend mode needed to exercise the CP15 callback.
        unsafe { ffi::dynarmic_set_cpsr(cpu.inst, 0xda) };
        guest_write(0);
        assert_eq!(cpu.coprocessor(actlr, None).unwrap(), u64::from(ACTLR_MASK));
    }

    #[test]
    fn a7_guest_cpacr_fields_obey_nsacr_security_permissions() {
        const CPACR_FULL: u32 = 0xc0f0_0000;
        const CPACR_CP_FIELDS: u32 = 0x00f0_0000;
        const NSACR_CP10_CP11: u32 = (1 << 10) | (1 << 11);
        const NSACR_ASE_D32: u32 = (1 << 15) | (1 << 14);

        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 4096, 7).unwrap();
        for (index, word) in [
            0xee11_1f50u32, // mrc p15, 0, r1, c1, c0, 2: CPACR.
            0xee01_0f50,    // mcr p15, 0, r0, c1, c0, 2: CPACR.
            0xee00_0a10,    // vmov s0, r0.
        ]
        .into_iter()
        .enumerate()
        {
            cpu.write_memory(0x1000 + index as u64 * 4, &word.to_le_bytes())
                .unwrap();
        }

        let cp15 = |crn, crm, opc2| arm::Coprocessor {
            cp: 15,
            opc1: 0,
            crn,
            crm,
            opc2,
            secure: 0,
            wide: false,
        };
        let cpacr = cp15(1, 0, 2);
        let scr = cp15(1, 1, 0);
        let nsacr = cp15(1, 1, 2);
        let run_one = |address: u64| {
            cpu.set_loop_window(true).unwrap();
            cpu.run(Run {
                begin: address,
                until: Some(address + 4),
                watchdog_us: 0,
                instructions: Some(1),
            })
        };
        let guest_read = || {
            run_one(0x1000).unwrap();
            cpu.reg(1)
        };
        let guest_write = |value: u32| {
            cpu.write_register(arm::CORE[0], &value.to_le_bytes())
                .unwrap();
            run_one(0x1004).unwrap();
        };

        // Host register setup is raw. Non-secure CPACR reads show denied
        // CP10/CP11 as zero and writes preserve their shared Secure fields.
        cpu.coprocessor(cpacr, Some(u64::from(CPACR_FULL))).unwrap();
        assert_eq!(cpu.coprocessor(cpacr, None).unwrap(), u64::from(CPACR_FULL));
        cpu.coprocessor(scr, Some(1)).unwrap();
        cpu.coprocessor(nsacr, Some(0)).unwrap();
        cpu.set_cpsr(0xd3).unwrap(); // Non-secure SVC, with SCR.NS set.
        assert_eq!(guest_read(), 0xc000_0000); // ASEDIS and D32DIS remain visible.
        guest_write(0);
        assert_eq!(
            cpu.coprocessor(cpacr, None).unwrap(),
            u64::from(CPACR_CP_FIELDS)
        );
        assert_eq!(guest_read(), 0);
        cpu.set_fpexc(1 << 30).unwrap();
        assert!(matches!(
            run_one(0x1008),
            Err(ExecutionError::InvalidInstruction(_))
        ));

        // Secure PL1 sees the underlying shared CP10/CP11 fields and can
        // update them despite NSACR denying Non-secure access.
        cpu.coprocessor(scr, Some(0)).unwrap();
        cpu.set_cpsr(0xd3).unwrap();
        assert_eq!(guest_read(), CPACR_CP_FIELDS);
        guest_write(0);
        assert_eq!(cpu.coprocessor(cpacr, None).unwrap(), 0);

        // Granting both coprocessors exposes the fields and lets Non-secure
        // VFP execution pass the same effective-permission check.
        cpu.coprocessor(cpacr, Some(u64::from(CPACR_FULL))).unwrap();
        cpu.coprocessor(scr, Some(1)).unwrap();
        cpu.coprocessor(nsacr, Some(u64::from(NSACR_CP10_CP11)))
            .unwrap();
        cpu.set_cpsr(0xd3).unwrap();
        assert_eq!(guest_read(), CPACR_FULL);
        run_one(0x1008).unwrap();
        guest_write(0);
        assert_eq!(cpu.coprocessor(cpacr, None).unwrap(), 0);

        // NSASEDIS and NSD32DIS force their CPACR bits high and make their
        // writes read-only in Non-secure state.
        cpu.coprocessor(cpacr, Some(u64::from(CPACR_FULL))).unwrap();
        cpu.coprocessor(nsacr, Some(u64::from(NSACR_CP10_CP11 | NSACR_ASE_D32)))
            .unwrap();
        guest_write(0);
        assert_eq!(cpu.coprocessor(cpacr, None).unwrap(), 0xc000_0000);
        assert_eq!(guest_read(), 0xc000_0000);

        // Monitor remains Secure even with SCR.NS set, so it sees and writes
        // all CPACR fields while NSACR denies them to Non-secure modes.
        cpu.coprocessor(cpacr, Some(u64::from(CPACR_FULL))).unwrap();
        cpu.coprocessor(nsacr, Some(0)).unwrap();
        cpu.set_cpsr(0xd6).unwrap();
        assert_eq!(guest_read(), CPACR_FULL);
        guest_write(0);
        assert_eq!(cpu.coprocessor(cpacr, None).unwrap(), 0);
    }

    #[test]
    fn same_guest_pc_uses_the_current_translation_context() {
        let core = Core::new(Model::CortexA7).unwrap();
        core.map_zeroed(0, 0x102000, 7).unwrap();
        core.write_memory(0x4000, &0x0000_0c02u32.to_le_bytes())
            .unwrap();
        core.write_memory(0x8000, &0x0010_0c02u32.to_le_bytes())
            .unwrap();
        for (address, add) in [(0x1000, 0xe280_0001u32), (0x101000, 0xe280_0002u32)] {
            core.write_memory(address, &add.to_le_bytes()).unwrap();
            core.write_memory(address + 4, &0xeaff_fffdu32.to_le_bytes())
                .unwrap();
        }
        let cp = |crn| arm::Coprocessor {
            cp: 15,
            crn,
            crm: 0,
            opc1: 0,
            opc2: 0,
            secure: 0,
            wide: false,
        };
        core.coprocessor(cp(3), Some(1)).unwrap();
        core.coprocessor(cp(1), Some(0x0080_0001)).unwrap();
        for (ttbr, expected) in [(0x4000, 20), (0x8000, 60), (0x4000, 80)] {
            core.coprocessor(cp(2), Some(ttbr)).unwrap();
            core.set_loop_window(true).unwrap();
            core.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(40),
            })
            .unwrap();
            assert_eq!(core.instruction_progress(), Some(40));
            let mut bytes = [0; 4];
            core.read_register(arm::CORE[0], &mut bytes).unwrap();
            assert_eq!(u32::from_le_bytes(bytes), expected);
        }
        assert_eq!(core.shared.contexts.borrow().len(), 2);
        assert_eq!(core.shared.memory_flushes.get(), 0);

        // Rewrite a live table entry without changing TTBR, then return to
        // the identical virtual PC. The former code must not be reused.
        core.write_memory(0x4000, &0x0010_0c02u32.to_le_bytes())
            .unwrap();
        core.set_loop_window(true).unwrap();
        core.run(Run {
            begin: 0x1000,
            until: None,
            watchdog_us: 0,
            instructions: Some(40),
        })
        .unwrap();
        assert_eq!(unsafe { ffi::dynarmic_get_reg(core.inst, 0) }, 120);
        assert_eq!(core.shared.contexts.borrow().len(), 2);
        assert_eq!(core.shared.memory_flushes.get(), 1);
    }
    #[test]
    fn blocks_sharing_a_page_follow_each_rewrite_of_its_descriptor() {
        let core = Core::new(Model::CortexA7).unwrap();
        core.map_zeroed(0, 0x102000, 7).unwrap();
        // Two blocks in one page branch to each other: add r0, then add r1.
        for (base, step) in [(0x1000, 1u32), (0x101000, 2)] {
            for (offset, word) in [
                (0, 0xe280_0000 | step),
                (4, 0xea00_003d),
                (0x100, 0xe281_1000 | step),
                (0x104, 0xeaff_ffbd),
            ] {
                core.write_memory(base + offset, &u32::to_le_bytes(word))
                    .unwrap();
            }
        }
        let cp = |crn| arm::Coprocessor {
            cp: 15,
            crn,
            crm: 0,
            opc1: 0,
            opc2: 0,
            secure: 0,
            wide: false,
        };
        core.coprocessor(cp(3), Some(1)).unwrap();
        core.coprocessor(cp(2), Some(0x4000)).unwrap();
        core.coprocessor(cp(1), Some(0x0080_0001)).unwrap();
        // Each rewrite of the live section entry must drop both blocks,
        // including the one translated after the first block of the page.
        for (section, expected, flushes) in [
            (0x0000_0c02u32, 10, 0),
            (0x0010_0c02, 30, 1),
            (0x0000_0c02, 40, 2),
        ] {
            core.write_memory(0x4000, &section.to_le_bytes()).unwrap();
            core.set_loop_window(true).unwrap();
            core.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(40),
            })
            .unwrap();
            assert_eq!(core.instruction_progress(), Some(40));
            for register in [0, 1] {
                assert_eq!(
                    unsafe { ffi::dynarmic_get_reg(core.inst, register) },
                    expected
                );
            }
            assert_eq!(core.shared.memory_flushes.get(), flushes);
        }
    }

    #[test]
    fn section_translation_reuses_one_descriptor_and_checks_rewrites() {
        let core = Core::new(Model::CortexA7).unwrap();
        core.map_zeroed(0, 0x20_3000, 7).unwrap();
        let cp = |crn| arm::Coprocessor {
            cp: 15,
            crn,
            crm: 0,
            opc1: 0,
            opc2: 0,
            secure: 0,
            wide: false,
        };
        core.coprocessor(cp(3), Some(1)).unwrap();
        core.coprocessor(cp(1), Some(0x0080_0001)).unwrap();
        core.coprocessor(cp(2), Some(0x4000)).unwrap();
        let descriptor = |word: u32| core.write_memory(0x4800, &word.to_le_bytes()).unwrap();
        let physical = |address, access| match core.shared.native_access(address, 4, access) {
            Some(NativeAccess::Ram(_, physical)) => Some(physical),
            _ => None,
        };

        descriptor(0x0010_0c02);
        assert_eq!(physical(0x2000_0100, Access::Read), Some(0x0010_0100));
        assert_eq!(physical(0x2000_1100, Access::Read), Some(0x0010_1100));
        assert_eq!(physical(0x2010_0100, Access::Read), None);
        assert_eq!(
            core.shared.native_sections[0]
                .iter()
                .filter(|slot| slot.get().is_some())
                .count(),
            1,
        );

        // A live table write must invalidate existing pages and any new
        // page lookup through the same section, even before the next run.
        descriptor(0x0020_0c12);
        assert_eq!(physical(0x2000_0100, Access::Read), Some(0x0020_0100));
        assert_eq!(physical(0x2000_2100, Access::Read), Some(0x0020_2100));
        assert_eq!(physical(0x2000_2100, Access::Fetch), None);
        descriptor(0);
        assert_eq!(physical(0x2000_0100, Access::Read), None);
    }

    #[test]
    fn a_kept_fetch_answers_only_what_the_page_cache_would() {
        let core = Core::new(Model::CortexA7).unwrap();
        core.map_zeroed(0, 0x20_3000, 7).unwrap();
        core.map_zeroed(0x40_0000, 0x1000, 3).unwrap();
        let cp = |crn| arm::Coprocessor {
            cp: 15,
            crn,
            crm: 0,
            opc1: 0,
            opc2: 0,
            secure: 0,
            wide: false,
        };
        // Every fetch, kept or not, must agree with the page cache's own
        // answer, and a kept one must be an entry the cache already held.
        let check = |address: u32, kept: bool| {
            let fast = core.shared.kept_fetch_word(address);
            assert_eq!(fast.is_some(), kept, "{address:#x}");
            let full = match core.shared.native_access(address, 4, Access::Fetch) {
                Some(NativeAccess::Ram(pointer, _)) => Some(pointer.cast_const().cast()),
                _ => None,
            };
            if kept {
                assert_eq!(fast, full, "{address:#x}");
            }
            assert_eq!(
                core.shared.fetch_with_cached_page(address),
                core.shared.fetch(address),
                "{address:#x}"
            );
            full
        };
        // Translation off: the first fetch fills the cache, later ones keep it.
        assert!(check(0x1000, false).is_some());
        assert!(check(0x1004, true).is_some());
        assert!(check(0x1ffc, true).is_some());
        // A word across the page end is never kept.
        assert!(core.shared.kept_fetch_word(0x1ffe).is_none());
        // Memory without execute permission is not fetched from the cache.
        assert!(check(0x40_0000, false).is_none());
        assert!(check(0x40_0000, false).is_none());
        // A mapping change starts a generation: nothing is kept across it.
        core.map_zeroed(0x50_0000, 0x1000, 7).unwrap();
        assert!(check(0x1004, false).is_some());
        assert!(check(0x1008, true).is_some());

        // Translation on, one section at 0x2000_0000.
        core.coprocessor(cp(3), Some(1)).unwrap();
        core.coprocessor(cp(1), Some(0x0080_0001)).unwrap();
        core.coprocessor(cp(2), Some(0x4000)).unwrap();
        core.shared.mapping_changed();
        let descriptor = |word: u32| core.write_memory(0x4800, &word.to_le_bytes()).unwrap();
        descriptor(0x0010_0c02);
        core.write_memory(0x10_0100, &0x1234_5678u32.to_le_bytes())
            .unwrap();
        core.write_memory(0x20_0100, &0x9abc_def0u32.to_le_bytes())
            .unwrap();
        assert!(check(0x2000_0100, false).is_some());
        assert!(check(0x2000_0100, true).is_some());
        assert_eq!(
            core.shared.fetch_with_cached_page(0x2000_0100),
            Ok(Ok(0x1234_5678))
        );
        // A rewritten descriptor is seen at the next fetch: another frame,
        // then no execution, then no mapping.
        descriptor(0x0020_0c02);
        assert!(check(0x2000_0100, false).is_some());
        assert_eq!(
            core.shared.fetch_with_cached_page(0x2000_0100),
            Ok(Ok(0x9abc_def0))
        );
        assert!(check(0x2000_0104, true).is_some());
        descriptor(0x0020_0c12);
        assert!(check(0x2000_0100, false).is_none());
        descriptor(0);
        assert!(check(0x2000_0100, false).is_none());
        assert!(matches!(
            core.shared.fetch_with_cached_page(0x2000_0100),
            Ok(Err(_))
        ));
    }

    #[test]
    fn a_flush_is_skipped_only_while_nothing_is_due() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 0x1000, 7).unwrap();
        for i in 0..4 {
            cpu.write_memory(0x1000 + i * 4, &0xe280_0001u32.to_le_bytes())
                .unwrap(); // add r0, r0, #1
        }
        cpu.write_memory(0x1010, &0xeaff_fffeu32.to_le_bytes())
            .unwrap(); // b .
        let run = || {
            cpu.set_loop_window(true).unwrap();
            cpu.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(4),
            })
            .unwrap();
            cpu.reg(0)
        };
        assert_eq!(run(), 4);
        let flushes = cpu.shared.memory_flushes.get();
        assert!(!cpu.shared.flush_is_due());
        cpu.shared.flush_changed_code(false);
        assert_eq!(cpu.shared.memory_flushes.get(), flushes);
        // A write to a translated word is reported and the next flush takes
        // it, so the run after it executes the new word.
        cpu.write_memory(0x1004, &0xe280_0010u32.to_le_bytes())
            .unwrap(); // add r0, r0, #16
        assert!(cpu.shared.flush_is_due());
        cpu.shared.flush_changed_code(false);
        assert_eq!(cpu.shared.memory_flushes.get(), flushes + 1);
        assert!(!cpu.shared.flush_is_due());
        assert_eq!(run(), 4 + 3 + 16);
        // A flush that is not due still reads a context when asked to.
        let control = cpu.shared.control_flushes.get();
        cpu.shared.mmu_context.set(None);
        assert!(!cpu.shared.flush_is_due());
        cpu.shared.flush_changed_code(true);
        assert_eq!(cpu.shared.control_flushes.get(), control + 1);
    }

    #[test]
    fn cached_loop_proof_checks_changed_instructions() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 4096, 7).unwrap();
        cpu.write_memory(0x1004, &0xe250_0001u32.to_le_bytes())
            .unwrap(); // subs r0, r0, #1
        cpu.write_memory(0x1008, &0xaaff_fffcu32.to_le_bytes())
            .unwrap(); // bge 0x1000
        for value in [1u32, 1, 2] {
            cpu.write_memory(0x1000, &(0xe3a0_1000u32 | value).to_le_bytes())
                .unwrap();
            cpu.write_register(arm::CORE[0], &5u32.to_le_bytes())
                .unwrap();
            cpu.set_loop_window(true).unwrap();
            let skipped = cpu.loops.skipped.get();
            cpu.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(18),
            })
            .unwrap();
            assert_eq!(cpu.instruction_progress(), Some(18));
            assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 1) }, value);
            assert!(cpu.loops.skipped.get() > skipped);
        }
    }

    #[test]
    fn a_self_branch_can_only_use_the_current_instruction_budget() {
        use fujimod_emulator_cpu::loops::LoopMode;

        // B to itself, and BNE to itself: a Cortex-A7 resets with Z set.
        for (word, condition) in [(0xeaff_fffeu32, true), (0x1aff_fffe, false)] {
            let run = |mode| {
                let cpu = Core::new(Model::CortexA7).unwrap();
                cpu.map_zeroed(0x1000, 4096, 7).unwrap();
                cpu.write_memory(0x1000, &word.to_le_bytes()).unwrap();
                for address in (0x1004..0x1200).step_by(4) {
                    cpu.write_memory(address, &0xe280_0001u32.to_le_bytes())
                        .unwrap(); // add r0, r0, #1
                }
                cpu.set_armv7a_owner_exclusives(true).unwrap();
                cpu.set_loop_mode(mode).unwrap();
                cpu.set_loop_window(true).unwrap();
                cpu.run(Run {
                    begin: 0x1000,
                    until: None,
                    watchdog_us: 0,
                    instructions: Some(97),
                })
                .unwrap();
                assert_eq!(cpu.instruction_progress(), Some(97));
                (
                    cpu.snapshot(None).unwrap().export().unwrap(),
                    cpu.loops.skipped.get(),
                )
            };
            let (stepped, no_skips) = run(LoopMode::Disabled);
            let (accelerated, skips) = run(LoopMode::Accelerate);
            assert_eq!(accelerated, stepped);
            assert_eq!(no_skips, 0);
            assert_eq!(skips, if condition { 97 } else { 0 });
        }
    }

    #[test]
    fn a_two_instruction_countdown_exits_at_the_same_instruction() {
        use fujimod_emulator_cpu::loops::LoopMode;

        let run = |mode| {
            let cpu = Core::new(Model::CortexA7).unwrap();
            cpu.map_zeroed(0x1000, 4096, 7).unwrap();
            for (address, word) in [
                (0x1000, 0xe250_0001u32), // subs r0, r0, #1
                (0x1004, 0x1aff_fffd),    // bne 0x1000
                (0x1008, 0xe3a0_1005),    // mov r1, #5
            ] {
                cpu.write_memory(address, &word.to_le_bytes()).unwrap();
            }
            cpu.write_register(arm::CORE[0], &100u32.to_le_bytes())
                .unwrap();
            cpu.set_armv7a_owner_exclusives(true).unwrap();
            cpu.set_loop_mode(mode).unwrap();
            cpu.set_loop_window(true).unwrap();
            cpu.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(201),
            })
            .unwrap();
            assert_eq!(cpu.instruction_progress(), Some(201));
            assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 0) }, 0);
            assert_eq!(unsafe { ffi::dynarmic_get_reg(cpu.inst, 1) }, 5);
            (
                cpu.snapshot(None).unwrap().export().unwrap(),
                cpu.loops.skipped.get(),
            )
        };
        let (plain, _) = run(LoopMode::Disabled);
        let (fast, skipped) = run(LoopMode::Accelerate);
        assert_eq!(plain, fast);
        assert!(skipped > 100);
    }

    #[test]
    fn cortex_a7_resets_with_asynchronous_aborts_masked() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        assert_eq!(cpu.cpsr() & 0x1ff, 0x1d3);
    }

    #[test]
    fn cortex_a7_resets_with_z_set() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        assert_eq!(cpu.cpsr(), 0x4000_01d3);
    }

    #[test]
    fn unmapping_a_page_of_a_device_window_keeps_the_offsets_around_it() {
        unsafe fn page_of(offset: u64, _: u32, _: *mut c_void) -> u64 {
            0x100 + (offset >> 12)
        }
        unsafe fn ignore(_: u64, _: u32, _: u64, _: *mut c_void) {}
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 0x1000, 7).unwrap();
        unsafe {
            cpu.map_mmio(
                0x10000,
                0x4000,
                Mmio {
                    read: page_of,
                    write: ignore,
                    data: std::ptr::null_mut(),
                },
            )
            .unwrap();
        }
        let access = |address| cpu.shared.native_access(address, 4, Access::Read);
        assert!(matches!(access(0x1000), Some(NativeAccess::Ram(..))));
        assert!(matches!(access(0x11000), Some(NativeAccess::Mmio(..))));
        assert_eq!(cpu.shared.recent_ram[0].get().unwrap().page, 1);
        assert_eq!(cpu.shared.recent_device[0].get().unwrap().page, 0x11);
        assert!(access(0x11fff).is_none());
        assert!(cpu.unmap(0x11800, 0x800).is_err());
        cpu.unmap(0x11000, 0x1000).unwrap();
        assert!(access(0x11000).is_none());
        let mut byte = [0];
        assert!(cpu.read_memory(0x11000, &mut byte).is_err());
        for (address, page) in [(0x10000u64, 0u8), (0x12000, 2), (0x13ffc, 3)] {
            cpu.read_memory(address, &mut byte).unwrap();
            assert_eq!(byte[0], page, "{address:#x}");
        }
        cpu.map_zeroed(0x11000, 0x1000, 3).unwrap();
        assert!(matches!(access(0x11000), Some(NativeAccess::Ram(..))));
        assert!(
            cpu.shared
                .native_access(0x11000, 4, Access::Fetch)
                .is_none()
        );
        // ldr r0, [r1]; ldr r2, [r3]: the guest sees the device offset too.
        cpu.write_memory(0x1000, &0xe591_0000u32.to_le_bytes())
            .unwrap();
        cpu.write_memory(0x1004, &0xe593_2000u32.to_le_bytes())
            .unwrap();
        cpu.set_reg(1, 0x13000);
        cpu.set_reg(3, 0x11000);
        cpu.run(Run {
            begin: 0x1000,
            until: None,
            watchdog_us: 0,
            instructions: Some(2),
        })
        .unwrap();
        assert_eq!(cpu.reg(0), 0x103);
        assert_eq!(cpu.reg(2), 0);
    }

    struct Entries {
        cpu: *const Core,
        seen: Vec<u64>,
        stop_at: Option<u64>,
    }

    unsafe fn record_entry(pc: u64, _: u32, data: *mut c_void) {
        let entries = unsafe { &mut *data.cast::<Entries>() };
        entries.seen.push(pc);
        if entries.stop_at == Some(pc) {
            unsafe { (*entries.cpu).stop_before_instruction() }.unwrap();
        }
    }

    struct ProgressEntries {
        cpu: *const Core,
        progress: Vec<u64>,
        stop_at: Option<u64>,
    }

    unsafe fn record_progress(pc: u64, _: u32, data: *mut c_void) {
        let entries = unsafe { &mut *data.cast::<ProgressEntries>() };
        entries
            .progress
            .push(unsafe { (*entries.cpu).instruction_progress().unwrap() });
        if entries.stop_at == Some(pc) {
            unsafe { (*entries.cpu).stop_before_instruction() }.unwrap();
        }
    }

    /// Eight `add r0, r0, #1` at 0x1000 and a hook on 0x1010.
    fn watched_adds(entries: &mut Entries) -> Box<Core> {
        let cpu = Box::new(Core::new(Model::CortexA7).unwrap());
        cpu.map_zeroed(0x1000, 0x1000, 7).unwrap();
        for i in 0..8 {
            cpu.write_memory(0x1000 + i * 4, &0xe280_0001u32.to_le_bytes())
                .unwrap();
        }
        entries.cpu = &*cpu;
        unsafe {
            cpu.install_hook(Hook::Instruction {
                callback: record_entry,
                data: (entries as *mut Entries).cast(),
                range: HookRange::Inclusive {
                    begin: 0x1010,
                    end: 0x1010,
                },
            })
        }
        .unwrap();
        cpu.set_loop_window(true).unwrap();
        cpu
    }

    #[test]
    fn a_watched_range_lists_its_halfword_entries() {
        let mut entries = Entries {
            cpu: std::ptr::null(),
            seen: vec![],
            stop_at: None,
        };
        let cpu = Box::new(Core::new(Model::CortexA7).unwrap());
        cpu.map_zeroed(0x1000, 0x1000, 7).unwrap();
        for i in 0..8 {
            cpu.write_memory(0x1000 + i * 4, &0xe280_0001u32.to_le_bytes())
                .unwrap();
        }
        entries.cpu = &*cpu;
        let hook = unsafe {
            cpu.install_hook(Hook::Instruction {
                callback: record_entry,
                data: (&mut entries as *mut Entries).cast(),
                range: HookRange::Inclusive {
                    begin: 0x1003,
                    end: 0x100c,
                },
            })
        }
        .unwrap();
        // Thumb entries would sit at the halfwords between the words.
        assert!(cpu.shared.prepare_watches());
        assert_eq!(
            cpu.shared.watched.borrow().as_ref().unwrap().as_deref(),
            Some(&[0x1004u32, 0x1006, 0x1008, 0x100a, 0x100c][..])
        );
        // ARM code still exits at, and observes, only its own entries.
        cpu.set_loop_window(true).unwrap();
        cpu.run(Run {
            begin: 0x1000,
            until: None,
            watchdog_us: 0,
            instructions: Some(8),
        })
        .unwrap();
        assert_eq!(cpu.reg(0), 8);
        assert_eq!(entries.seen, [0x1004, 0x1008, 0x100c]);

        cpu.remove_hook(hook).unwrap();
        assert!(cpu.shared.watched.borrow().is_none());
        cpu.set_loop_window(true).unwrap();
        cpu.run(Run {
            begin: 0x1000,
            until: None,
            watchdog_us: 0,
            instructions: Some(8),
        })
        .unwrap();
        assert_eq!(*cpu.shared.watched.borrow(), Some(Some(vec![])));
        assert_eq!(cpu.reg(0), 16);
        assert_eq!(entries.seen, [0x1004, 0x1008, 0x100c]);
    }

    #[test]
    fn a_few_watched_entries_keep_native_batches() {
        let mut entries = Entries {
            cpu: std::ptr::null(),
            seen: vec![],
            stop_at: None,
        };
        let cpu = watched_adds(&mut entries);
        cpu.run(Run {
            begin: 0x1000,
            until: None,
            watchdog_us: 0,
            instructions: Some(8),
        })
        .unwrap();
        assert_eq!(cpu.reg(0), 8);
        assert_eq!(entries.seen, [0x1010]);
        assert_eq!(
            cpu.shared.watched.borrow().as_ref().unwrap().as_deref(),
            Some(&[0x1010u32][..])
        );
        // A hook over every instruction still steps each one.
        assert!(cpu.shared.prepare_watches());
        unsafe {
            cpu.install_hook(Hook::Instruction {
                callback: record_entry,
                data: (&mut entries as *mut Entries).cast(),
                range: HookRange::All,
            })
        }
        .unwrap();
        assert!(!cpu.shared.prepare_watches());
    }

    #[test]
    fn every_observer_of_an_entry_runs_until_one_stops() {
        for stopper in [None, Some(1)] {
            let mut first = Entries {
                cpu: std::ptr::null(),
                seen: vec![],
                stop_at: None,
            };
            let cpu = watched_adds(&mut first);
            // More observers of the same entry than the inline slots hold.
            let mut more: Vec<Box<Entries>> = (0..5)
                .map(|index| {
                    Box::new(Entries {
                        cpu: &*cpu,
                        seen: vec![],
                        stop_at: (stopper == Some(index)).then_some(0x1010),
                    })
                })
                .collect();
            for entries in &mut more {
                unsafe {
                    cpu.install_hook(Hook::Instruction {
                        callback: record_entry,
                        data: (&mut **entries as *mut Entries).cast(),
                        range: HookRange::Inclusive {
                            begin: 0x1000,
                            end: 0x1010,
                        },
                    })
                }
                .unwrap();
            }
            cpu.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(8),
            })
            .unwrap();
            assert_eq!(first.seen, [0x1010]);
            for (index, entries) in more.iter().enumerate() {
                let observed = stopper.is_none_or(|stopper| index <= stopper);
                assert_eq!(
                    entries.seen.last() == Some(&0x1010),
                    observed,
                    "observer {index}"
                );
            }
        }
    }

    #[test]
    fn a_budget_shorter_than_the_block_runs_blocks_of_one() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 0x1000, 7).unwrap();
        for i in 0..8 {
            cpu.write_memory(0x1000 + i * 4, &0xe280_0001u32.to_le_bytes())
                .unwrap();
        }
        cpu.write_memory(0x1020, &0xeaff_fffeu32.to_le_bytes())
            .unwrap();
        cpu.set_loop_window(true).unwrap();
        cpu.run(Run {
            begin: 0x1000,
            until: None,
            watchdog_us: 0,
            instructions: Some(5),
        })
        .unwrap();
        assert_eq!(cpu.instruction_progress(), Some(5));
        assert_eq!((cpu.reg(0), cpu.reg(15)), (5, 0x1014));
        // The eight-entry block does not fit, so the run executes all five
        // as blocks of one instruction in a second native batch, steps
        // none, and leaves ordinary blocks to the next run.
        assert_eq!(cpu.shared.native_attempts.get(), 2);
        assert_eq!(cpu.shared.single_block_tails.get(), 1);
        assert_eq!(cpu.shared.plain_steps.get(), 0);
        assert!(!cpu.shared.single_blocks.get());
        cpu.set_loop_window(true).unwrap();
        cpu.run(Run {
            begin: 0x1014,
            until: None,
            watchdog_us: 0,
            instructions: Some(4),
        })
        .unwrap();
        assert_eq!((cpu.reg(0), cpu.reg(15)), (8, 0x1020));
    }

    /// Every memory access adds a slow path after the block, which an AArch64
    /// host reaches with a test-and-branch of 32 KiB range.
    #[test]
    fn a_long_run_of_memory_accesses_translates() {
        const RUN: usize = 1024;
        for (word, width) in [
            (0xe480_1004u32, 4u32), // str r1, [r0], #4
            (0xe0c0_10b2, 2),       // strh r1, [r0], #2
            (0xe490_1004, 4),       // ldr r1, [r0], #4
            (0xe0c0_20f8, 8),       // strd r2, r3, [r0], #8
        ] {
            let cpu = Core::new(Model::CortexA7).unwrap();
            // The run ends on a fetch of the word after it.
            cpu.map_zeroed(0x1000, 0x2000, 7).unwrap();
            cpu.map_zeroed(0x1_0000, 0x1_0000, 7).unwrap();
            let code = [word.to_le_bytes(); RUN].concat();
            cpu.write_memory(0x1000, &code).unwrap();
            cpu.write_register(arm::CORE[0], &0x1_0000u32.to_le_bytes())
                .unwrap();
            cpu.set_loop_window(true).unwrap();
            cpu.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(RUN),
            })
            .unwrap();
            assert_eq!(cpu.reg(0), 0x1_0000 + RUN as u32 * width, "{word:#x}");
        }
    }

    /// A Cortex-A7 in Supervisor mode with ARM code that enters `thumb`
    /// at 0x1008, RAM at 0x2000 in r2 and a device at 0x8000_0000 in r6.
    fn thumb_core(thumb: &[u16]) -> Core {
        unsafe fn read(_: u64, _: u32, _: *mut c_void) -> u64 {
            0x1234
        }
        unsafe fn write(_: u64, _: u32, _: u64, _: *mut c_void) {}
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 0x2000, 7).unwrap();
        unsafe {
            cpu.map_mmio(
                0x8000_0000,
                0x1000,
                Mmio {
                    read,
                    write,
                    data: std::ptr::null_mut(),
                },
            )
        }
        .unwrap();
        // add r0, pc, #1; bx r0
        let mut code: Vec<u8> = [0xe28f_0001u32, 0xe12f_ff10]
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect();
        code.extend(thumb.iter().flat_map(|half| half.to_le_bytes()));
        cpu.write_memory(0x1000, &code).unwrap();
        cpu.write_register(arm::CPSR, &0x1d3u32.to_le_bytes())
            .unwrap();
        cpu.set_reg(2, 0x2000);
        cpu.set_reg(6, 0x8000_0000);
        cpu.set_reg(13, 0x2800);
        cpu
    }

    /// Run `cpu` from 0x1000 in translated blocks; the Thumb instructions
    /// that took the step path and the native runs.
    fn thumb_steps(cpu: &Core, instructions: usize) -> (u64, u64) {
        cpu.set_loop_window(true).unwrap();
        cpu.run(Run {
            begin: 0x1000,
            until: None,
            watchdog_us: 0,
            instructions: Some(instructions),
        })
        .unwrap();
        (
            cpu.shared.thumb_steps.get(),
            cpu.shared.native_attempts.get(),
        )
    }

    #[test]
    fn a_thumb_loop_runs_in_translated_blocks() {
        let cpu = thumb_core(&[
            0x2000, // movs r0, #0
            0xf240, 0x31e8, // movw r1, #1000
            0x6813, // 0x100e again: ldr r3, [r2]
            0x181b, // adds r3, r3, r0
            0x6013, // str r3, [r2]
            0x3001, // adds r0, #1
            0x4288, // cmp r0, r1
            0xd1f9, // bne again
            0xe7fe, // b .
        ]);
        // Two ARM instructions, two before the loop and its 1000 passes.
        let (steps, native) = thumb_steps(&cpu, 4 + 6000);
        assert_eq!((cpu.reg(0), cpu.reg(15)), (1000, 0x101a));
        assert_eq!(cpu.instruction_progress(), Some(6004));
        // One native run does it all: nothing is stepped, and the last
        // block ends the run with its budget.
        assert_eq!((steps, native), (0, 1));
    }

    #[test]
    fn a_thumb_block_steps_only_what_the_step_path_owns() {
        let cpu = thumb_core(&[
            0xb407, // push {r0, r1, r2}
            0x3101, // adds r1, #1
            0xf3ef, 0x8300, // mrs r3, cpsr: the step path
            0x3101, // adds r1, #1
            0x6834, // ldr r4, [r6]: a device, replayed in a step
            0x3101, // adds r1, #1
            0xbf18, // it ne
            0x6095, // strne r5, [r2, #8]
            0xbc07, // pop {r0, r1, r2}
            0xe9d2, 0x7800, // ldrd r7, r8, [r2]: the step path
            0x3101, // adds r1, #1
            0xe7fe, // b .
        ]);
        let (steps, _) = thumb_steps(&cpu, 2 + 11);
        assert_eq!(cpu.reg(15), 0x1022);
        assert_eq!((cpu.reg(1), cpu.reg(4)), (1, 0x1234));
        // The three, and the last instruction of the budget.
        assert_eq!(steps, 4);
        // Both multiple transfers were preflighted: the store by the guard
        // callback, the load from mapped RAM by the guard's inline check.
        assert_eq!(cpu.shared.guarded_transfer_calls.get(), 1);
    }

    #[test]
    fn an_instruction_the_translator_refuses_takes_the_step_path() {
        let cpu = thumb_core(&[
            0x3101, // adds r1, #1
            0x3101, // adds r1, #1
            0xf04f, 0x0f07, // mov.w pc, #7: unpredictable, a block cannot hold it
            0x3101, // adds r1, #1
            0xe7fe, // b .
        ]);
        cpu.set_loop_window(true).unwrap();
        let error = cpu
            .run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(2 + 5),
            })
            .unwrap_err();
        // The block ended before the word with both additions retired, and
        // the step path refused it there.
        assert_eq!(
            error.to_string(),
            "unpredictable Thumb instruction 0xf04f0f07 at 0x0000100c"
        );
        assert_eq!((cpu.reg(1), cpu.reg(15)), (2, 0x100c));
        assert_eq!(cpu.shared.thumb_steps.get(), 1);
    }

    #[test]
    fn a_budget_inside_a_thumb_block_steps_its_tail() {
        let cpu = thumb_core(&[0x3101; 16]); // adds r1, #1
        // The 16 additions are one block, which does not fit after the two
        // ARM instructions: the run steps the five that do.
        let (steps, native) = thumb_steps(&cpu, 2 + 5);
        assert_eq!((cpu.reg(1), cpu.reg(15)), (5, 0x1012));
        assert_eq!((steps, native), (5, 1));
        assert_eq!(cpu.instruction_progress(), Some(7));
    }

    #[test]
    fn a_thumb_budget_steps_and_resumes_inside_an_it_block() {
        let cpu = thumb_core(&[
            0xbf1f, // itttt ne (Z is clear)
            0x3101, // addne r1, #1
            0x3102, // addne r1, #2
            0x3104, // addne r1, #4
            0x3108, // addne r1, #8
            0xe7fe, // b .
        ]);
        let (steps, _) = thumb_steps(&cpu, 2 + 1);
        assert_eq!(cpu.reg(15), 0x100a);
        assert_eq!(cpu.cpsr() & athumb::IT, 0x0600_1c00);
        let resume = || {
            cpu.set_loop_window(true).unwrap();
            cpu.run(Run {
                begin: u64::from(cpu.reg(15)),
                until: None,
                watchdog_us: 0,
                instructions: Some(2),
            })
            .unwrap();
            assert_eq!(cpu.instruction_progress(), Some(2));
            assert_eq!(cpu.shared.single_block_tails.get(), 0);
        };
        // Two of the four predicated additions fit. Both must step.
        resume();
        assert_eq!(cpu.shared.thumb_steps.get() - steps, 2);
        assert_eq!((cpu.reg(1), cpu.reg(15)), (3, 0x100e));
        assert_eq!(cpu.cpsr() & athumb::IT, 0x1c00);
        resume();
        assert_eq!((cpu.reg(1), cpu.reg(15)), (15, 0x1012));
        assert_eq!(cpu.cpsr() & athumb::IT, 0);
    }

    #[test]
    fn a_thumb_budget_steps_both_halves_of_a_wide_instruction_once() {
        let cpu = thumb_core(&[
            0x3101, // adds r1, #1
            0xf240, 0x31e8, // movw r1, #1000, across two aligned words
            0x3101, // adds r1, #1
            0x3101, // adds r1, #1
            0xe7fe, // b .
        ]);
        let (steps, native) = thumb_steps(&cpu, 2 + 2);
        assert_eq!((steps, native), (2, 1));
        assert_eq!(cpu.shared.single_block_tails.get(), 0);
        assert_eq!(cpu.instruction_progress(), Some(4));
        assert_eq!((cpu.reg(1), cpu.reg(15)), (1000, 0x100e));
    }

    #[test]
    fn a_watched_thumb_entry_ends_the_block_before_it() {
        let mut entries = Entries {
            cpu: std::ptr::null(),
            seen: vec![],
            stop_at: None,
        };
        let cpu = thumb_core(&[0x3101, 0x3101, 0x3101, 0x3101, 0x3101, 0xe7fe]);
        entries.cpu = &cpu;
        unsafe {
            cpu.install_hook(Hook::Instruction {
                callback: record_entry,
                data: (&raw mut entries).cast(),
                range: HookRange::Inclusive {
                    begin: 0x100c,
                    end: 0x100c,
                },
            })
        }
        .unwrap();
        let (steps, _) = thumb_steps(&cpu, 2 + 5);
        assert_eq!((cpu.reg(1), cpu.reg(15)), (5, 0x1012));
        // Only the watched addition was stepped, between two blocks.
        assert_eq!(steps, 1);
        assert_eq!(entries.seen, [0x100c]);
    }

    #[test]
    fn a_word_fill_outside_watched_entries_clears_live_reservations() {
        let mut entries = Entries {
            cpu: std::ptr::null(),
            seen: vec![],
            stop_at: None,
        };
        let (cpu, monitors, owner, peer) = owned_exclusive_core(&[
            0xe480_1004, // str r1, [r0], #4
            0xe252_2001, // subs r2, r2, #1
            0x1aff_fffc, // bne 0x1000
            0xeaff_fffe, // b .
        ]);
        entries.cpu = &cpu;
        let watch = |entries: &mut Entries, pc| unsafe {
            cpu.install_hook(Hook::Instruction {
                callback: record_entry,
                data: (entries as *mut Entries).cast(),
                range: HookRange::Inclusive { begin: pc, end: pc },
            })
        };
        let fill = || {
            for (reg, value) in [0x2000u32, 0x5a5a_5a5a, 32].into_iter().enumerate() {
                cpu.write_register(arm::CORE[reg], &value.to_le_bytes())
                    .unwrap();
            }
            {
                let mut monitors = monitors.lock().unwrap();
                monitors.load(peer, 0x2040, 4);
                monitors.load(owner, 0x3000, 4);
            }
            cpu.set_loop_window(true).unwrap();
            cpu.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(97),
            })
            .unwrap();
            let mut filled = [0; 132];
            cpu.read_memory(0x2000, &mut filled).unwrap();
            assert!(filled[..128].iter().all(|&byte| byte == 0x5a));
            assert_eq!(filled[128..], [0; 4]);
            assert_eq!(cpu.reg(15), 0x100c);
            let monitors = monitors.lock().unwrap();
            assert_eq!(monitors.reservation(peer), None);
            assert!(monitors.reservation(owner).is_some());
        };
        watch(&mut entries, 0x100c).unwrap();
        fill();
        let skipped = cpu.loops.skipped.get();
        assert!(skipped > 0);
        assert_eq!(entries.seen, [0x100c]);
        // A watched entry inside the loop sees every iteration.
        watch(&mut entries, 0x1004).unwrap();
        entries.seen.clear();
        fill();
        assert_eq!(cpu.loops.skipped.get(), skipped);
        assert_eq!(entries.seen.len(), 33);
    }

    #[test]
    fn stopping_before_a_watched_entry_leaves_it_to_the_next_run() {
        let mut entries = Entries {
            cpu: std::ptr::null(),
            seen: vec![],
            stop_at: Some(0x1010),
        };
        let cpu = watched_adds(&mut entries);
        assert!(cpu.stop_before_instruction().is_err());
        cpu.run(Run {
            begin: 0x1000,
            until: None,
            watchdog_us: 0,
            instructions: Some(8),
        })
        .unwrap();
        assert_eq!(cpu.instruction_progress(), Some(4));
        assert_eq!(cpu.reg(0), 4);
        assert_eq!(cpu.reg(15), 0x1010);
        entries.stop_at = None;
        cpu.run(Run {
            begin: 0x1010,
            until: None,
            watchdog_us: 0,
            instructions: Some(4),
        })
        .unwrap();
        assert_eq!(cpu.reg(0), 8);
        assert_eq!(entries.seen, [0x1010, 0x1010]);
    }

    #[test]
    fn observer_progress_counts_each_entered_entry_and_keeps_stop_and_budget_boundaries() {
        let mut entries = ProgressEntries {
            cpu: std::ptr::null(),
            progress: vec![],
            stop_at: Some(0x1010),
        };
        let cpu = Box::new(Core::new(Model::CortexA7).unwrap());
        cpu.map_zeroed(0x1000, 0x1000, 7).unwrap();
        for i in 0..8 {
            cpu.write_memory(0x1000 + i * 4, &0xe280_0001u32.to_le_bytes())
                .unwrap();
        }
        entries.cpu = &*cpu;
        unsafe {
            cpu.install_hook(Hook::Instruction {
                callback: record_progress,
                data: (&mut entries as *mut ProgressEntries).cast(),
                range: HookRange::All,
            })
        }
        .unwrap();

        cpu.run(Run {
            begin: 0x1000,
            until: None,
            watchdog_us: 0,
            instructions: Some(8),
        })
        .unwrap();
        assert_eq!(entries.progress, [1, 2, 3, 4, 5]);
        assert_eq!(cpu.instruction_progress(), Some(4));
        assert_eq!(cpu.reg(0), 4);
        assert_eq!(cpu.reg(15), 0x1010);

        entries.progress.clear();
        entries.stop_at = None;
        cpu.run(Run {
            begin: 0x1010,
            until: None,
            watchdog_us: 0,
            instructions: Some(4),
        })
        .unwrap();
        assert_eq!(entries.progress, [1, 2, 3, 4]);
        assert_eq!(cpu.instruction_progress(), Some(4));
        assert_eq!(cpu.reg(0), 8);
        assert_eq!(cpu.reg(15), 0x1020);
    }

    #[test]
    fn observer_progress_does_not_double_count_stepping_or_batch_accesses() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.last_progress.set(7);
        cpu.shared.thumb_stepping.set(true);
        cpu.shared.observing_entry.set(true);
        assert_eq!(cpu.instruction_progress(), Some(8));

        cpu.shared.access_progress.set(Some(13));
        assert_eq!(cpu.instruction_progress(), Some(13));
    }

    struct WindowTestMmio {
        pins: Arc<InterruptPins>,
        raise_irq: bool,
        request_stop: bool,
        fail: bool,
        calls: Arc<std::sync::atomic::AtomicU32>,
    }

    impl SharedMmio for WindowTestMmio {
        fn access(
            &self,
            _tick: u64,
            _offset: u64,
            _size: u32,
            _value: Option<u64>,
        ) -> Option<Result<u64, String>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail {
                return Some(Err("window device refused access".into()));
            }
            if self.raise_irq {
                self.pins.publish(true, false);
            }
            Some(Ok(0x1234_5678))
        }

        fn access_native(
            &self,
            _tick: u64,
            _offset: u64,
            _size: u32,
            _value: Option<u64>,
        ) -> Option<Result<(u64, bool), String>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail {
                return Some(Err("window device refused access".into()));
            }
            if self.raise_irq {
                self.pins.publish(true, false);
            }
            Some(Ok((0x1234_5678, self.request_stop)))
        }
    }

    fn window_worker_core(
        program: &[u32],
        cpsr: u32,
        raise_irq: bool,
        request_stop: bool,
        fail: bool,
    ) -> (Core, Arc<std::sync::atomic::AtomicU32>) {
        let cpu = Core::new(Model::CortexA7).unwrap();
        let domain = exclusive::Shared::default();
        cpu.enable_parallel_ram(domain, true);
        let pins = Arc::new(InterruptPins::default());
        let pause = Arc::new(std::sync::atomic::AtomicU32::new(0));
        cpu.enable_window_worker(pins.clone(), pause);
        cpu.set_guest_clock(Clock {
            now: 0,
            phase: 0,
            ratio: timeline::Ratio::new(1, 1).unwrap(),
        })
        .unwrap();
        // Vector table page (0x0000) and code page (0x1000).
        cpu.map_zeroed(0x0000, 0x2000, 7).unwrap();
        // IRQ vector at 0x0018: b .
        cpu.write_memory(0x0018, &0xeaff_fffeu32.to_le_bytes())
            .unwrap();
        for (i, word) in program.iter().enumerate() {
            cpu.write_memory(0x1000 + (i as u64) * 4, &word.to_le_bytes())
                .unwrap();
        }
        let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let mmio = Arc::new(WindowTestMmio {
            pins,
            raise_irq,
            request_stop,
            fail,
            calls: calls.clone(),
        });
        unsafe fn fallback_read(_: u64, _: u32, _: *mut c_void) -> u64 {
            panic!("inline SharedMmio should not fall back to raw MMIO read");
        }
        unsafe fn fallback_write(_: u64, _: u32, _: u64, _: *mut c_void) {
            panic!("inline SharedMmio should not fall back to raw MMIO write");
        }
        cpu.install_mmio(
            0x2000_0000,
            0x1000,
            Mmio {
                read: fallback_read,
                write: fallback_write,
                data: std::ptr::null_mut(),
            },
            None,
            Some(mmio),
        )
        .unwrap();
        cpu.set_cpsr(cpsr).unwrap();
        cpu.set_loop_window(true).unwrap();
        cpu.write_register(arm::CORE[0], &0x2000_0000u32.to_le_bytes())
            .unwrap();
        cpu.write_register(arm::CORE[1], &1u32.to_le_bytes())
            .unwrap();
        cpu.write_register(arm::CORE[2], &0u32.to_le_bytes())
            .unwrap();
        (cpu, calls)
    }

    #[test]
    fn a_thumb_device_access_replays_before_an_arm_only_inline_completion() {
        unsafe fn read(_: u64, _: u32, _: *mut c_void) -> u64 {
            0x5678
        }
        unsafe fn write(_: u64, _: u32, _: u64, _: *mut c_void) {
            unreachable!()
        }
        let cpu = thumb_core(&[0x6834, 0x3101, 0xe7fe]); // ldr r4, [r6]; adds r1, #1; b .
        let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
        cpu.install_mmio(
            0x4000,
            0x1000,
            Mmio {
                read,
                write,
                data: std::ptr::null_mut(),
            },
            None,
            Some(Arc::new(WindowTestMmio {
                pins: Arc::new(InterruptPins::default()),
                raise_irq: false,
                request_stop: true,
                fail: false,
                calls: calls.clone(),
            })),
        )
        .unwrap();
        cpu.set_reg(6, 0x4000);
        cpu.set_guest_clock(Clock {
            now: 0,
            phase: 0,
            ratio: timeline::Ratio::new(1, 1).unwrap(),
        })
        .unwrap();
        thumb_steps(&cpu, 4);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!((cpu.reg(4), cpu.reg(1), cpu.reg(15)), (0x5678, 1, 0x100c));
    }

    #[test]
    fn window_worker_inline_device_store_raising_irq_takes_irq_before_next_instruction() {
        let (cpu, calls) = window_worker_core(
            &[
                0xe580_1000, // str r1, [r0]
                0xe282_2001, // add r2, r2, #1
                0xeaff_fffe, // b .
            ],
            0x53, // SVC, IRQ enabled (I=0)
            true,
            false,
            false,
        );
        let exit = cpu
            .run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(75_000),
            })
            .unwrap();
        assert!(matches!(exit, Exit::Stopped));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(cpu.instruction_progress(), Some(1));
        assert_eq!(cpu.reg(15), 0x0018);
        assert_eq!(cpu.reg(2), 0);
        assert_eq!(cpu.exception_entries().unwrap().irq, 1);
    }

    #[test]
    fn window_worker_inline_device_store_then_cpsie_takes_irq_right_after_cpsie() {
        let (cpu, calls) = window_worker_core(
            &[
                0xe580_1000, // str r1, [r0]
                0xf108_0080, // cpsie i
                0xe282_2001, // add r2, r2, #1
                0xeaff_fffe, // b .
            ],
            0xd3, // SVC, IRQ masked (I=1)
            true,
            false,
            false,
        );
        let exit = cpu
            .run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(75_000),
            })
            .unwrap();
        assert!(matches!(exit, Exit::Stopped));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(cpu.instruction_progress(), Some(2));
        assert_eq!(cpu.reg(15), 0x0018);
        assert_eq!(cpu.reg(2), 0);
        assert_eq!(cpu.exception_entries().unwrap().irq, 1);
    }

    #[test]
    fn window_worker_inline_device_store_then_msr_cpsr_c_takes_irq_right_after_msr() {
        let (cpu, calls) = window_worker_core(
            &[
                0xe580_1000, // str r1, [r0]
                0xe121_f003, // msr cpsr_c, r3
                0xe282_2001, // add r2, r2, #1
                0xeaff_fffe, // b .
            ],
            0xd3, // SVC, IRQ masked (I=1)
            true,
            false,
            false,
        );
        cpu.write_register(arm::CORE[3], &0x53u32.to_le_bytes())
            .unwrap();
        let exit = cpu
            .run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(75_000),
            })
            .unwrap();
        assert!(matches!(exit, Exit::Stopped));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(cpu.instruction_progress(), Some(2));
        assert_eq!(cpu.reg(15), 0x0018);
        assert_eq!(cpu.reg(2), 0);
        assert_eq!(cpu.exception_entries().unwrap().irq, 1);
    }

    #[test]
    fn window_worker_inline_device_store_requesting_stop_ends_after_one_instruction() {
        let (cpu, calls) = window_worker_core(
            &[
                0xe580_1000, // str r1, [r0]
                0xe282_2001, // add r2, r2, #1
                0xeaff_fffe, // b .
            ],
            0xd3, // SVC, IRQ masked
            false,
            true,
            false,
        );
        let exit = cpu
            .run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(75_000),
            })
            .unwrap();
        assert!(matches!(exit, Exit::Stopped));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(cpu.instruction_progress(), Some(1));
        assert_eq!(cpu.reg(15), 0x1004);
        assert_eq!(cpu.reg(2), 0);
    }

    #[test]
    fn window_worker_inline_device_error_reports_without_replaying() {
        let (cpu, calls) = window_worker_core(
            &[
                0xe580_1000, // str r1, [r0]
                0xeaff_fffe, // b .
            ],
            0xd3,
            false,
            false,
            true,
        );
        let result = cpu.run(Run {
            begin: 0x1000,
            until: None,
            watchdog_us: 0,
            instructions: Some(75_000),
        });
        assert!(matches!(
            result,
            Err(ExecutionError::Backend(ref msg)) if msg.contains("window device refused access")
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn vmrs_fpexc_replay_preserves_destination_register() {
        let cpu = Core::new(Model::CortexA7).unwrap();
        cpu.map_zeroed(0x1000, 0x1000, 7).unwrap();
        // First run a valid VMRS r1, FPEXC to populate exclusive_result with a non-zero value,
        // then disable CP10 in CPACR and execute VMRS r2, FPEXC so ExecuteFpexc replays and
        // refuses as undefined; r2 must keep its original value.
        cpu.write_memory(0x1000, &0xeef8_1a10u32.to_le_bytes())
            .unwrap(); // vmrs r1, fpexc
        cpu.write_memory(0x1004, &0xeaff_fffeu32.to_le_bytes())
            .unwrap();
        cpu.write_memory(0x1008, &0xeef8_2a10u32.to_le_bytes())
            .unwrap(); // vmrs r2, fpexc
        cpu.write_memory(0x100c, &0xeaff_fffeu32.to_le_bytes())
            .unwrap();
        let cpacr = arm::Coprocessor {
            cp: 15,
            crn: 1,
            crm: 0,
            opc1: 0,
            opc2: 2,
            secure: 0,
            wide: false,
        };
        cpu.set_cpsr(0xd3).unwrap();
        cpu.coprocessor(cpacr, Some(0x00f0_0000)).unwrap(); // enable CP10/CP11
        cpu.set_fpexc(1 << 30).unwrap();
        cpu.set_loop_window(true).unwrap();
        cpu.run(Run {
            begin: 0x1000,
            until: None,
            watchdog_us: 0,
            instructions: Some(2),
        })
        .unwrap();
        assert_eq!(cpu.reg(1), 1 << 30);

        cpu.coprocessor(cpacr, Some(0)).unwrap(); // disable CP10/CP11
        cpu.write_register(arm::CORE[2], &0xdead_beefu32.to_le_bytes())
            .unwrap();
        cpu.set_loop_window(true).unwrap();
        let result = cpu.run(Run {
            begin: 0x1008,
            until: None,
            watchdog_us: 0,
            instructions: Some(2),
        });
        assert!(result.is_err());
        assert_eq!(cpu.reg(2), 0xdead_beef);
    }

    /// Runs `program` at 0x1000 for `count` instructions, natively or one host
    /// step at a time, continuing as a board does after an early return.
    /// Returns the outcome of the last run, everything a snapshot holds and
    /// how many device accesses were served inside a batch.
    fn run_like_a_board(
        model: Model,
        program: &[u32],
        count: u64,
        native: bool,
        prepare: &dyn Fn(&Core),
    ) -> (Result<u64, String>, Vec<u8>, u64) {
        let cpu = Core::new(model).unwrap();
        cpu.map_zeroed(0, 0x4000, 7).unwrap();
        cpu.set_armv7a_owner_exclusives(true).unwrap();
        let handlers = (0..8).map(|vector| (vector * 4, 0xe28a_a001u32)); // add r10, r10, #1
        let code = program
            .iter()
            .enumerate()
            .map(|(index, &word)| (0x1000 + index as u64 * 4, word));
        for (address, word) in handlers.chain(code) {
            cpu.write_memory(address, &word.to_le_bytes()).unwrap();
        }
        cpu.set_reg(15, 0x1000);
        prepare(&cpu);
        let mut executed = 0;
        let mut outcome = Ok(0);
        for _ in 0..2 * count + 2 {
            if executed == count {
                break;
            }
            cpu.set_loop_window(native).unwrap();
            let result = cpu.run(Run {
                begin: cpu.reg(15).into(),
                until: None,
                watchdog_us: 0,
                instructions: Some((count - executed) as usize),
            });
            executed += cpu.instruction_progress().unwrap();
            outcome = match result {
                Ok(Exit::Stopped) => Ok(executed),
                other => Err(format!("{other:?} after {executed}")),
            };
            if outcome.is_err() {
                break;
            }
        }
        // A snapshot wants the board to own the exclusives.
        cpu.set_armv7a_owner_exclusives(true).unwrap();
        let state = snapshot::Saved::capture(&cpu).unwrap().export().unwrap();
        (outcome, state, cpu.shared.batch_accesses.get())
    }

    #[test]
    fn device_accesses_in_a_batch_match_single_steps() {
        /// What the device saw: the access, the core's entry count, and its
        /// registers with the PC.
        type Seen = (Option<u64>, u64, u32, Option<u64>, [u32; 16]);
        struct Device {
            cpu: Cell<*const Core>,
            /// Lower the limit at every access, so each ends its batch.
            end_every_batch: bool,
            seen: RefCell<Vec<Seen>>,
        }
        impl Device {
            fn note(&self, offset: u64, size: u32, value: Option<u64>) {
                let cpu = unsafe { &*self.cpu.get() };
                let progress = cpu.instruction_progress();
                let registers = std::array::from_fn(|register| cpu.reg(register as u32));
                let seen = (progress, offset, size, value, registers);
                self.seen.borrow_mut().push(seen);
                if self.end_every_batch {
                    cpu.tighten_instruction_limit(progress.unwrap()).unwrap();
                }
                match offset {
                    0x40 => cpu
                        .tighten_instruction_limit(progress.unwrap() + 1)
                        .unwrap(),
                    // A board refreshes the limit when the pins change.
                    0x44 => {
                        cpu.set_interrupt(Interrupt::Irq, true).unwrap();
                        cpu.tighten_instruction_limit(1_000).unwrap();
                    }
                    0x48 => cpu.set_interrupt(Interrupt::Irq, false).unwrap(),
                    0x4c => cpu.stop().unwrap(),
                    // add r7, r7, #1 becomes add r7, r7, #2 after the store.
                    0x50 => {
                        let next = u64::from(cpu.reg(15)) + 4;
                        cpu.write_memory(next, &0xe287_7002u32.to_le_bytes())
                            .unwrap();
                    }
                    _ => {}
                }
            }
        }
        unsafe fn read(offset: u64, size: u32, data: *mut c_void) -> u64 {
            let device = unsafe { &*data.cast::<Device>() };
            device.note(offset, size, None);
            match offset {
                0x20 => 0x1000 + 4 * 29,
                0x28 => 0x1234_5678,
                _ => 0x8899_aabb_ccdd_eeff >> (offset & 7) & (u64::MAX >> (64 - 8 * size)),
            }
        }
        unsafe fn write(offset: u64, size: u32, value: u64, data: *mut c_void) {
            let device = unsafe { &*data.cast::<Device>() };
            device.note(offset, size, Some(value));
        }
        let program = [
            0xe598_0000u32, // ldr r0, [r8]
            0xe281_1001,    // add r1, r1, #1
            0xe5d8_2005,    // ldrb r2, [r8, #5]
            0xe1d8_30d6,    // ldrsb r3, [r8, #6]
            0xe1d8_40f8,    // ldrsh r4, [r8, #8]
            0xe1d8_50ba,    // ldrh r5, [r8, #10]
            0xe499_6004,    // ldr r6, [r9], #4
            0xe5a9_1004,    // str r1, [r9, #4]!
            0xe5c8_1003,    // strb r1, [r8, #3]
            0xe1c8_10b2,    // strh r1, [r8, #2]
            0xe898_000c,    // ldm r8, {r2, r3}
            0xe0c9_40d8,    // ldrd r4, r5, [r9], #8
            0xe1e9_40f8,    // strd r4, r5, [r9, #8]!
            0xe1c8_20d8,    // ldrd r2, r3, [r8, #8]
            0xe15b_000b,    // cmp r11, r11
            0x05b9_6004,    // ldreq r6, [r9, #4]!
            0x15b9_6004,    // ldrne r6, [r9, #4]!
            0x0598_6028,    // ldreq r6, [r8, #0x28]
            0xe0d9_60b2,    // ldrh r6, [r9], #2
            0xe588_1040,    // str r1, [r8, #0x40]: ends the run after this
            0xe598_1040,    // ldr r1, [r8, #0x40]
            0xe588_1044,    // str r1, [r8, #0x44]: raises the interrupt
            0xe281_1001,    // add r1, r1, #1
            0xe588_1048,    // str r1, [r8, #0x48]: lowers it
            0xe5d8_104c,    // ldrb r1, [r8, #0x4c]: stops the core
            0xe588_1050,    // str r1, [r8, #0x50]: changes the next word
            0xe287_7001,    // add r7, r7, #1
            0xe598_f020,    // ldr pc, [r8, #0x20]
            0xe287_7010,    // add r7, r7, #16: skipped
            0xe287_7020,    // add r7, r7, #32
        ];
        for model in [Model::CortexA7, Model::CortexR5F] {
            // Masked and open interrupts, and big-endian data.
            for cpsr in [0x1d3u32, 0x153, 0x3d3] {
                for (count, end_every_batch) in
                    (1..=program.len() as u64).flat_map(|n| [(n, false), (n, true)])
                {
                    let run = |native| {
                        let device = Device {
                            cpu: Cell::new(std::ptr::null()),
                            end_every_batch,
                            seen: RefCell::default(),
                        };
                        let result = run_like_a_board(model, &program, count, native, &|cpu| {
                            device.cpu.set(cpu);
                            let data = (&device as *const Device).cast_mut().cast();
                            let callbacks = Mmio { read, write, data };
                            unsafe { cpu.map_mmio(0x9000, 4096, callbacks) }.unwrap();
                            cpu.set_cpsr(cpsr).unwrap();
                            cpu.set_reg(8, 0x9000);
                            cpu.set_reg(9, 0x9010);
                        });
                        (result, device.seen.into_inner())
                    };
                    let (native, stepped) = (run(true), run(false));
                    assert_eq!(native.1, stepped.1, "{model:?} {cpsr:#x}, {count}");
                    assert!(count < program.len() as u64 || native.0.2 > 10);
                    assert_eq!(native.0.0, stepped.0.0, "{model:?} {cpsr:#x}, {count}");
                    assert!(
                        native.0.1 == stepped.0.1,
                        "{model:?} {cpsr:#x}: state after {count} differs"
                    );
                }
            }
        }
    }

    #[test]
    fn untranslated_runs_match_steps_at_every_budget() {
        let program = [
            0xe3a0_4004u32, // mov r4, #4
            0xe92d_4070,    // push {r4-r6, lr}
            0xe1b0_00a0,    // loop: movs r0, r0, lsr #1
            0xe0a1_1002,    // adc r1, r1, r2
            0x5583_1000,    // strpl r1, [r3]
            0x4593_2000,    // ldrmi r2, [r3]
            0xe5e3_1004,    // strb r1, [r3, #4]!
            0xe254_4001,    // subs r4, r4, #1
            0x1aff_fff8,    // bne loop
            0x08bd_8070,    // popeq {r4-r6, pc}
            0xe320_f000,    // nop
        ];
        let prepare = |owned: bool| {
            move |cpu: &Core| {
                // Only runs the board serializes interpret.
                cpu.set_armv7a_owner_exclusives(owned).unwrap();
                cpu.set_cpsr(0x1d3).unwrap();
                for (reg, value) in [(0, 0x8000_0006), (3, 0x2000), (13, 0x3000), (14, 0x1000)] {
                    cpu.set_reg(reg, value);
                }
            }
        };
        for count in 1..=140 {
            let model = Model::CortexA7;
            let stepped = run_like_a_board(model, &program, count, false, &prepare(false));
            for owned in [false, true] {
                let run = run_like_a_board(model, &program, count, true, &prepare(owned));
                assert_eq!(run.0, stepped.0, "{count} instructions, owned {owned}");
                assert!(run.1 == stepped.1, "state after {count}, owned {owned}");
            }
        }
    }

    /// Every word the interpreter accepts leaves registers, flags and memory
    /// as a single step of the JIT does, and it refuses the rest untouched.
    #[test]
    fn interpreted_instructions_match_translated_steps() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 16) as u32
        };
        // Fixed bits of each accepted form; the other bits are random.
        let forms: &[(u32, u32)] = &[
            (0x0e00_0010, 0x0000_0000), // data processing, shift by immediate
            (0x0e00_0090, 0x0000_0010), // data processing, shift by register
            (0x0e00_0000, 0x0200_0000), // data processing, immediate
            (0x0fb0_0000, 0x0300_0000), // MOVW, MOVT
            (0x0fff_0ff0, 0x016f_0f10), // CLZ
            (0x0fff_fff0, 0x012f_ff10), // BX
            (0x0fff_fff0, 0x012f_ff30), // BLX
            (0x0fe0_f0f0, 0x0000_0090), // MUL
            (0x0fe0_00f0, 0x0020_0090), // MLA
            (0x0ff0_00f0, 0x0060_0090), // MLS
            (0x0f80_00f0, 0x0080_0090), // long multiplies
            (0x0fb0_03f0, 0x06a0_0070), // extends
            (0x0fff_0ff0, 0x06bf_0f30), // REV
            (0x0fff_0ff0, 0x06bf_0fb0), // REV16
            (0x0fff_0ff0, 0x06ff_0fb0), // REVSH
            (0x0fa0_0070, 0x07a0_0050), // bit field extracts
            (0x0fe0_0070, 0x07c0_0010), // BFI, BFC
            (0x0fd0_f0f0, 0x0710_f010), // SDIV, UDIV
            (0x0e00_0000, 0x0400_0000), // word and byte transfers, immediate
            (0x0e00_0010, 0x0600_0000), // word and byte transfers, register
            (0x0e40_0ff0, 0x0000_00b0), // halfword transfers, register
            (0x0e00_00f0, 0x0000_00b0), // halfword transfers
            (0x0e00_00f0, 0x0000_00d0), // signed byte and doubleword loads
            (0x0e00_00f0, 0x0000_00f0), // signed halfword loads, doubleword stores
            (0x0e40_0000, 0x0800_0000), // multiple transfers
            (0x0e00_0000, 0x0a00_0000), // branches
            (0x0fff_ffff, 0x0320_f000), // NOP
        ];
        let core = || {
            let cpu = Core::new(Model::CortexA7).unwrap();
            cpu.map_zeroed(0x1000, 4096, 7).unwrap();
            cpu.map_zeroed(0x2000, 0x2000, 3).unwrap();
            cpu
        };
        let mut cpu = core();
        let mut accepted = vec![0u32; forms.len()];
        for round in 0..forms.len() * 1_500 {
            // A core refuses a place that keeps coming up.
            if round % 4_000 == 3_999 {
                cpu = core();
            }
            let form = round % forms.len();
            let (mask, bits) = forms[form];
            let condition = if next() & 3 == 0 { next() % 15 } else { 14 };
            let word = condition << 28 | bits | (next() & !mask & 0x0fff_ffff);
            let pc = 0x1000 + 4 * (next() % 1000);
            cpu.write_memory(pc.into(), &word.to_le_bytes()).unwrap();
            let memory: Vec<u8> = (0..0x400)
                .flat_map(|_| {
                    // Loaded words are often plausible addresses, also for the PC.
                    let value = next();
                    (if value & 3 == 0 {
                        0x1000 + (value >> 8 & 0xffc)
                    } else {
                        value
                    })
                    .to_le_bytes()
                })
                .collect();
            let registers: [u32; 15] = std::array::from_fn(|_| {
                let value = next();
                match value >> 29 {
                    0 => value & 0xff,
                    1 => 0x1000 + (value & 0xffc),
                    2..=5 => (0x2400 + (value & 0x7ff)) & !3,
                    6 => 0x2400 + (value & 0x7ff),
                    _ => value << 3,
                }
            });
            let flags = next() & 0xf000_0000 | 0xd3;
            let run = |interpret: bool| {
                cpu.write_memory(0x2400, &memory[..0xc00]).unwrap();
                for (register, value) in registers.iter().enumerate() {
                    unsafe { ffi::dynarmic_set_reg(cpu.inst, register as u32, *value) };
                }
                unsafe { ffi::dynarmic_set_reg(cpu.inst, 15, pc) };
                cpu.set_cpsr(flags).unwrap();
                let mut done = 1;
                let status = if interpret {
                    // Admit the data pages for native loads and stores.
                    cpu.shared.batching.set(true);
                    for page in [0x2000, 0x3000] {
                        let (_, NativeAccess::Ram(pointer, _)) =
                            cpu.shared.native_page(page, 4, Access::Write).unwrap()
                        else {
                            unreachable!()
                        };
                        cpu.shared.install_inline_page(page, pointer, Access::Write);
                    }
                    cpu.shared.batching.set(false);
                    done = unsafe { ffi::dynarmic_interpret(cpu.inst, 1, false) };
                    None
                } else {
                    cpu.set_loop_window(false).unwrap();
                    cpu.run(Run {
                        begin: pc.into(),
                        until: None,
                        watchdog_us: 0,
                        instructions: Some(1),
                    })
                    .err()
                    .map(|error| error.to_string())
                };
                let mut after = vec![0; 0x2000];
                cpu.read_memory(0x2000, &mut after).unwrap();
                let state: [u32; 16] = std::array::from_fn(|reg| unsafe {
                    ffi::dynarmic_get_reg(cpu.inst, reg as u32)
                });
                (
                    done,
                    status,
                    state,
                    unsafe { ffi::dynarmic_get_cpsr(cpu.inst) },
                    after,
                )
            };
            let interpreted = run(true);
            if interpreted.0 == 0 {
                let mut unchanged = [0; 16];
                unchanged[..15].copy_from_slice(&registers);
                unchanged[15] = pc;
                assert_eq!(interpreted.2, unchanged, "refused {word:#010x} at {pc:#x}");
                assert_eq!(interpreted.3, flags, "refused {word:#010x} at {pc:#x}");
                assert_eq!(interpreted.4[0x400..0x1000], memory[..0xc00]);
                continue;
            }
            accepted[form] += 1;
            let stepped = run(false);
            // A run ends on the fetch behind its last instruction, which
            // the interpreter leaves to the run as well.
            let lands = (0x1000..0x2000).contains(&interpreted.2[15]);
            assert_eq!(stepped.1.is_none(), lands, "stepped {word:#010x}");
            assert_eq!(
                interpreted.2, stepped.2,
                "{word:#010x} at {pc:#x}, {registers:x?}"
            );
            assert_eq!(
                interpreted.3, stepped.3,
                "{word:#010x} flags from {flags:#x}, {registers:x?}"
            );
            assert!(
                interpreted.4 == stepped.4,
                "{word:#010x} memory, {registers:x?}"
            );
        }
        for ((_, bits), accepted) in forms.iter().zip(accepted) {
            assert!(accepted > 40, "form {bits:#010x} ran only {accepted} times");
        }
    }
    /// Saved state counts the writes a step counts, and the plain words a
    /// batch used to finish by itself stay uncounted.
    #[test]
    fn device_stores_in_a_batch_keep_the_count_of_writes() {
        unsafe fn read(_: u64, _: u32, _: *mut c_void) -> u64 {
            0
        }
        unsafe fn write(_: u64, _: u32, _: u64, _: *mut c_void) {}
        for (store, counted) in [
            (0xe584_0000u32, false), // str r0, [r4]
            (0xe1c4_00b0, true),     // strh r0, [r4]
            (0xe5a4_0004, true),     // str r0, [r4, #4]!
        ] {
            let (cpu, monitors, owner, _) = owned_exclusive_core(&[store, 0xeaff_fffe]);
            let data = std::ptr::null_mut();
            unsafe { cpu.map_mmio(0x9000, 4096, Mmio { read, write, data }) }.unwrap();
            cpu.set_reg(4, 0x9000);
            let reservation = {
                let mut monitors = monitors.lock().unwrap();
                monitors.load(owner, 0x2000, 4);
                monitors.save(owner)
            };
            cpu.set_loop_window(true).unwrap();
            cpu.run(Run {
                begin: 0x1000,
                until: None,
                watchdog_us: 0,
                instructions: Some(8),
            })
            .unwrap();
            assert_eq!(cpu.shared.batch_accesses.get(), 1, "{store:#010x}");
            let mut monitors = monitors.lock().unwrap();
            monitors.restore(owner, reservation);
            let kept = monitors.reservation(owner).is_some();
            assert_eq!(kept, !counted, "{store:#010x}");
        }
    }
}
