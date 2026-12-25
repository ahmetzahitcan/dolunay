use std::fmt::{self, Write};

use crate::float;

/// Acts the spec makes illegal, detected while executing an instruction. A run
/// that hits one ends as `illegal` (CONTRACT.md §1, guarantee 2; §4).
/// 
/// TODO: Put some debug info here!
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Illegal {
    /// rm = 101 or 110 (`float::Error::ReservedRoundingMode`).
    ReservedRoundingMode,
    /// A word that decodes to no instruction, or a field value RISC-V assigns
    /// no instruction to, such as funct3 = 011 in FSGNJ_S or FCMP_S
    /// (FINDINGS.md F7).
    IllegalInstruction,
    /// An access or a fetch at an address in no region (spec/MEMORY.md §1).
    UnmappedAddress,
    UnalignedAccess,
    StoreToRom,
    /// A fetch from the scratchpad (spec/MEMORY.md §1).
    FetchFromScratchpad,
    /// A fetch past the end of the program's image (spec/MEMORY.md §2,
    /// "Initial contents"), as when a program does not end with `wdone`.
    FetchPastImageEnd,
    /// An instruction that executes once for the active path, given operands
    /// that differ between its threads where they must be the same
    /// (spec/ATOMICS.md §1).
    NonUniformOperand,
    /// A load or an atomic access that reads a scratchpad byte without a value
    /// (spec/MEMORY.md §2, "Initial contents"). A transfer copies it instead.
    UnwrittenMemory,
    /// A load of a byte past the end of the program's image (spec/MEMORY.md
    /// §2, "Initial contents"). It is not `UnwrittenMemory`, which suggests a
    /// missing store: nothing writes the code region.
    LoadPastImageEnd,
    StoreConflict,
    MisalignedInstructionAddress,
    /// A read of a register (`x1`–`x31`, `f0`–`f31`) or of `fflags` the
    /// thread has not written (CONTRACT.md §2, "Initial state").
    UnwrittenRegister,
    /// An access to a CSR that spec/ISA.md §3 does not list.
    NoSuchCsr,
    /// A write to a read-only CSR (spec/ISA.md §3).
    ReadOnlyCsr,
    /// A write of a nonzero value to `fcsr`'s `frm` field (spec/ISA.md §3).
    NonzeroFrm,
    /// `wdone` from a path that does not hold every thread of its warp
    /// (spec/EXECUTION-MODEL.md §2, "Finishing").
    PartialWdone,
    /// A read of a pair that holds a barrier other than by `bsync`
    /// (spec/BARRIERS.md §2).
    BarrierRead,
    /// A write to a pair whose barrier is waiting, `binit` included
    /// (spec/BARRIERS.md §2).
    WriteToWaitingBarrier,
    /// A write to a pair that holds another warp's barrier that is not
    /// spent (spec/BARRIERS.md §2), or a `bsync` on another warp's barrier
    /// (§4, step 1).
    BarrierOfAnotherWarp,
    /// A `bsync` on a pair that holds no barrier (spec/BARRIERS.md §4, step 1).
    NoBarrier,
    /// A `bsync` from a thread the barrier does not expect
    /// (spec/BARRIERS.md §4, step 1).
    UnexpectedThread,
    /// A `bsync` from a thread that has already arrived
    /// (spec/BARRIERS.md §4, step 1).
    ThreadAlreadyArrived,
    /// A `bsync` that blocks while no path is paused, which would leave the
    /// warp without an active path (spec/EXECUTION-MODEL.md §2).
    BlockWithNoPausedPath,
    /// A `bsync` that releases paths blocked at a different `bsync`
    /// instruction (spec/EXECUTION-MODEL.md §2).
    ReleaseAtDifferentInstructions,
    /// A `sig` or `wait` on an ID that does not exist (spec/RACES.md §3.1).
    NoSuchSignal,
    /// A `sig` on a count that is already at its top (spec/RACES.md §3.1).
    SignalCountOverflow,
    /// A `wait` for a target above the top of a count, which the count can
    /// never reach (spec/RACES.md §3.1).
    UnreachableTarget,
    /// A `wait` or `wdone` after which every warp that has not executed
    /// `wdone` is waiting, so none could execute again: a deadlock
    /// (spec/RACES.md §5.3).
    EveryWarpWaiting,
    /// A transfer whose length is zero or not a multiple of 4
    /// (spec/MEMORY.md §3.1).
    InvalidTransferLength,
    /// A transfer with a block that does not lie wholly in its memory
    /// (spec/MEMORY.md §3.1). The code region is not the scratchpad.
    TransferOutsideMemory,
    /// A transfer by a warp that has issued as many as a count can hold
    /// (spec/MEMORY.md §3.2).
    TransferCountOverflow,
    /// An access that conflicts with an earlier one of another warp, which does
    /// not happen before it (spec/RACES.md §4).
    Race,
    /// A `sig` or `wait` that leaves a split of a signal with a `sig` before it
    /// that does not happen before one after it (spec/RACES.md §3.1).
    BrokenSplit,
}

/// The name of the rule in an observation (CONTRACT.md §4): that of the
/// variant, in lowercase words between hyphens, such as `store-conflict`.
impl fmt::Display for Illegal {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for (i, c) in format!("{self:?}").char_indices() {
            if c.is_ascii_uppercase() && i > 0 {
                f.write_char('-')?;
            }
            f.write_char(c.to_ascii_lowercase())?;
        }
        Ok(())
    }
}

/// An illegal act as the observation reports it (CONTRACT.md §4): the rule
/// broken, and the first offender.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Violation {
    pub rule: Illegal,
    /// The lowest-ID thread that breaks `rule` by its own registers, its own
    /// ID or the memory it accesses. `None` when no single thread is at fault.
    pub culprit: Option<usize>,
}

impl Illegal {
    /// Whether a thread can be at fault for this act. It cannot for an act
    /// that belongs to the instruction or to the path as a whole.
    pub fn may_carry_culprit(self) -> bool {
        use Illegal::*;
        // Exhaustive, so that a new rule must be classified here.
        match self {
            // The instruction word alone decides (`thread::check_instruction`).
            ReservedRoundingMode | IllegalInstruction | NoSuchCsr | ReadOnlyCsr => false,
            // Acts of the path: its fetch, its one operand, its barrier, its
            // warp's other paths.
            FetchFromScratchpad | FetchPastImageEnd | NonUniformOperand | PartialWdone | NoBarrier
            | BlockWithNoPausedPath | ReleaseAtDifferentInstructions => false,
            // Acts on the machine's signals, once for the path.
            NoSuchSignal | SignalCountOverflow | UnreachableTarget | EveryWarpWaiting | BrokenSplit => false,
            // A transfer, issued once for the path.
            InvalidTransferLength | TransferOutsideMemory | TransferCountOverflow => false,
            // A thread's own access, or the path's single access for an
            // atomic, `binit`, `bsync`, `jal` or a transfer.
            Race | UnmappedAddress | UnalignedAccess | StoreToRom | UnwrittenMemory | BarrierRead
            | WriteToWaitingBarrier | BarrierOfAnotherWarp | MisalignedInstructionAddress => true,
            UnwrittenRegister | LoadPastImageEnd | StoreConflict | NonzeroFrm | UnexpectedThread
            | ThreadAlreadyArrived => true,
        }
    }

    /// Whether this act is always some thread's fault: it is found only in a
    /// thread's own registers, its own load or store, or its own ID. An atomic
    /// access to the code region is a `StoreToRom`, never a `LoadPastImageEnd`.
    pub fn must_carry_culprit(self) -> bool {
        use Illegal::*;
        matches!(self, UnwrittenRegister | LoadPastImageEnd | StoreConflict | NonzeroFrm | UnexpectedThread
            | ThreadAlreadyArrived)
    }

    /// This act, found while evaluating thread `culprit`.
    ///
    /// Panics: If no thread can be at fault for this act.
    pub fn with_culprit(self, culprit: usize) -> Violation {
        assert!(self.may_carry_culprit(), "{self:?} is never a thread's fault");
        Violation { rule: self, culprit: Some(culprit) }
    }
}

/// An act of the path as a whole, with no thread at fault. One found while
/// evaluating a thread must go through [`Illegal::with_culprit`] instead.
///
/// Panics: If this act is always some thread's fault.
impl From<Illegal> for Violation {
    fn from(rule: Illegal) -> Violation {
        assert!(!rule.must_carry_culprit(), "{rule:?} is always a thread's fault");
        Violation { rule, culprit: None }
    }
}

impl From<float::Error> for Illegal {
    fn from(e: float::Error) -> Illegal {
        match e {
            float::Error::ReservedRoundingMode => Illegal::ReservedRoundingMode,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_act_that_must_carry_a_culprit_may_carry_one() {
        assert!(Illegal::UnwrittenRegister.must_carry_culprit() && Illegal::UnwrittenRegister.may_carry_culprit());
        assert!(Illegal::UnalignedAccess.may_carry_culprit() && !Illegal::UnalignedAccess.must_carry_culprit());
        assert!(!Illegal::NonUniformOperand.may_carry_culprit() && !Illegal::NonUniformOperand.must_carry_culprit());
    }

    #[test]
    #[should_panic(expected = "never a thread's fault")]
    fn naming_a_thread_for_an_act_of_the_instruction_panics() {
        Illegal::ReservedRoundingMode.with_culprit(0);
    }

    #[test]
    #[should_panic(expected = "always a thread's fault")]
    fn naming_no_thread_for_a_thread_s_own_act_panics() {
        let _ = Violation::from(Illegal::UnwrittenRegister);
    }
}
