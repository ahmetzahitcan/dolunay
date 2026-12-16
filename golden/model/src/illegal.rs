use crate::float;

/// Acts the spec makes illegal, detected while executing an instruction. A run
/// that hits one ends as `illegal` (CONTRACT.md §1, guarantee 2; §4).
/// 
/// TODO: Put some debug info here!
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Illegal {
    /// rm = 101 or 110 (`float::Error::ReservedRoundingMode`).
    ReservedRoundingMode,
    /// A word that decodes to no instruction, a fetch from an unmapped
    /// address, or a field value RISC-V assigns no instruction to, such as
    /// funct3 = 011 in FSGNJ_S or FCMP_S (FINDINGS.md F7).
    IllegalInstruction,
    UnmappedAddress,
    UnalignedAccess,
    StoreToRom,
    /// A fetch from the scratchpad (spec/MEMORY.md §1).
    FetchFromScratchpad,
    /// An instruction that executes once for the active path, given operands
    /// that differ between its threads where they must be the same
    /// (spec/ATOMICS.md §1).
    NonUniformOperand,
    /// A read of a scratchpad byte that nothing has written
    /// (spec/MEMORY.md §2, "Initial contents").
    UnwrittenMemory,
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
}

impl From<float::Error> for Illegal {
    fn from(e: float::Error) -> Illegal {
        match e {
            float::Error::ReservedRoundingMode => Illegal::ReservedRoundingMode,
        }
    }
}
