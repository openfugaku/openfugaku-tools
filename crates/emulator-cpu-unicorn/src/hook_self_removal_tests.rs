//! An instruction hook may remove itself from its own callback. Removal frees
//! the hook's context at once, so the trampoline must not read it after the
//! callback returns.
use crate::{Core, HookData, test_support};
use fujimod_emulator_cpu::{Cpu, Hook, HookId, HookRange, Model, Run, arm};
use std::cell::Cell;
use std::ffi::c_void;

struct Removal<'a> {
    cpu: &'a Core,
    hook: Cell<Option<HookId>>,
    calls: Cell<u32>,
}

unsafe fn remove_self(_: u64, _: u32, data: *mut c_void) {
    let removal = unsafe { &*data.cast::<Removal<'_>>() };
    removal.calls.set(removal.calls.get() + 1);
    removal
        .cpu
        .remove_hook(removal.hook.take().unwrap())
        .unwrap();
    // The allocator hands the freed context's block to the next allocation of
    // its size: fill it, so a trampoline that read the context now would follow
    // invalid pointers.
    Box::leak(Box::new([0xa5u8; std::mem::size_of::<HookData>()]));
}

#[test]
fn an_instruction_hook_removes_itself_from_its_callback() {
    let cpu = test_support::library()
        .open(Model::CortexA7, 1 << 20)
        .unwrap();
    cpu.map_zeroed(0, 0x1000, 7).unwrap();
    cpu.write_register(arm::CPSR, &0xd3u32.to_le_bytes())
        .unwrap();
    // 0x0: add r0, r0, #1; 0x4: add r0, r0, #1
    cpu.write_memory(0, &[0xe280_0001u32; 2].map(u32::to_le_bytes).concat())
        .unwrap();
    let removal = Removal {
        cpu: &cpu,
        hook: Cell::new(None),
        calls: Cell::new(0),
    };
    let hook = unsafe {
        cpu.install_hook(Hook::Instruction {
            callback: remove_self,
            data: (&removal as *const Removal<'_>).cast_mut().cast(),
            range: HookRange::All,
        })
    }
    .unwrap();
    removal.hook.set(Some(hook));
    cpu.run(Run {
        begin: 0,
        until: None,
        instructions: Some(2),
        watchdog_us: 0,
    })
    .unwrap();
    assert_eq!(removal.calls.get(), 1);
    assert_eq!(cpu.hook_count(), Some(0));
    let mut r0 = [0; 4];
    cpu.read_register(arm::CORE[0], &mut r0).unwrap();
    assert_eq!(u32::from_le_bytes(r0), 2);
}
