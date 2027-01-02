//! Thumb on ARMv7-A processors. Dynarmic translates T32 itself, IT blocks
//! and interworking included. The step path keeps doing what it does
//! outside the JIT in ARM state (status operations and exception returns,
//! board-owned coprocessor reads, exclusives against the cluster monitor,
//! the VFP access check) through each operation's ARM encoding.
use super::{Core, ExecutionError, ffi, status::ReturnState};
use fujimod_emulator_cpu::{
    Model,
    arm::{self, thumb},
    armv7a,
};

/// ITSTATE bits of the CPSR.
pub(super) const IT: u32 = 0x0600_fc00;

/// Whether a first halfword starts a 32-bit instruction.
pub(super) fn wide(first: u16) -> bool {
    first >= 0xe800
}

/// A Thumb instruction the step path checks before the JIT runs it, as its
/// ARM encoding. ARM condition fields are AL, or 15 for the unconditional
/// forms: ITSTATE conditions the Thumb instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mapped {
    /// CPS, MRS, MSR, SUBS PC, LR, RFE or SRS: the JIT runs none of them.
    Status(u32),
    /// A coprocessor, VFP or Advanced SIMD instruction.
    Coprocessor(u32),
    /// LDREX/STREX of any width, or CLREX, and the base offset.
    Exclusive(u32, u32),
    /// LDREXD or STREXD whose second register is not the one after an even
    /// first, which ARM cannot encode: the word with the first, and the
    /// second register.
    ExclusivePair(u32, u8),
}

/// The addressing and writeback bits of an RFE or SRS in its ARM encoding.
/// Thumb has decrement-before and increment-after only.
fn frame_addressing(first: u32) -> u32 {
    let mode = if first & 0x180 == 0x180 {
        1 << 23
    } else {
        1 << 24
    };
    mode | ((first >> 5) & 1) << 21
}

/// The ARM encoding of a Thumb instruction, given as its first and second
/// halfwords, or None for one the JIT runs without a check.
pub(super) fn arm_encoding(first: u16, second: u16) -> Option<Mapped> {
    let (f, s) = (u32::from(first), u32::from(second));
    if !wide(first) {
        // CPSIE/CPSID with A, I and F.
        return (first & 0xffe8 == 0xb660)
            .then(|| Mapped::Status(0xf100_0000 | (2 + ((f >> 4) & 1)) << 18 | (f & 7) << 6));
    }
    let both = f << 16 | s;
    match first >> 8 {
        // The top nibble is the ARM condition: 1110, or 1111 for the
        // unconditional coprocessor forms.
        0xec | 0xed | 0xee | 0xfc | 0xfd | 0xfe => return Some(Mapped::Coprocessor(both)),
        0xef | 0xff => {
            // Advanced SIMD data processing; U moves from bit 28 to bit 24.
            let simd = 0xf200_0000 | ((f >> 12) & 1) << 24 | both & 0x00ff_ffff;
            return Some(Mapped::Coprocessor(simd));
        }
        _ if first & 0xff10 == 0xf900 => {
            // Advanced SIMD element and structure transfers.
            return Some(Mapped::Coprocessor(0xf400_0000 | both & 0x00ff_ffff));
        }
        _ => (),
    }
    let rn = f & 15;
    let rt = s >> 12;
    let rt2 = (s >> 8) & 15;
    let pair = rt2 == rt + 1 && rt & 1 == 0;
    let exclusive = |word: u32, offset| Some(Mapped::Exclusive(word | rn << 16, offset));
    match (first & 0xfff0, s & 0xff) {
        (0xe850, _) if rt2 == 15 => return exclusive(0xe190_0f9f | rt << 12, (s & 255) * 4),
        (0xe840, _) => return exclusive(0xe180_0f90 | rt2 << 12 | rt, (s & 255) * 4),
        (0xe8d0, 0x4f) if rt2 == 15 => return exclusive(0xe1d0_0f9f | rt << 12, 0),
        (0xe8d0, 0x5f) if rt2 == 15 => return exclusive(0xe1f0_0f9f | rt << 12, 0),
        (0xe8d0, 0x7f) if pair => return exclusive(0xe1b0_0f9f | rt << 12, 0),
        (0xe8d0, 0x7f) => {
            return Some(Mapped::ExclusivePair(
                0xe1b0_0f9f | rn << 16 | rt << 12,
                rt2 as u8,
            ));
        }
        (0xe8c0, low) if rt2 == 15 && matches!(low >> 4, 4 | 5) => {
            let op = if low >> 4 == 4 {
                0xe1c0_0f90
            } else {
                0xe1e0_0f90
            };
            return exclusive(op | (s & 15) << 12 | rt, 0);
        }
        (0xe8c0, low) if low >> 4 == 7 && pair => {
            return exclusive(0xe1a0_0f90 | (s & 15) << 12 | rt, 0);
        }
        (0xe8c0, low) if low >> 4 == 7 => {
            return Some(Mapped::ExclusivePair(
                0xe1a0_0f90 | rn << 16 | (s & 15) << 12 | rt,
                rt2 as u8,
            ));
        }
        _ => (),
    }
    if first == 0xf3bf && second == 0x8f2f {
        return Some(Mapped::Exclusive(armv7a::CLREX, 0));
    }
    let status = match first & 0xffe0 {
        // MSR CPSR/SPSR, register; bit 5 of the second halfword is banked.
        0xf380 if s & 0xf0ff == 0x8000 => {
            0xe120_f000 | ((f >> 4) & 1) << 22 | (s & 0x0f00) << 8 | rn
        }
        // CPS with a mode or an interrupt change (the rest of the space
        // holds the hints, which the JIT raises).
        0xf3a0 if first == 0xf3af && s & 0xf800 == 0x8000 && s & 0x0700 != 0 => {
            0xf100_0000 | ((s >> 9) & 3) << 18 | ((s >> 8) & 1) << 17 | ((s >> 5) & 7) << 6 | s & 31
        }
        0xf3c0 if first == 0xf3de && s & 0xff00 == 0x8f00 => 0xe25e_f000 | s & 255,
        0xf3e0 if first & 0xffef == 0xf3ef && s & 0xf0ff == 0x8000 => {
            0xe10f_0000 | ((f >> 4) & 1) << 22 | (s & 0x0f00) << 4
        }
        // RFE and SRS, decrement-before or increment-after.
        _ if matches!(first & 0xffc0, 0xe800 | 0xe980) && first & 0x10 != 0 && s == 0xc000 => {
            0xf810_0a00 | frame_addressing(f) | rn << 16
        }
        _ if matches!(first & 0xffc0, 0xe800 | 0xe980)
            && f & 0x1f == 0x0d
            && s & 0xffe0 == 0xc000 =>
        {
            0xf84d_0500 | frame_addressing(f) | s & 31
        }
        _ => return None,
    };
    Some(Mapped::Status(status))
}

/// How a translated block of a Cortex-A7 treats a Thumb instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Batch {
    /// The step path runs it: everything [`arm_encoding`] maps, supervisor
    /// calls, breakpoints, hints, and whatever is not listed below.
    Step,
    /// It accesses no memory.
    Plain,
    /// One memory access, which the translation makes before it changes a
    /// register: an access that has to replay leaves the state before it.
    Access,
    /// A multiple transfer, as the ARM encoding of the same base, register
    /// list, direction and writeback for the transfer guard.
    Transfer(u32),
}

/// The class of the Thumb instruction with these halfwords. `second` is
/// ignored for a 16-bit instruction.
pub(super) fn batch(first: u16, second: u16) -> Batch {
    let (f, s) = (u32::from(first), u32::from(second));
    if !wide(first) {
        return match first >> 8 {
            // Shifts, additions, moves, compares and register operations;
            // ADD, CMP and MOV of high registers; BX and BLX.
            0x00..=0x46 => Batch::Plain,
            0x47 if first & 7 == 0 => Batch::Plain,
            // LDR (literal); loads and stores with a register, immediate
            // or SP-relative offset. None writes its base.
            0x48..=0x9f => Batch::Access,
            // ADR, ADD and SUB with SP; CBZ and CBNZ; extensions.
            0xa0..=0xb3 | 0xb9 | 0xbb => Batch::Plain,
            0xb4 | 0xb5 => transfer(0xe92d_0000 | f & 0xff | (f & 0x100) << 6),
            // REV, REV16 and REVSH.
            0xba if first & 0xc0 != 0x80 => Batch::Plain,
            0xbc | 0xbd => transfer(0xe8bd_0000 | f & 0xff | (f & 0x100) << 7),
            // IT, and NOP. The other hints leave the JIT.
            0xbf if first & 15 != 0 || first == 0xbf00 => Batch::Plain,
            0xc0..=0xc7 => transfer(0xe8a0_0000 | (f & 0x700) << 8 | f & 0xff),
            0xc8..=0xcf => {
                // LDMIA writes the base back unless it loads it.
                let base = (f >> 8) & 7;
                let writeback = u32::from(f & (1 << base) == 0);
                transfer(0xe890_0000 | writeback << 21 | base << 16 | f & 0xff)
            }
            // Conditional branches (0xde is UDF, 0xdf SVC); B, except to itself.
            0xd0..=0xdd => Batch::Plain,
            0xe0..=0xe7 if first != 0xe7fe => Batch::Plain,
            _ => Batch::Step,
        };
    }
    // Whatever the step path runs through an ARM encoding stays with it.
    if arm_encoding(first, second).is_some() {
        return Batch::Step;
    }
    let base = f & 15;
    let target = s >> 12;
    match first >> 8 {
        0xe8 | 0xe9 if first & 0x40 == 0 => {
            // STMIA, LDMIA, STMDB and LDMDB with PUSH.W and POP.W; RFE and
            // SRS (both P and U equal) are mapped above. P, U, W and L sit
            // eight bits below their ARM positions.
            let load = first & 0x10 != 0;
            let valid = matches!(first & 0x180, 0x80 | 0x100)
                && base != 15
                && s.count_ones() >= 2
                && s & 0x2000 == 0
                && (if load {
                    s & 0xc000 != 0xc000
                } else {
                    s & 0x8000 == 0
                })
                && (first & 0x20 == 0 || s & (1 << base) == 0);
            if valid {
                transfer(0xe800_0000 | (f & 0x1bf) << 16 | s)
            } else {
                Batch::Step
            }
        }
        // TBB and TBH load an offset and branch. LDRD, STRD and the
        // exclusives of this space stay with the step path.
        0xe8 if first & 0xfff0 == 0xe8d0 && s & 0xffe0 == 0xf000 && s & 15 < 13 && base != 13 => {
            Batch::Access
        }
        // Data processing with a shifted register.
        0xea | 0xeb => Batch::Plain,
        // Data processing with an immediate.
        0xf0..=0xf7 if s & 0x8000 == 0 => Batch::Plain,
        0xf0..=0xf7 => match s & 0xd000 {
            // B<cond>.W; a condition of 111x is the system space (MSR,
            // MRS, CPS, hints, barriers, exception returns, UDF).
            0x8000 if first & 0x0380 != 0x0380 => Batch::Plain,
            // B.W, except to itself.
            0x9000 if (first, second) != (0xf7ff, 0xbffe) => Batch::Plain,
            // BLX to ARM state, and BL.
            0xc000 if s & 1 == 0 => Batch::Plain,
            0xd000 => Batch::Plain,
            _ => Batch::Step,
        },
        0xf8 | 0xf9 => {
            let load = first & 0x10 != 0;
            let size = (first >> 5) & 3;
            let signed = first & 0x100 != 0;
            // Stores and word loads have no signed form; the encodings of
            // byte and halfword loads into PC are memory hints.
            if size == 3
                || signed && (!load || size == 2)
                || target == 15 && !(load && size == 2)
                || base == 15 && !load
            {
                return Batch::Step;
            }
            if base == 15 || first & 0x80 != 0 {
                // A literal, or a 12-bit offset.
                return Batch::Access;
            }
            if s & 0x800 == 0 {
                // A register offset.
                return if s & 0x7c0 == 0 && s & 15 < 13 {
                    Batch::Access
                } else {
                    Batch::Step
                };
            }
            // An 8-bit offset as P, U and W: 110 is the unprivileged form
            // and 0x0 undefined; a base written back differs from the target.
            match (s >> 8) & 7 {
                0b110 | 0b000 | 0b010 => Batch::Step,
                index if index & 1 != 0 && base == target => Batch::Step,
                _ => Batch::Access,
            }
        }
        // Register shifts, extensions, parallel and saturating arithmetic,
        // multiplications and divisions.
        0xfa | 0xfb => Batch::Plain,
        _ => Batch::Step,
    }
}

/// A multiple transfer the guard accepts, as `batch_instruction` does for
/// ARM state: a base other than PC, at least one register, and a base
/// written back only when the list leaves it out or stores it first.
fn transfer(word: u32) -> Batch {
    let base = (word >> 16) & 15;
    let list = word & 0xffff;
    let load = word & (1 << 20) != 0;
    if base != 15
        && list != 0
        && (word & (1 << 21) == 0
            || list & (1 << base) == 0
            || (!load && list.trailing_zeros() == base))
    {
        Batch::Transfer(word)
    } else {
        Batch::Step
    }
}

/// What the step path does with a Thumb instruction before the JIT.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Step {
    /// Retired here; `boundary` as [`armv7a::block_boundary`].
    Retired { boundary: bool },
    /// The board performs this ARM encoding of it; it is 32 bits wide.
    Board(u32),
    /// Exception entry replaced it; the run stops.
    Aborted,
    /// The JIT runs it.
    Jit { boundary: bool },
}

/// For the shim: the class of a Thumb instruction of an ARMv7-A core, first
/// halfword in the low bits. 0 steps it, 1 is plain, 2 a single access, and
/// 3 a multiple transfer with its ARM encoding in the high half.
pub(super) extern "C" fn batch_instruction(instruction: u32) -> u64 {
    match batch(instruction as u16, (instruction >> 16) as u16) {
        Batch::Step => 0,
        Batch::Plain => 1,
        Batch::Access => 2,
        Batch::Transfer(word) => 3 | u64::from(word) << 32,
    }
}

/// For the shim of a core whose Thumb code is all stepped.
pub(super) extern "C" fn step_instruction(_: u32) -> u64 {
    0
}

impl Core {
    /// Check the Thumb instruction at `pc` before the JIT steps it. `pair`
    /// holds its first halfword in the low bits.
    pub(super) fn thumb_operation(
        &self,
        pc: u32,
        cpsr: u32,
        pair: u32,
    ) -> Result<Step, ExecutionError> {
        let (first, second) = (pair as u16, (pair >> 16) as u16);
        let next = pc.wrapping_add(if wide(first) { 4 } else { 2 });
        let Some(mapped) = arm_encoding(first, second) else {
            // A supervisor call ends a block, as in ARM state.
            return Ok(Step::Jit {
                boundary: first >> 8 == 0xdf,
            });
        };
        let in_it = cpsr & IT != 0;
        if in_it && !thumb::condition_passed(cpsr) {
            // A failed condition retires the instruction unexecuted.
            self.retire_thumb(next, true);
            return Ok(Step::Retired { boundary: false });
        }
        let own_monitor = self.model == Model::CortexA7;
        match mapped {
            // Only the core's own monitor takes a pair ARM cannot encode.
            Mapped::ExclusivePair(..) if !own_monitor => Ok(Step::Jit { boundary: false }),
            Mapped::Exclusive(..) | Mapped::ExclusivePair(..) => {
                let (word, offset, second) = match mapped {
                    Mapped::ExclusivePair(word, second) => (word, 0, Some(usize::from(second))),
                    Mapped::Exclusive(word, offset) => (word, offset, None),
                    _ => unreachable!(),
                };
                // The board performs exclusives in ARM state only.
                let context = self.shared.exclusive.borrow().clone();
                let Some(context) = context.filter(|_| self.board_owns_instructions.get()) else {
                    return Ok(Step::Jit { boundary: false });
                };
                let executed = if own_monitor {
                    // Unicorn runs a Cortex-A7's Thumb exclusives on its own
                    // value-checked monitor, which the cluster monitor and
                    // exception entries leave alone: a reservation taken in
                    // Thumb state survives an interrupt whose handler takes
                    // ARM-state locks.
                    armv7a::execute_value_checked_exclusive_at(
                        self,
                        word,
                        offset,
                        second,
                        cpsr,
                        &self.shared.thumb_reservation,
                        &context.monitors,
                    )?
                } else {
                    armv7a::execute_exclusive_at(
                        self,
                        word,
                        offset,
                        cpsr,
                        context.owner,
                        &context.monitors,
                    )?
                };
                match executed {
                    armv7a::ExclusiveExecution::Completed => {
                        self.shared.refresh_exclusive_stores()?;
                    }
                    armv7a::ExclusiveExecution::DataAbort(fault) => {
                        // Taken as in ARM state; the abort replaces this
                        // instruction, so ITSTATE is not advanced.
                        self.enter_exclusive_abort(pc, fault)?;
                        return Ok(Step::Aborted);
                    }
                }
                #[cfg(test)]
                self.shared
                    .inlined_exclusives
                    .set(self.shared.inlined_exclusives.get() + 1);
                self.retire_thumb(next, true);
                Ok(Step::Retired { boundary: false })
            }
            Mapped::Status(word) => {
                match self.return_state_operation(word, next)? {
                    Some(ReturnState::Retired { next, returned }) => {
                        self.retire_thumb(next, !returned);
                        return Ok(Step::Retired { boundary: true });
                    }
                    Some(ReturnState::Aborted) => {
                        self.last_progress.set(self.last_progress.get() + 1);
                        return Ok(Step::Aborted);
                    }
                    None => (),
                }
                // Thumb keeps checking interrupts and the context after every
                // status operation (`boundary: true` below).
                let target = self
                    .status_operation(word, next)
                    .map_err(|error| format!("{error} (Thumb {pair:#010x} at {pc:#010x})"))?
                    .map(|outcome| outcome.next);
                let Some(target) = target else {
                    return Ok(Step::Jit { boundary: true });
                };
                unsafe { ffi::dynarmic_set_reg(self.inst, 15, target) };
                // An exception return replaces ITSTATE with the saved one.
                self.retire_thumb(target, word & 0x0fff_f000 != 0x025e_f000);
                Ok(Step::Retired { boundary: true })
            }
            Mapped::Coprocessor(word) => {
                // The board answers identity reads and counters, as in ARM
                // state. Its exit retires the instruction, so not in IT blocks.
                if !in_it
                    && word >> 28 != 15
                    && self.board_owns_instructions.get()
                    && self.shared.rprofile.is_none()
                    && armv7a::framework_instruction(word)
                    && !armv7a::mpidr_read(word)
                {
                    if let Some(base) = self.configuration_base.get()
                        && armv7a::cbar_read(word)
                    {
                        self.set_reg((word >> 12) & 15, base);
                        self.retire_thumb(next, false);
                        return Ok(Step::Retired { boundary: true });
                    }
                    return Ok(Step::Board(word));
                }
                if let Some(target) = self
                    .status_operation(word, next)
                    .map_err(|error| format!("{error} (Thumb {pair:#010x} at {pc:#010x})"))?
                    .map(|outcome| outcome.next)
                {
                    self.retire_thumb(target, true);
                    return Ok(Step::Retired { boundary: true });
                }
                if armv7a::is_vfp_instruction(word) && !self.vfp_accessible() {
                    // An R-profile core takes the undefined exception here, as
                    // in ARM state: LR_und is this instruction plus 2, and the
                    // saved status keeps T and the IT state.
                    if self.shared.rprofile.is_some() && armv7a::enter_disabled_vfp(self)? {
                        self.shared.clear_reservation()?;
                        let mut entries = self.exception_entries.get();
                        entries.undefined += 1;
                        self.exception_entries.set(entries);
                        self.last_progress.set(self.last_progress.get() + 1);
                        self.shared
                            .notify_exception(arm::Exception::UndefinedInstruction);
                        return Ok(Step::Aborted);
                    }
                    // Entered, as in ARM state.
                    self.last_progress.set(self.last_progress.get() + 1);
                    return Err(ExecutionError::InvalidInstruction(format!(
                        "VFP or Advanced SIMD disabled at {pc:#010x}"
                    )));
                }
                if super::coprocessor_unanswered(word, self.shared.rprofile.is_some()) {
                    // Refused as in ARM state; a failed IT condition retired it above.
                    self.last_progress.set(self.last_progress.get() + 1);
                    return Err(ExecutionError::InvalidInstruction(format!(
                        "coprocessor instruction {pair:#010x} at {pc:#010x}"
                    )));
                }
                Ok(Step::Jit {
                    boundary: armv7a::block_boundary(word),
                })
            }
        }
    }

    /// Retire the current Thumb instruction with the next one at `next`,
    /// advancing ITSTATE unless the instruction replaced it.
    fn retire_thumb(&self, next: u32, advance: bool) {
        let cpsr = self.cpsr();
        if advance && cpsr & IT != 0 {
            unsafe { ffi::dynarmic_set_cpsr(self.inst, thumb::advance_it(cpsr)) };
        }
        unsafe { ffi::dynarmic_set_reg(self.inst, 15, next) };
        self.last_progress.set(self.last_progress.get() + 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumb_system_operations_map_to_their_arm_encodings() {
        let status = |first, second| arm_encoding(first, second);
        // CPSID i, CPSIE aif.
        assert_eq!(status(0xb672, 0), Some(Mapped::Status(0xf10c_0080)));
        assert_eq!(status(0xb667, 0), Some(Mapped::Status(0xf108_01c0)));
        // MRS r3, CPSR; MRS r4, SPSR; MSR CPSR_fc, r2; MSR SPSR_c, r1.
        assert_eq!(status(0xf3ef, 0x8300), Some(Mapped::Status(0xe10f_3000)));
        assert_eq!(status(0xf3ff, 0x8400), Some(Mapped::Status(0xe14f_4000)));
        assert_eq!(status(0xf382, 0x8900), Some(Mapped::Status(0xe129_f002)));
        assert_eq!(status(0xf391, 0x8100), Some(Mapped::Status(0xe161_f001)));
        // SUBS PC, LR, #4; CPSID if, #0x13; RFEIA r0; SRSDB sp!, #0x13.
        assert_eq!(status(0xf3de, 0x8f04), Some(Mapped::Status(0xe25e_f004)));
        assert_eq!(status(0xf3af, 0x8773), Some(Mapped::Status(0xf10e_00d3)));
        assert_eq!(status(0xe990, 0xc000), Some(Mapped::Status(0xf890_0a00)));
        assert_eq!(status(0xe82d, 0xc013), Some(Mapped::Status(0xf96d_0513)));
        // Hints, barriers and ordinary instructions go to the JIT.
        for (first, second) in [(0xbf30, 0), (0xf3af, 0x8003), (0xf3bf, 0x8f4f), (0x4770, 0)] {
            assert_eq!(status(first, second), None, "{first:04x} {second:04x}");
        }
        // MRC p15, 0, r0, c0, c0, 5 (MPIDR); VMRS r2, FPEXC.
        assert_eq!(
            status(0xee10, 0x0fb0),
            Some(Mapped::Coprocessor(0xee10_0fb0))
        );
        assert_eq!(
            status(0xeef8, 0x2a10),
            Some(Mapped::Coprocessor(0xeef8_2a10))
        );
        // VADD.I32 q0, q1, q2; VLD1.32 {d0}, [r1].
        assert_eq!(
            status(0xef22, 0x0844),
            Some(Mapped::Coprocessor(0xf222_0844))
        );
        assert_eq!(
            status(0xf921, 0x078f),
            Some(Mapped::Coprocessor(0xf421_078f))
        );
        // LDRSB.W r0, [r1, #1] is an ordinary load.
        assert_eq!(status(0xf991, 0x0001), None);
    }

    #[test]
    fn the_step_path_keeps_every_instruction_it_maps() {
        // Whatever the step path maps to an ARM encoding never enters a
        // translated block: every 16-bit instruction and every pair.
        let firsts = (0..0xe800u16).map(|first| (first, 0..=0u16));
        let pairs = (0xe800..=u16::MAX).map(|first| (first, 0..=u16::MAX));
        for (first, seconds) in firsts.chain(pairs) {
            for second in seconds {
                if arm_encoding(first, second).is_some() {
                    assert_eq!(
                        batch(first, second),
                        Batch::Step,
                        "{first:04x} {second:04x}"
                    );
                }
            }
        }
        // AND r3, r3, #0x20 and a BL whose halfwords read as the ARM words
        // of WFI and CLREX are what Thumb says they are.
        assert_eq!(batch(0xf003, 0x0320), Batch::Plain);
        assert_eq!(batch(0xf01f, 0xf57f), Batch::Plain);
    }

    #[test]
    fn thumb_instructions_that_leave_the_jit_are_stepped() {
        for (first, second) in [
            (0xdf01, 0),      // svc 1
            (0xde00, 0),      // udf
            (0xbe00, 0),      // bkpt
            (0xbf10, 0),      // yield
            (0xbf20, 0),      // wfe
            (0xbf30, 0),      // wfi
            (0xbf40, 0),      // sev
            (0xb650, 0),      // setend le
            (0xb662, 0),      // cpsie i
            (0xe7fe, 0),      // b .
            (0xf7ff, 0xbffe), // b.w .
            (0xf3af, 0x8000), // nop.w
            (0xf3af, 0x8003), // wfi.w
            (0xf3bf, 0x8f4f), // dsb
            (0xf3bf, 0x8f6f), // isb
            (0xf7f0, 0xa000), // udf.w
            (0xe9d2, 0x7804), // ldrd r7, r8, [r2, #16]
            (0xe9c2, 0x3404), // strd r3, r4, [r2, #16]
            (0xf852, 0x0e04), // ldrt r0, [r2, #4]
            (0xf892, 0xf000), // pld [r2]
            (0xf852, 0x0044), // ldr r0, [r2, r4] with a reserved bit set
            (0xed92, 0x0a00), // vldr s0, [r2]
            (0xee10, 0x0f10), // mrc p15, 0, r0, c0, c0, 0
            (0xb400, 0),      // push {}
            (0xe8b2, 0x0004), // ldmia r2!, {r2}
            (0xe892, 0x2001), // ldmia r2, {r0, sp}
            (0xe8a2, 0x0005), // stmia r2!, {r0, r2}
            (0xc205, 0),      // stmia r2!, {r0, r2}: the base is not first
        ] {
            assert_eq!(
                batch(first, second),
                Batch::Step,
                "{first:04x} {second:04x}"
            );
        }
    }

    #[test]
    fn thumb_block_instructions_are_classified() {
        for (first, second) in [
            (0x2105, 0),      // movs r1, #5
            (0x4770, 0),      // bx lr
            (0x4788, 0),      // blx r1
            (0xa003, 0),      // adr r0, .
            (0xb082, 0),      // sub sp, #8
            (0xb109, 0),      // cbz r1, .
            (0xb2c8, 0),      // uxtb r0, r1
            (0xba08, 0),      // rev r0, r1
            (0xbf0c, 0),      // ite eq
            (0xbf00, 0),      // nop
            (0xd1ff, 0),      // bne .
            (0xe7fc, 0),      // b .
            (0xea6f, 0x0100), // mvn.w r1, r0
            (0xf04f, 0x0207), // mov.w r2, #7
            (0xf240, 0x13f3), // movw r3, #0x1f3
            (0xf000, 0xf815), // bl
            (0xf000, 0xe80a), // blx
            (0xf000, 0x8001), // beq.w
            (0xf000, 0xb801), // b.w
            (0xfb01, 0xf402), // mul r4, r1, r2
            (0xfb91, 0xf0f2), // sdiv r0, r1, r2
            (0xfa01, 0xf002), // lsl.w r0, r1, r2
        ] {
            assert_eq!(
                batch(first, second),
                Batch::Plain,
                "{first:04x} {second:04x}"
            );
        }
        for (first, second) in [
            (0x4914, 0),      // ldr r1, [pc, #0x50]
            (0x5d10, 0),      // ldrb r0, [r2, r4]
            (0x6091, 0),      // str r1, [r2, #8]
            (0x8871, 0),      // ldrh r1, [r6, #2]
            (0x9801, 0),      // ldr r0, [sp, #4]
            (0xe8df, 0xf000), // tbb [pc, r0]
            (0xe8d1, 0xf012), // tbh [r1, r2, lsl #1]
            (0xf8d6, 0xb010), // ldr.w r11, [r6, #16]
            (0xf8a6, 0x300a), // strh.w r3, [r6, #10]
            (0xf9b2, 0x1002), // ldrsh.w r1, [r2, #2]
            (0xf8df, 0x0010), // ldr.w r0, [pc, #16]
            (0xf852, 0x0024), // ldr.w r0, [r2, r4, lsl #2]
            (0xf852, 0x0c04), // ldr r0, [r2, #-4]
            (0xf84d, 0x4d04), // str r4, [sp, #-4]!
            (0xf85d, 0x9b04), // ldr r9, [sp], #4
            (0xf85d, 0xfb04), // ldr pc, [sp], #4
        ] {
            assert_eq!(
                batch(first, second),
                Batch::Access,
                "{first:04x} {second:04x}"
            );
        }
        for (first, second, arm) in [
            (0xb530, 0, 0xe92d_4030u32),   // push {r4, r5, lr}
            (0xbd30, 0, 0xe8bd_8030),      // pop {r4, r5, pc}
            (0xc218, 0, 0xe8a2_0018),      // stmia r2!, {r3, r4}
            (0xca24, 0, 0xe892_0024),      // ldmia r2, {r2, r5}
            (0xca18, 0, 0xe8b2_0018),      // ldmia r2!, {r3, r4}
            (0xe92d, 0x0380, 0xe92d_0380), // push.w {r7, r8, r9}
            (0xe8bd, 0x1c00, 0xe8bd_1c00), // pop.w {r10, r11, r12}
            (0xe8a7, 0x001e, 0xe8a7_001e), // stmia.w r7!, {r1-r4}
            (0xe917, 0x0f00, 0xe917_0f00), // ldmdb r7, {r8-r11}
        ] {
            assert_eq!(
                batch(first, second),
                Batch::Transfer(arm),
                "{first:04x} {second:04x}"
            );
            // The transfer guard and the ARM classifier read it as one.
            assert_eq!(super::super::batch_instruction(arm), 3, "{arm:#010x}");
        }
    }

    #[test]
    fn thumb_exclusives_map_to_their_arm_encodings() {
        let exclusive = |first, second| arm_encoding(first, second);
        // LDREX r2, [r1, #8]; STREX r3, r2, [r1, #8].
        assert_eq!(
            exclusive(0xe851, 0x2f02),
            Some(Mapped::Exclusive(0xe191_2f9f, 8))
        );
        assert_eq!(
            exclusive(0xe841, 0x2302),
            Some(Mapped::Exclusive(0xe181_3f92, 8))
        );
        // LDREXB/H r2, [r1]; STREXB/H r3, r2, [r1].
        assert_eq!(
            exclusive(0xe8d1, 0x2f4f),
            Some(Mapped::Exclusive(0xe1d1_2f9f, 0))
        );
        assert_eq!(
            exclusive(0xe8d1, 0x2f5f),
            Some(Mapped::Exclusive(0xe1f1_2f9f, 0))
        );
        assert_eq!(
            exclusive(0xe8c1, 0x2f43),
            Some(Mapped::Exclusive(0xe1c1_3f92, 0))
        );
        assert_eq!(
            exclusive(0xe8c1, 0x2f53),
            Some(Mapped::Exclusive(0xe1e1_3f92, 0))
        );
        // LDREXD r2, r3, [r1]; STREXD r4, r2, r3, [r1]; CLREX.
        assert_eq!(
            exclusive(0xe8d1, 0x237f),
            Some(Mapped::Exclusive(0xe1b1_2f9f, 0))
        );
        assert_eq!(
            exclusive(0xe8c1, 0x2374),
            Some(Mapped::Exclusive(0xe1a1_4f92, 0))
        );
        assert_eq!(
            exclusive(0xf3bf, 0x8f2f),
            Some(Mapped::Exclusive(armv7a::CLREX, 0))
        );
        // TBB [r1, r2] shares the space.
        assert_eq!(exclusive(0xe8d1, 0xf002), None);
        // A pair ARM cannot encode keeps its second register beside the
        // word: LDREXD r3, r4, [r1] and STREXD r4, r3, r5, [r1].
        assert_eq!(
            exclusive(0xe8d1, 0x347f),
            Some(Mapped::ExclusivePair(0xe1b1_3f9f, 4))
        );
        assert_eq!(
            exclusive(0xe8c1, 0x3574),
            Some(Mapped::ExclusivePair(0xe1a1_4f93, 5))
        );
        for (first, second) in [(0xe851, 0x2f02), (0xe841, 0x2302), (0xe8c1, 0x2374)] {
            let Some(Mapped::Exclusive(word, _)) = exclusive(first, second) else {
                unreachable!()
            };
            assert!(armv7a::exclusive_instruction(word), "{word:#010x}");
        }
    }
}
