//! Instruction fetches from device windows that offer execution
//! (`ExecuteInPlace`), such as a serial-flash aperture.
//!
//! A fetch from a device window faults, because device windows are mapped as
//! MMIO. When the page's device offers execution, the board reads the page
//! once through the device's ordinary reads, in the device's state at the
//! fetch, so a read mode that answers a miss pattern or refuses reads does the
//! same for the fetch. It then maps that copy read-execute on every processor
//! that maps the page and resumes the slice. A page that is not wholly one
//! such device's window is not executable, and the fault stands.
//!
//! The copy holds while the device's epoch stands. Whenever a device access or
//! scheduled event moves the device's epoch, the active slice ends after that
//! access and stale pages return to the device's MMIO before the next
//! instruction executes, so the next read or fetch sees the new contents.
//! Keyframes save and restore with every page returned: the copies are host
//! state, derived from device state.
use super::{Binding, Board, XipPage, read, write};
use fujimod_emulator_cpu::Mmio;

const PAGE: u64 = 0x1000;

impl Board {
    /// Copy the device page the fetch at `pc` (or the halfword after it,
    /// for an instruction that crosses into the next page) needs and map it
    /// for execution. False when neither page is an executable device page.
    pub(super) fn execute_in_place(&self, core: usize, pc: u64) -> Result<bool, String> {
        let pc = pc & !1;
        for address in [pc, pc + 2] {
            let Some(physical) = self.mmio_physical(core, address & !(PAGE - 1)) else {
                continue;
            };
            if self.xip.borrow().contains_key(&physical) {
                continue;
            }
            let Some((device, epoch)) = self.state.borrow().bus.execute_in_place(physical) else {
                continue;
            };
            let mut data = Box::new([0u8; PAGE as usize]);
            {
                let mut state = self.state.borrow_mut();
                let cpus = self.cpus.clone();
                state.with_host(&cpus, |bus, host| {
                    for (index, word) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                        let value = bus
                            .access(host, core, pc, physical + 4 * index as u64, 4, None)
                            .map_err(|error| {
                                format!("Execute-in-place page {physical:#x} read refused: {error}")
                            })?;
                        word.copy_from_slice(&(value as u32).to_le_bytes());
                    }
                    Ok(())
                })?;
            }
            let copy = std::ptr::NonNull::new(data.as_mut_ptr()).unwrap();
            // The copy enters `xip` before any processor maps it, and each map
            // is recorded as it is made, so a failure part way through can
            // return the maps already made instead of freeing a mapped copy.
            self.xip.borrow_mut().insert(
                physical,
                XipPage {
                    data,
                    device,
                    epoch,
                    maps: Vec::new(),
                },
            );
            if let Err(error) = self.map_copy(physical, copy) {
                return Err(match self.return_page(physical) {
                    Ok(()) => error,
                    Err(returned) => format!("{error}; {returned}"),
                });
            }
            self.sync_xip_epochs();
            return Ok(true);
        }
        Ok(false)
    }

    /// Map the copy at `copy` read-execute on every processor that maps
    /// `physical` as device MMIO, recording each map in `xip`.
    fn map_copy(&self, physical: u64, copy: std::ptr::NonNull<u8>) -> Result<(), String> {
        for &(owner, base, bytes, window) in &self.mmio {
            if physical < window || physical + PAGE > window + bytes as u64 {
                continue;
            }
            let virtual_page = base + (physical - window);
            let cpu = &self.cpus[owner];
            cpu.unmap(virtual_page, PAGE as usize)
                .map_err(|e| format!("Unmap execute-in-place page {virtual_page:#x}: {e}"))?;
            // SAFETY: the copy lives in `xip` until every map of it is
            // removed (`return_page`) or the board drops its processors.
            if let Err(e) = unsafe { cpu.map_backing(virtual_page, PAGE as usize, 5, copy) } {
                let error = format!("Map execute-in-place page {virtual_page:#x}: {e}");
                // The page is unmapped here: give it back to its device.
                return Err(match self.map_device(owner, virtual_page, physical) {
                    Ok(()) => error,
                    Err(returned) => format!("{error}; {returned}"),
                });
            }
            self.xip
                .borrow_mut()
                .get_mut(&physical)
                .expect("the copy is in xip while it is mapped")
                .maps
                .push((owner, virtual_page));
        }
        Ok(())
    }

    /// Return every page whose device moved its epoch to the device.
    pub(super) fn refresh_execute_in_place(&self) -> Result<(), String> {
        if self.xip.borrow().is_empty() {
            return Ok(());
        }
        let stale: Vec<u64> = {
            let state = self.state.borrow();
            self.xip
                .borrow()
                .iter()
                .filter(|(_, page)| {
                    state.bus.execute_in_place_epoch(page.device) != Some(page.epoch)
                })
                .map(|(&physical, _)| physical)
                .collect()
        };
        for physical in stale {
            self.return_page(physical)?;
        }
        Ok(())
    }

    /// Return every execute-in-place page to its device.
    pub(super) fn return_execute_in_place(&self) -> Result<(), String> {
        let pages: Vec<u64> = self.xip.borrow().keys().copied().collect();
        for physical in pages {
            self.return_page(physical)?;
        }
        Ok(())
    }

    /// Return the page's maps to its device, then free the copy. A map that
    /// cannot be returned keeps the page, with that map and the ones after
    /// it, in `xip`: the copy is freed only once no processor maps it.
    fn return_page(&self, physical: u64) -> Result<(), String> {
        let Some(mut page) = self.xip.borrow_mut().remove(&physical) else {
            return Ok(());
        };
        for index in 0..page.maps.len() {
            let (core, virtual_page) = page.maps[index];
            let result = self.cpus[core]
                .unmap(virtual_page, PAGE as usize)
                .map_err(|e| format!("Unmap execute-in-place page {virtual_page:#x}: {e}"))
                .and_then(|()| self.map_device(core, virtual_page, physical));
            if let Err(error) = result {
                page.maps.drain(..index);
                self.xip.borrow_mut().insert(physical, page);
                self.sync_xip_epochs();
                return Err(error);
            }
        }
        self.sync_xip_epochs();
        drop(page.data);
        Ok(())
    }

    fn sync_xip_epochs(&self) {
        let mut epochs: Vec<(usize, u64)> = self
            .xip
            .borrow()
            .values()
            .map(|page| (page.device, page.epoch))
            .collect();
        epochs.sort_unstable();
        epochs.dedup();
        self.state.borrow_mut().xip_epochs = epochs;
    }

    /// Map `core`'s `virtual_page` back to the device behind `physical`.
    fn map_device(&self, core: usize, virtual_page: u64, physical: u64) -> Result<(), String> {
        let mut bindings = self.xip_bindings.borrow_mut();
        let binding = bindings.entry((core, virtual_page)).or_insert_with(|| {
            let state = self.state.borrow();
            Box::new(Binding {
                state: self.state.clone(),
                callback_service_time: state.callback_service_time.clone(),
                cpus: std::rc::Rc::downgrade(&self.cpus),
                mmio_callback_counts: self.mmio_callback_counts.clone(),
                core,
                base: physical,
                published_reads: Vec::new(),
                shared_mmio: None,
                published_hits: std::cell::Cell::new(0),
                stores_clear_reservations_only: std::cell::Cell::new(false),
            })
        });
        let data = (&**binding as *const Binding).cast_mut().cast();
        // SAFETY: the binding lives in `xip_bindings` as long as the board.
        unsafe { self.cpus[core].map_mmio(virtual_page, PAGE as usize, Mmio { read, write, data }) }
            .map_err(|e| {
                format!("Return execute-in-place page {virtual_page:#x} to its device: {e}")
            })
    }

    /// The physical address `core` maps as device MMIO at `virtual_page`.
    fn mmio_physical(&self, core: usize, virtual_page: u64) -> Option<u64> {
        self.mmio
            .iter()
            .find_map(|&(owner, base, bytes, physical)| {
                (owner == core
                    && virtual_page >= base
                    && virtual_page + PAGE <= base + bytes as u64)
                    .then(|| physical + (virtual_page - base))
            })
    }
}
