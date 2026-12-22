//! Native RV32 accessory with contiguous RAM and a single MMIO page.
//! Instruction budgets come from the owning device's virtual clock.
use crate::{check, ffi};
use std::ffi::c_void;

pub trait Registers: Send {
    fn read(&mut self, offset: u64, size: u32) -> Result<u64, String>;
    fn write(&mut self, offset: u64, size: u32, value: u64) -> Result<(), String>;
}

struct Page<R> {
    registers: R,
    fault: Option<String>,
    stop: unsafe extern "C" fn(ffi::Engine) -> ffi::Error,
}

impl<R> Page<R> {
    fn access(
        &mut self,
        uc: ffi::Engine,
        operation: impl FnOnce(&mut R) -> Result<u64, String>,
    ) -> u64 {
        if self.fault.is_some() {
            return 0;
        }
        match operation(&mut self.registers) {
            Ok(value) => value,
            Err(reason) => {
                self.fault = Some(reason);
                // SAFETY: uc is the live engine invoking this callback.
                unsafe {
                    (self.stop)(uc);
                }
                0
            }
        }
    }
}

// SAFETY: callbacks are synchronous and the engine owns a stable boxed Page<R>
// until uc_close. No page references are held across uc_emu_start.
unsafe extern "C" fn read<R: Registers>(
    uc: ffi::Engine,
    offset: u64,
    size: u32,
    data: *mut c_void,
) -> u64 {
    unsafe { &mut *data.cast::<Page<R>>() }.access(uc, |r| r.read(offset, size))
}
unsafe extern "C" fn write<R: Registers>(
    uc: ffi::Engine,
    offset: u64,
    size: u32,
    value: u64,
    data: *mut c_void,
) {
    unsafe { &mut *data.cast::<Page<R>>() }.access(uc, |r| r.write(offset, size, value).map(|_| 0));
}

pub struct Cpu<R: Registers> {
    api: ffi::Api,
    uc: ffi::Engine,
    page: Box<Page<R>>,
    pc: u32,
}
// SAFETY: the engine and callback state are exclusively owned, never shared.
// The only engine operations after construction require exclusive access.
unsafe impl<R: Registers> Send for Cpu<R> {}

impl<R: Registers> Drop for Cpu<R> {
    fn drop(&mut self) {
        // SAFETY: this handle was opened once and has no other owner.
        unsafe {
            (self.api.uc_close)(self.uc);
        }
    }
}

impl<R: Registers> Cpu<R> {
    pub fn new(
        ram: u32,
        bytes: u32,
        image: &[u8],
        mmio: u32,
        registers: R,
    ) -> Result<Self, String> {
        if image.is_empty() || image.len() > bytes as usize || ram.checked_add(bytes - 1).is_none()
        {
            return Err("RV32 image must fit in the specified RAM".into());
        }
        let api = ffi::Api::linked()?;
        let mut uc = std::ptr::null_mut();
        // SAFETY: pinned unicorn.h UC_ARCH_RISCV, UC_MODE_RISCV32.
        check(&api, unsafe { (api.uc_open)(8, 1 << 2, &mut uc) })?;
        let mut page = Box::new(Page {
            registers,
            fault: None,
            stop: api.uc_emu_stop,
        });
        let data = std::ptr::from_mut(&mut *page).cast();
        let cpu = Self {
            api,
            uc,
            page,
            pc: ram,
        };
        let api = &cpu.api;
        // SAFETY: Unicorn copies image bytes synchronously. Callback data
        // belongs to cpu and both callback types match unicorn.h.
        unsafe {
            check(api, (api.uc_mem_map)(uc, ram.into(), bytes.into(), 7))?;
            check(
                api,
                (api.uc_mem_write)(uc, ram.into(), image.as_ptr().cast(), image.len() as u64),
            )?;
            check(
                api,
                (api.uc_mmio_map)(
                    uc,
                    mmio.into(),
                    4096,
                    read::<R> as *mut c_void,
                    data,
                    write::<R> as *mut c_void,
                    data,
                ),
            )?;
        }
        Ok(cpu)
    }

    pub fn registers(&mut self) -> &mut R {
        &mut self.page.registers
    }

    pub fn run(&mut self, instructions: usize) -> Result<(), String> {
        if let Some(reason) = &self.page.fault {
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
            if let Some(reason) = &self.page.fault {
                return Err(reason.clone());
            }
            check(api, status)?;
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
