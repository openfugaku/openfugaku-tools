//! Native RV32 accessory CPU: host-owned memory and embedder MMIO windows,
//! executed against a retired-instruction budget from the owner's clock.
//!
//! [`Model::Esp32c5`] is the Espressif core: RV32IMAC with M and U modes,
//! Espressif's CLIC and custom CSRs, and `mcycle` counting one cycle per
//! retired instruction. Its interrupt lines are driven through [`Lines`].
use crate::{check, ffi};
use std::{cell::UnsafeCell, ffi::c_void, ptr::NonNull, sync::Arc};

/// Unicorn protection bits.
pub const READ: u32 = 1;
pub const WRITE: u32 = 2;
pub const EXECUTE: u32 = 4;
const PAGE: u32 = 4096;

/// Host memory shared between the CPU and bus masters. The CPU and devices
/// run on one thread, so accesses never overlap in time.
#[derive(Clone)]
pub struct Memory(Arc<Backing>);

struct Backing {
    /// `u64` keeps the block aligned for the engine's direct accesses.
    words: Box<[UnsafeCell<u64>]>,
}
// SAFETY: a Memory belongs to one machine, which is only moved whole between
// threads; every access happens from the thread running that machine.
unsafe impl Send for Backing {}
unsafe impl Sync for Backing {}

impl Memory {
    pub fn new(bytes: usize, fill: u8) -> Self {
        let word = u64::from_ne_bytes([fill; 8]);
        Self(Arc::new(Backing {
            words: (0..bytes.div_ceil(8))
                .map(|_| UnsafeCell::new(word))
                .collect(),
        }))
    }
    pub fn len(&self) -> usize {
        self.0.words.len() * 8
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn at(&self, offset: usize, bytes: usize) -> Result<*mut u8, String> {
        if offset.checked_add(bytes).is_none_or(|end| end > self.len()) {
            return Err(format!(
                "host memory access {offset:#x}+{bytes:#x} exceeds {:#x}",
                self.len()
            ));
        }
        // SAFETY: the range was just checked against the allocation.
        Ok(unsafe { self.0.words.as_ptr().cast::<u8>().cast_mut().add(offset) })
    }
    pub fn read(&self, offset: usize, into: &mut [u8]) -> Result<(), String> {
        let from = self.at(offset, into.len())?;
        // SAFETY: checked range; `into` is a distinct Rust borrow.
        unsafe { std::ptr::copy_nonoverlapping(from, into.as_mut_ptr(), into.len()) };
        Ok(())
    }
    pub fn write(&self, offset: usize, from: &[u8]) -> Result<(), String> {
        let into = self.at(offset, from.len())?;
        // SAFETY: checked range; `from` is a distinct Rust borrow.
        unsafe { std::ptr::copy_nonoverlapping(from.as_ptr(), into, from.len()) };
        Ok(())
    }
}

/// Device registers behind the CPU's MMIO windows. Addresses are absolute.
pub trait Bus: Send {
    fn read(&mut self, address: u32, size: u32, lines: &mut Lines) -> Result<u64, String>;
    fn write(
        &mut self,
        address: u32,
        size: u32,
        value: u64,
        lines: &mut Lines,
    ) -> Result<(), String>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    /// Unicorn's SiFive U34 default (RV32GC, S and U modes).
    Generic,
    /// ESP32-C5 high-performance core with Espressif's CLIC.
    Esp32c5,
}

/// The CPU's interrupt inputs and clock. Valid during an MMIO access and
/// between runs.
pub struct Lines {
    uc: ffi::Engine,
    clic: bool,
    counter: unsafe extern "C" fn(ffi::Engine) -> u64,
}

/// One CLIC interrupt line as the CLIC presents it to the core.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Line {
    pub pending: bool,
    /// clicintattr: bit 0 selects hardware vectoring through mtvt.
    pub attr: u8,
    /// clicintctl: the level is bits 7:5 (NLBITS = 3).
    pub ctl: u8,
}

impl Lines {
    /// Present CLIC line `number` (1..48) to the core. A line that becomes
    /// takeable interrupts the guest at the next block boundary.
    pub fn set(&mut self, number: u32, line: Line) -> Result<(), String> {
        if !self.clic {
            return Err("this RV32 model has no CLIC".into());
        }
        // SAFETY: uc is the live engine owning these lines; the call only
        // updates CPU interrupt state and is valid inside memory callbacks.
        let status = unsafe {
            ffi::uc_embedder_riscv_clic_line(self.uc, number, line.pending, line.attr, line.ctl)
        };
        if status == 0 {
            Ok(())
        } else {
            Err(format!("CLIC line {number} rejected (uc_err {status})"))
        }
    }

    /// Instructions retired since reset, including the whole current block.
    pub fn retired(&self) -> u64 {
        // SAFETY: a counter read on the live engine.
        unsafe { (self.counter)(self.uc) }
    }

    /// End the current run at the next block boundary, so the owner can
    /// handle a deadline that just moved or a mapping that just changed.
    pub fn yield_now(&mut self) {
        // SAFETY: sets one CPU field, read by generated code at block entry.
        unsafe { ffi::uc_embedder_set_retired_limit(self.uc, 0) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    /// The retired budget was reached or a device asked to yield.
    Budget,
    /// The guest executed wait-for-interrupt.
    Halted,
}

struct Shared<B> {
    bus: B,
    lines: Lines,
    fault: Option<String>,
    stop: unsafe extern "C" fn(ffi::Engine) -> ffi::Error,
}

struct Window<B> {
    shared: NonNull<Shared<B>>,
    base: u32,
}

impl<B> Window<B> {
    fn access(
        &mut self,
        uc: ffi::Engine,
        operation: impl FnOnce(&mut B, &mut Lines, u32) -> Result<u64, String>,
        offset: u64,
    ) -> u64 {
        // SAFETY: Shared outlives every window and callbacks are synchronous.
        let shared = unsafe { self.shared.as_mut() };
        if shared.fault.is_some() {
            return 0;
        }
        let address = self.base.wrapping_add(offset as u32);
        match operation(&mut shared.bus, &mut shared.lines, address) {
            Ok(value) => value,
            Err(reason) => {
                shared.fault = Some(reason);
                // SAFETY: uc is the live engine invoking this callback.
                unsafe {
                    (shared.stop)(uc);
                }
                0
            }
        }
    }
}

// SAFETY: callbacks are synchronous and the engine holds stable boxed windows
// until uc_close. No references are held across uc_emu_start.
unsafe extern "C" fn read<B: Bus>(
    uc: ffi::Engine,
    offset: u64,
    size: u32,
    data: *mut c_void,
) -> u64 {
    unsafe { &mut *data.cast::<Window<B>>() }.access(
        uc,
        |bus, lines, address| bus.read(address, size, lines),
        offset,
    )
}
unsafe extern "C" fn write<B: Bus>(
    uc: ffi::Engine,
    offset: u64,
    size: u32,
    value: u64,
    data: *mut c_void,
) {
    unsafe { &mut *data.cast::<Window<B>>() }.access(
        uc,
        |bus, lines, address| bus.write(address, size, value, lines).map(|()| 0),
        offset,
    );
}

/// The CPU, its reset address and its MMIO windows as (base, bytes).
pub struct Layout<'a> {
    pub model: Model,
    pub reset: u32,
    pub windows: &'a [(u32, u32)],
}

pub struct Cpu<B> {
    api: ffi::Api,
    uc: ffi::Engine,
    shared: NonNull<Shared<B>>,
    windows: Vec<NonNull<Window<B>>>,
    /// Memory behind live mappings, by guest address, kept until unmapped.
    mapped: Vec<(u32, u32, Memory)>,
    pc: u32,
}
// SAFETY: the engine and callback state are exclusively owned, never shared.
// The only engine operations after construction require exclusive access.
unsafe impl<B: Bus> Send for Cpu<B> {}

impl<B> Drop for Cpu<B> {
    fn drop(&mut self) {
        // SAFETY: this handle was opened once and has no other owner.
        unsafe {
            (self.api.uc_close)(self.uc);
            // Reclaim the allocations only after the last possible callback.
            for window in self.windows.drain(..) {
                drop(Box::from_raw(window.as_ptr()));
            }
            drop(Box::from_raw(self.shared.as_ptr()));
        }
    }
}

impl<B: Bus> Cpu<B> {
    pub fn new(layout: Layout<'_>, bus: B) -> Result<Self, String> {
        let Layout {
            model,
            reset,
            windows,
        } = layout;
        if windows
            .iter()
            .any(|&(base, size)| base % PAGE != 0 || size == 0 || size % PAGE != 0)
        {
            return Err("RV32 MMIO windows must be whole 4 KiB pages".into());
        }
        let api = ffi::Api::linked()?;
        let counter = api
            .extensions
            .instruction_counter
            .ok_or("Unicorn lacks its instruction counter")?;
        let block_exits = api
            .extensions
            .set_block_exits
            .ok_or("Unicorn lacks block-entry exits")?;
        let mut uc = std::ptr::null_mut();
        // SAFETY: pinned unicorn.h UC_ARCH_RISCV, UC_MODE_RISCV32.
        check(&api, unsafe { (api.uc_open)(8, 1 << 2, &mut uc) })?;
        let shared = NonNull::from(Box::leak(Box::new(Shared {
            bus,
            lines: Lines {
                uc,
                clic: model == Model::Esp32c5,
                counter,
            },
            fault: None,
            stop: api.uc_emu_stop,
        })));
        let mut cpu = Self {
            api,
            uc,
            shared,
            windows: Vec::new(),
            mapped: Vec::new(),
            pc: reset,
        };
        let api = &cpu.api;
        // SAFETY: callback data belongs to cpu and both callback types match
        // unicorn.h.
        unsafe {
            if model == Model::Esp32c5 {
                // UC_CTL_CPU_MODEL = 7, UC_CPU_RISCV32_ESP32C5 = 4 (pinned
                // riscv.h), before the CPU is first used.
                check(api, (api.uc_ctl)(uc, ffi::ctl(7, 1, 1), 4i32))?;
            }
            // The budget: count retired instructions, test it at block entry.
            check(api, ffi::uc_embedder_set_instruction_counter(uc, true))?;
            check(api, block_exits(uc, true))?;
            check(api, ffi::uc_embedder_set_retired_limited(uc, true))?;
            for &(base, size) in windows {
                let window = NonNull::from(Box::leak(Box::new(Window { shared, base })));
                cpu.windows.push(window);
                let data = window.as_ptr().cast();
                check(
                    api,
                    (api.uc_mmio_map)(
                        uc,
                        base.into(),
                        size.into(),
                        read::<B> as *mut c_void,
                        data,
                        write::<B> as *mut c_void,
                        data,
                    ),
                )?;
            }
        }
        Ok(cpu)
    }

    /// Map `bytes` of `memory` from `offset` at guest `address`.
    pub fn map(
        &mut self,
        address: u32,
        memory: &Memory,
        offset: usize,
        bytes: u32,
        permissions: u32,
    ) -> Result<(), String> {
        let host = memory.at(offset, bytes as usize)?;
        // SAFETY: `mapped` keeps the backing alive until unmap or uc_close.
        check(&self.api, unsafe {
            (self.api.uc_mem_map_ptr)(
                self.uc,
                address.into(),
                bytes.into(),
                permissions,
                host.cast(),
            )
        })?;
        self.mapped.push((address, bytes, memory.clone()));
        Ok(())
    }

    /// Remove a mapping made by [`Self::map`], with its translations.
    pub fn unmap(&mut self, address: u32, bytes: u32) -> Result<(), String> {
        let index = self
            .mapped
            .iter()
            .position(|&(base, size, _)| base == address && size == bytes)
            .ok_or_else(|| format!("no RV32 mapping {address:#x}+{bytes:#x}"))?;
        // SAFETY: exclusive engine access between runs.
        check(&self.api, unsafe {
            (self.api.uc_mem_unmap)(self.uc, address.into(), bytes.into())
        })?;
        self.mapped.swap_remove(index);
        Ok(())
    }

    pub fn is_mapped(&self, address: u32) -> bool {
        self.mapped.iter().any(|&(base, _, _)| base == address)
    }

    /// The bus and the CPU's interrupt lines, between runs.
    pub fn bus(&mut self) -> (&mut B, &mut Lines) {
        // SAFETY: callbacks run only inside run(), excluded by this borrow.
        let shared = unsafe { self.shared.as_mut() };
        (&mut shared.bus, &mut shared.lines)
    }

    pub fn pc(&self) -> u32 {
        self.pc
    }

    /// Instructions retired since reset.
    pub fn retired(&self) -> u64 {
        // SAFETY: shared is live; this only reads the engine's counter.
        unsafe { self.shared.as_ref() }.lines.retired()
    }

    /// Read a general register x0..x31.
    pub fn x(&mut self, index: u32) -> Result<u32, String> {
        if index > 31 {
            return Err(format!("no RV32 register x{index}"));
        }
        // UC_RISCV_REG_X0 = 1 in riscv.h.
        self.register(1 + index as i32)
    }

    fn register(&mut self, id: i32) -> Result<u32, String> {
        let mut value = 0u32;
        let mut size = size_of::<u32>();
        // SAFETY: exclusive engine access and a size-checked RV32 destination.
        check(&self.api, unsafe {
            (self.api.uc_reg_read2)(
                self.uc,
                id,
                std::ptr::from_mut(&mut value).cast(),
                &mut size,
            )
        })?;
        Ok(value)
    }

    /// Read guest-visible memory between runs.
    pub fn read(&mut self, address: u32, bytes: &mut [u8]) -> Result<(), String> {
        // SAFETY: exclusive engine access; Unicorn copies synchronously.
        check(&self.api, unsafe {
            (self.api.uc_mem_read)(
                self.uc,
                address.into(),
                bytes.as_mut_ptr().cast(),
                bytes.len() as u64,
            )
        })
    }

    /// Run until `limit` instructions have retired since reset. The run ends
    /// at the first block boundary at or past the limit.
    pub fn run_until(&mut self, limit: u64) -> Result<Exit, String> {
        self.run_budget(limit, 0)
    }

    /// Bound execution at an individual instruction when an external bus
    /// edge can fall inside a translated block. The counter hook costs more
    /// than the block deadline used by normal full-system execution.
    pub fn run_until_exact(&mut self, limit: u64) -> Result<Exit, String> {
        let count = usize::try_from(limit.saturating_sub(self.retired()))
            .map_err(|_| "RV32 instruction count exceeds host range")?;
        self.run_budget(limit, count)
    }

    fn run_budget(&mut self, limit: u64, count: usize) -> Result<Exit, String> {
        // SAFETY: no call into Unicorn is active while checking the state.
        if let Some(reason) = &unsafe { self.shared.as_ref() }.fault {
            return Err(reason.clone());
        }
        if self.retired() >= limit {
            return Ok(Exit::Budget);
        }
        // SAFETY: exclusive engine access.
        let status = unsafe {
            ffi::uc_embedder_set_retired_limit(self.uc, limit);
            (self.api.uc_emu_start)(self.uc, self.pc.into(), u64::MAX, 0, count)
        };
        // UC_RISCV_REG_PC = 190 in riscv.h.
        let pc = self.register(190)?;
        // SAFETY: the run is over; no callback holds the shared state.
        let shared = unsafe { self.shared.as_mut() };
        if let Some(reason) = &mut shared.fault {
            *reason = format!("{reason} (near pc {pc:#x})");
            return Err(reason.clone());
        }
        if let Err(reason) = check(&self.api, status) {
            // Retrying from the old PC could replay partially committed I/O.
            let reason = format!("{reason} at pc {pc:#x}");
            shared.fault = Some(reason.clone());
            return Err(reason);
        }
        self.pc = pc;
        // SAFETY: reads one CPU field between runs.
        Ok(if unsafe { ffi::uc_embedder_halted(self.uc) } {
            Exit::Halted
        } else {
            Exit::Budget
        })
    }
}
