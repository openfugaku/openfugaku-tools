//! Native RV32 accessory CPU: contiguous RAM and embedder MMIO windows.
//! Instruction budgets come from the owning device's virtual clock.
//!
//! [`Model::Esp32c5`] is the Espressif core: RV32IMAC with M and U modes,
//! Espressif's CLIC and custom CSRs, and `mcycle` counting one cycle per
//! retired instruction. Its interrupt lines are driven through [`Lines`].
use crate::{check, ffi};
use std::{ffi::c_void, ptr::NonNull};

/// Device registers behind the CPU's MMIO windows. Addresses are absolute.
pub trait Bus: Send {
    fn read(&mut self, address: u32, size: u32, lines: &mut Lines) -> Result<u64, String>;
    fn write(&mut self, address: u32, size: u32, value: u64, lines: &mut Lines)
    -> Result<(), String>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    /// Unicorn's SiFive U34 default (RV32GC, S and U modes).
    Generic,
    /// ESP32-C5 high-performance core with Espressif's CLIC.
    Esp32c5,
}

/// The CPU's interrupt inputs. Valid during an MMIO access and between runs.
pub struct Lines {
    uc: ffi::Engine,
    clic: bool,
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
unsafe extern "C" fn read<B: Bus>(uc: ffi::Engine, offset: u64, size: u32, data: *mut c_void) -> u64 {
    unsafe { &mut *data.cast::<Window<B>>() }
        .access(uc, |bus, lines, address| bus.read(address, size, lines), offset)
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
        |bus, lines, address| bus.write(address, size, value, lines).map(|_| 0),
        offset,
    );
}

/// RAM image and MMIO layout of an RV32 accessory.
pub struct Layout<'a> {
    pub model: Model,
    pub ram: u32,
    pub bytes: u32,
    pub image: &'a [u8],
    /// Page-aligned `(base, size)` MMIO windows routed to the [`Bus`].
    pub windows: &'a [(u32, u32)],
}

pub struct Cpu<B: Bus> {
    api: ffi::Api,
    uc: ffi::Engine,
    shared: NonNull<Shared<B>>,
    windows: Vec<NonNull<Window<B>>>,
    pc: u32,
}
// SAFETY: the engine and callback state are exclusively owned, never shared.
// The only engine operations after construction require exclusive access.
unsafe impl<B: Bus> Send for Cpu<B> {}

impl<B: Bus> Drop for Cpu<B> {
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
        let Layout { model, ram, bytes, image, windows } = layout;
        if image.is_empty() || image.len() > bytes as usize || ram.checked_add(bytes - 1).is_none()
        {
            return Err("RV32 image must fit in the specified RAM".into());
        }
        if windows.iter().any(|&(base, size)| base % 4096 != 0 || size == 0 || size % 4096 != 0) {
            return Err("RV32 MMIO windows must be whole 4 KiB pages".into());
        }
        let api = ffi::Api::linked()?;
        let mut uc = std::ptr::null_mut();
        // SAFETY: pinned unicorn.h UC_ARCH_RISCV, UC_MODE_RISCV32.
        check(&api, unsafe { (api.uc_open)(8, 1 << 2, &mut uc) })?;
        let shared = NonNull::from(Box::leak(Box::new(Shared {
            bus,
            lines: Lines { uc, clic: model == Model::Esp32c5 },
            fault: None,
            stop: api.uc_emu_stop,
        })));
        let mut cpu = Self { api, uc, shared, windows: Vec::new(), pc: ram };
        let api = &cpu.api;
        // SAFETY: Unicorn copies image bytes synchronously. Callback data
        // belongs to cpu and both callback types match unicorn.h.
        unsafe {
            if model == Model::Esp32c5 {
                // UC_CTL_CPU_MODEL = 7, UC_CPU_RISCV32_ESP32C5 = 4 (pinned
                // riscv.h), before the CPU is first used.
                check(api, (api.uc_ctl)(uc, ffi::ctl(7, 1, 1), 4i32))?;
                // mcycle counts retired instructions.
                check(api, ffi::uc_embedder_set_instruction_counter(uc, true))?;
            }
            check(api, (api.uc_mem_map)(uc, ram.into(), bytes.into(), 7))?;
            check(
                api,
                (api.uc_mem_write)(uc, ram.into(), image.as_ptr().cast(), image.len() as u64),
            )?;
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

    /// The bus and the CPU's interrupt lines, between runs.
    pub fn bus(&mut self) -> (&mut B, &mut Lines) {
        // SAFETY: callbacks run only inside run(), excluded by this borrow.
        let shared = unsafe { self.shared.as_mut() };
        (&mut shared.bus, &mut shared.lines)
    }

    pub fn pc(&self) -> u32 {
        self.pc
    }

    /// Read a general register x0..x31.
    pub fn x(&mut self, index: u32) -> Result<u32, String> {
        if index > 31 {
            return Err(format!("no RV32 register x{index}"));
        }
        let mut value = 0u32;
        let mut size = size_of::<u32>();
        // SAFETY: exclusive engine access; UC_RISCV_REG_X0 = 1 in riscv.h.
        check(&self.api, unsafe {
            (self.api.uc_reg_read2)(
                self.uc,
                1 + index as i32,
                std::ptr::from_mut(&mut value).cast(),
                &mut size,
            )
        })?;
        Ok(value)
    }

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

    pub fn run(&mut self, instructions: usize) -> Result<(), String> {
        // SAFETY: no call into Unicorn is active while checking the state.
        if let Some(reason) = &unsafe { self.shared.as_ref() }.fault {
            return Err(reason.clone());
        }
        if instructions == 0 {
            return Ok(());
        }
        let api = &self.api;
        // SAFETY: exclusive engine access. UC_RISCV_REG_PC = 190 in
        // riscv.h. Use the size-checked ABI with an RV32 destination.
        unsafe {
            let status = (api.uc_emu_start)(self.uc, self.pc.into(), u64::MAX, 0, instructions);
            let shared = self.shared.as_mut();
            if let Some(reason) = &shared.fault {
                return Err(reason.clone());
            }
            if let Err(reason) = check(api, status) {
                // Retrying from the old PC could replay partially committed I/O.
                shared.fault = Some(reason.clone());
                return Err(reason);
            }
            let mut size = size_of::<u32>();
            check(
                api,
                (api.uc_reg_read2)(
                    self.uc,
                    190,
                    std::ptr::from_mut(&mut self.pc).cast(),
                    &mut size,
                ),
            )
        }
    }
}
