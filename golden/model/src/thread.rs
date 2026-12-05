use crate::address_space::{AddressSpace, Region, Store};
use crate::control_unit::Instruction;
use crate::float;
use crate::illegal::Illegal;
use crate::int_utils::{self, extract_alignment};

// A register, or `fflags`, is `None` until the thread writes it: reading it
// before then is illegal (CONTRACT.md §2, "Initial state").

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XRegs {
    /// x1..x31; x0 is not stored.
    values: [Option<u32>; 31],
}

impl XRegs {
    /// The value of xr, or `None` if the thread has not written it. x0 is
    /// always 0.
    pub fn read(&self, r: u8) -> Option<u32> {
        if r == 0 { Some(0) } else { self.values[r as usize - 1] }
    }

    pub fn write(&mut self, r: u8, value: u32) {
        if r != 0 {
            self.values[r as usize - 1] = Some(value);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FRegs {
    values: [Option<u32>; 32],
}

impl FRegs {
    /// The value of fr, or `None` if the thread has not written it.
    pub fn read(&self, r: u8) -> Option<u32> {
        self.values[r as usize]
    }

    pub fn write(&mut self, r: u8, value: u32) {
        self.values[r as usize] = Some(value);
    }
}

/// One change an instruction makes to one thread, computed from the thread's
/// state before the instruction. An instruction makes zero or more.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    WriteX { rd: u8, value: u32 },
    WriteF { rd: u8, value: u32 },
    AccumulateFflags { flags: u8 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RegFile {
    X,
    F,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoadOrStore {
    Load{ rd: u8, file: RegFile },
    Store{ rs2: u8, file: RegFile },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ElementSize {
    Byte,
    Half,
    Word,
}

impl ElementSize {
    fn is_aligned(&self, align: u32) -> bool {
        match self {
            ElementSize::Byte => true,
            ElementSize::Half => align % 2 == 0,
            ElementSize::Word => align % 4 == 0,
        }
    }

    fn size_in_bytes(&self) -> usize {
        match self {
            ElementSize::Byte => 1,
            ElementSize::Half => 2,
            ElementSize::Word => 4,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryAccess {
    addr: u32,
    align: u32,
    load_or_store: LoadOrStore,
    element_size: ElementSize,
    sign_extend: Option<bool>,
}

impl MemoryAccess {
    /// Returns true if overlaps with `other`.
    pub fn overlap(&self, other: &MemoryAccess) -> bool {
        let (self_begin, self_end) = (self.addr + self.align, self.addr + self.align + (self.element_size.size_in_bytes() as u32 - 1));
        let (other_begin, other_end) = (other.addr + other.align, other.addr + other.align + (other.element_size.size_in_bytes() as u32 - 1));
        self_begin <= other_end && other_begin <= self_end
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    /// The thread's integer registers.
    pub xregs: XRegs,
    /// The thread's floating-point registers.
    pub fregs: FRegs,
    /// The thread's floating-point flags.
    fflags: Option<u8>,
    pub thread_id: usize,
}

impl Thread {
    pub fn new(thread_id: usize) -> Thread {
        Thread {
            xregs: XRegs { values: [None; 31] },
            fregs: FRegs { values: [None; 32] },
            fflags: None,
            thread_id,
        }
    }

    /// The thread's `fflags`, or `None` if it has not written them.
    pub fn fflags(&self) -> Option<u8> {
        self.fflags
    }

    /// Writes zero to `fflags`. Test-only, until the CSR instructions are in.
    #[cfg(test)]
    pub(crate) fn zero_fflags(&mut self) {
        self.fflags = Some(0);
    }

    /// Reads xr as an instruction does.
    pub fn x(&self, r: u8) -> Result<u32, Illegal> {
        self.xregs.read(r).ok_or(Illegal::UnwrittenRegister)
    }

    /// Reads fr as an instruction does.
    pub fn f(&self, r: u8) -> Result<u32, Illegal> {
        self.fregs.read(r).ok_or(Illegal::UnwrittenRegister)
    }

    /// Evaluates the memory access `instruction` makes on this thread: the
    /// bytes it accesses, and the register it loads into or stores from.
    /// Returns an error if the address is not aligned to the access size,
    /// or if the memory region is unmapped.
    /// 
    /// Panics: If instruction is not a memory access.
    pub fn new_mem_access(&self, instruction: Instruction) -> Result<MemoryAccess, Illegal> {
        use Instruction::*;
        let addr_align = |rs1, imm| self.x(rs1).map(|base: u32| extract_alignment(base.wrapping_add(imm)));

        let (addr, align) = match instruction {
            Lb { rs1, imm, .. } | Lbu { rs1, imm, .. } | Sb { rs1, imm, .. }
            | Lh { rs1, imm, ..} | Lhu {rs1, imm, ..} | Sh {rs1, imm, ..}
            | Lw { rs1, imm, .. } | Sw { rs1, imm, .. } 
            | Flw { rs1, imm, .. } | Fsw { rs1, imm, .. } => addr_align(rs1, imm)?,

            _ => unreachable!("{instruction:?} is not a memory access"),
        };

        if Region::of(addr) == Region::Unmapped {
            return Err(Illegal::UnmappedAddress);
        }

        let element_size = match instruction {
            Lb { .. } | Lbu { .. } | Sb { .. } => ElementSize::Byte,
            Lh { .. } | Lhu { .. } | Sh { .. } => ElementSize::Half,
            Lw { .. } | Sw { .. } | Flw { .. } | Fsw { .. } => ElementSize::Word,
            _ => unreachable!("{instruction:?} is not a memory access"),
        };

        if !element_size.is_aligned(align) {
            return Err(Illegal::UnalignedAccess);
        }

        let load_or_store = match instruction {
            Lb { rd, .. } | Lh { rd, .. } | Lw { rd, .. }
            | Lbu { rd, .. } | Lhu { rd, .. } => LoadOrStore::Load{ rd, file: RegFile::X },
            Flw { rd, .. } => LoadOrStore::Load{ rd, file: RegFile::F },

            Sb { rs2, .. } | Sh { rs2, .. } | Sw { rs2, .. } => LoadOrStore::Store{ rs2, file: RegFile::X },
            Fsw { rs2, .. } => LoadOrStore::Store{ rs2, file: RegFile::F },

            _ => unreachable!("{instruction:?} is not a memory access"),
        };

        let sign_extend = match instruction {
            Lb { .. } | Lh { .. } => Some(true),
            Lbu { .. } | Lhu { .. } => Some(false),
            Lw { .. } | Flw { .. } | Sb { .. } | Sh { .. } | Sw { .. } | Fsw { .. } => None,
            _ => unreachable!("{instruction:?} is not a memory access"),
        };

        Ok(MemoryAccess {
            addr,
            align,
            load_or_store,
            element_size,
            sign_extend,
        })
    }

    /// Evaluates the Effect operation generated by a load in MemoryAccess.
    /// 
    /// Panics: If memory access is not a load, or if it is badly formed.
    pub fn eval_load(&self, memory_access: MemoryAccess, address_space: &AddressSpace) -> Effect {
        let LoadOrStore::Load { rd, file } = memory_access.load_or_store else { panic!("{memory_access:?} is not a load"); };
        let value = address_space.load(memory_access.addr).expect("MemoryAccess is badly formed");
        let value = match memory_access.element_size {
            ElementSize::Byte => {
                let offset = memory_access.align * 8;
                let byte = ((value >> offset) & 0xFF) as u8;
                if memory_access.sign_extend.expect("MemoryAccess is badly formed") {
                    int_utils::sext8(byte)
                } else {
                    byte as u32
                }
            },
            ElementSize::Half => {
                let offset = memory_access.align * 8;
                let half = ((value >> offset) & 0xFFFF) as u16;
                if memory_access.sign_extend.expect("MemoryAccess is badly formed") {
                    int_utils::sext16(half)
                } else {
                    half as u32
                }
            },
            ElementSize::Word => value,
        };
        match file {
            RegFile::X => Effect::WriteX { rd, value },
            RegFile::F => Effect::WriteF { rd, value },
        }
    }

    /// Evaluates the Store operation generated by a store in MemoryAccess:
    /// the low bytes of rs2 that it writes, and only those, so that stores to
    /// different bytes of one word do not overwrite each other.
    ///
    /// Panics: If memory access is not a store.
    pub fn eval_store(&self, memory_access: MemoryAccess, address_space: &AddressSpace) -> Result<Store, Illegal> {
        let LoadOrStore::Store { rs2, file } = memory_access.load_or_store else { panic!("{memory_access:?} is not a store"); };
        let value = match file {
            RegFile::X => self.x(rs2)?,
            RegFile::F => self.f(rs2)?,
        };
        address_space.eval_store(
            memory_access.addr + memory_access.align,
            memory_access.element_size.size_in_bytes() as u32,
            value,
        )
    }

    /// Evaluates the branch condition of `instruction` on this thread,
    /// returning true if the branch is taken, false if not.
    /// 
    /// Panics: If instruction is not a branch.
    pub fn eval_branch(&self, instruction: Instruction) -> Result<bool, Illegal> {
        use Instruction::*;
        let x = |r| self.x(r);
        Ok(match instruction {
            Beq { rs1, rs2, imm: _ } => x(rs1)? == x(rs2)?,
            Bne { rs1, rs2, imm: _ } => x(rs1)? != x(rs2)?,
            Blt { rs1, rs2, imm: _ } => int_utils::less_signed(x(rs1)?, x(rs2)?) != 0,
            Bge { rs1, rs2, imm: _ } => int_utils::less_signed(x(rs1)?, x(rs2)?) == 0,
            Bltu { rs1, rs2, imm: _ } => int_utils::less_unsigned(x(rs1)?, x(rs2)?) != 0,
            Bgeu { rs1, rs2, imm: _ } => int_utils::less_unsigned(x(rs1)?, x(rs2)?) == 0,
            _ => unreachable!("{instruction:?} is not a branch"),
        })
    }

    /// Evaluates a JALR instruction and returns the expected PC
    /// 
    /// Panics: If instruction is not JALR.
    pub fn eval_jalr(&self, instruction: Instruction) -> Result<u32, Illegal> {
        let Instruction::Jalr { rd: _, rs1, imm } = instruction else { unreachable!("{instruction:?} is not JALR") };
        let addr = self.x(rs1)?.wrapping_add(imm) & !1; // Dumb clearing of the lowest bit
        if extract_alignment(addr).1 != 0 {
            Err(Illegal::MisalignedInstructionAddress)
        } else {
            Ok(addr)
        }
    }

    /// Applies the effects `execute` computed, in order.
    pub fn commit(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::WriteX { rd, value } => self.xregs.write(rd, value),
                Effect::WriteF { rd, value } => self.fregs.write(rd, value),
                Effect::AccumulateFflags { flags } => {
                    *self.fflags.as_mut().expect("eval checks that fflags was written") |= flags
                }
            }
        }
    }

    /// Evaluates what `instruction` does to this thread, without changing it.
    /// The warp computes every thread's effects before it commits any, so an
    /// instruction that is illegal on one thread changes none (CONTRACT.md §1,
    /// guarantee 2).
    /// 
    /// Panics: If `instruction` is one of load, store, branch, jump or warp-level types.
    pub fn eval_other(&self, pc: u32, instruction: Instruction) -> Result<Vec<Effect>, Illegal> {
        use Instruction::*;
        let x = |r| self.x(r);
        let f = |r| self.f(r);
        let to_x = |rd, value| Vec::from([Effect::WriteX { rd, value }]);
        let to_f = |rd, value| Vec::from([Effect::WriteF { rd, value }]);
        let float_to_x = |rd, r: float::Output| {
            Vec::from([Effect::WriteX { rd, value: r.value }, Effect::AccumulateFflags { flags: r.flags }])
        };
        let float_to_f = |rd, r: float::Output| {
            Vec::from([Effect::WriteF { rd, value: r.value }, Effect::AccumulateFflags { flags: r.flags }])
        };

        // Semantics from the RISC-V unprivileged ISA: RV32I "Integer
        // Computational Instructions", and Zba for SHnADD. Arithmetic wraps
        // modulo 2^32; shifts use the low 5 bits of the amount.
        let effects = match instruction {
            Add { rd, rs1, rs2 } => to_x(rd, x(rs1)?.wrapping_add(x(rs2)?)),
            Sub { rd, rs1, rs2 } => to_x(rd, x(rs1)?.wrapping_sub(x(rs2)?)),
            Sh1add { rd, rs1, rs2 } => to_x(rd, (x(rs1)? << 1).wrapping_add(x(rs2)?)),
            Sh2add { rd, rs1, rs2 } => to_x(rd, (x(rs1)? << 2).wrapping_add(x(rs2)?)),
            Sh3add { rd, rs1, rs2 } => to_x(rd, (x(rs1)? << 3).wrapping_add(x(rs2)?)),
            Sll { rd, rs1, rs2 } => to_x(rd, int_utils::shl(x(rs1)?, x(rs2)?)),
            Srl { rd, rs1, rs2 } => to_x(rd, int_utils::shr(x(rs1)?, x(rs2)?)),
            Sra { rd, rs1, rs2 } => to_x(rd, int_utils::sra(x(rs1)?, x(rs2)?)),
            Slt { rd, rs1, rs2 } => to_x(rd, int_utils::less_signed(x(rs1)?, x(rs2)?)),
            Sltu { rd, rs1, rs2 } => to_x(rd, int_utils::less_unsigned(x(rs1)?, x(rs2)?)),
            Xor { rd, rs1, rs2 } => to_x(rd, x(rs1)? ^ x(rs2)?),
            Or { rd, rs1, rs2 } => to_x(rd, x(rs1)? | x(rs2)?),
            And { rd, rs1, rs2 } => to_x(rd, x(rs1)? & x(rs2)?),
            Addi { rd, rs1, imm } => to_x(rd, x(rs1)?.wrapping_add(imm)),
            Slli { rd, rs1, imm } => to_x(rd, int_utils::shl(x(rs1)?, imm)),
            Srli { rd, rs1, imm } => to_x(rd, int_utils::shr(x(rs1)?, imm)),
            Srai { rd, rs1, imm } => to_x(rd, int_utils::sra(x(rs1)?, imm)),
            Slti { rd, rs1, imm } => to_x(rd, int_utils::less_signed(x(rs1)?, imm)),
            Sltiu { rd, rs1, imm } => to_x(rd, int_utils::less_unsigned(x(rs1)?, imm)),
            Xori { rd, rs1, imm } => to_x(rd, x(rs1)? ^ imm),
            Ori { rd, rs1, imm } => to_x(rd, x(rs1)? | imm),
            Andi { rd, rs1, imm } => to_x(rd, x(rs1)? & imm),
            Lui { rd, imm } => to_x(rd, imm),
            Auipc { rd, imm } => to_x(rd, pc.wrapping_add(imm)),
            CzeroEqz { rd, rs1, rs2 } => to_x(rd, if x(rs2)? == 0 { 0 } else { x(rs1)? }),
            CzeroNez { rd, rs1, rs2 } => to_x(rd, if x(rs2)? != 0 { 0 } else { x(rs1)? }),

            // RISC-V unprivileged ISA, "F" Standard Extension (float.rs).
            FaddS { rd, rs1, rs2, rm } => float_to_f(rd, float::add(f(rs1)?, f(rs2)?, rm)?),
            FsubS { rd, rs1, rs2, rm } => float_to_f(rd, float::sub(f(rs1)?, f(rs2)?, rm)?),
            FmulS { rd, rs1, rs2, rm } => float_to_f(rd, float::mul(f(rs1)?, f(rs2)?, rm)?),
            FdivS { rd, rs1, rs2, rm } => float_to_f(rd, float::div(f(rs1)?, f(rs2)?, rm)?),
            FsqrtS { rd, rs1, rm, .. } => float_to_f(rd, float::sqrt(f(rs1)?, rm)?),
            FmaddS { rd, rs1, rs2, rs3, rm } => float_to_f(rd, float::mul_add(f(rs1)?, f(rs2)?, f(rs3)?, rm)?),
            FmsubS { rd, rs1, rs2, rs3, rm } => float_to_f(rd, float::mul_sub(f(rs1)?, f(rs2)?, f(rs3)?, rm)?),
            FnmsubS { rd, rs1, rs2, rs3, rm } => float_to_f(rd, float::neg_mul_sub(f(rs1)?, f(rs2)?, f(rs3)?, rm)?),
            FnmaddS { rd, rs1, rs2, rs3, rm } => float_to_f(rd, float::neg_mul_add(f(rs1)?, f(rs2)?, f(rs3)?, rm)?),
            FminmaxS { rd, rs1, rs2, rm } => float_to_f(
                rd,
                match rm {
                    0b000 => float::min(f(rs1)?, f(rs2)?),
                    0b001 => float::max(f(rs1)?, f(rs2)?),
                    _ => return Err(Illegal::IllegalInstruction),
                },
            ),
            FsgnjS { rd, rs1, rs2, rm } => to_f(
                rd,
                match rm {
                    0b000 => float::sgnj(f(rs1)?, f(rs2)?),
                    0b001 => float::sgnjn(f(rs1)?, f(rs2)?),
                    0b010 => float::sgnjx(f(rs1)?, f(rs2)?),
                    _ => return Err(Illegal::IllegalInstruction),
                },
            ),
            FcmpS { rd, rs1, rs2, rm } => float_to_x(
                rd,
                match rm {
                    0b010 => float::eq(f(rs1)?, f(rs2)?),
                    0b001 => float::lt(f(rs1)?, f(rs2)?),
                    0b000 => float::le(f(rs1)?, f(rs2)?),
                    _ => return Err(Illegal::IllegalInstruction),
                },
            ),
            FclassS { rd, rs1, .. } => to_x(rd, float::classify(f(rs1)?)),
            FcvtWS { rd, rs1, rm } => float_to_x(rd, float::to_i32(f(rs1)?, rm)?),
            FcvtWuS { rd, rs1, rm } => float_to_x(rd, float::to_u32(f(rs1)?, rm)?),
            FcvtSW { rd, rs1, rm } => float_to_f(rd, float::from_i32(x(rs1)?, rm)?),
            FcvtSWu { rd, rs1, rm } => float_to_f(rd, float::from_u32(x(rs1)?, rm)?),
            FmvXW { rd, rs1, .. } => to_x(rd, f(rs1)?),
            FmvWX { rd, rs1, .. } => to_f(rd, x(rs1)?),

            Csrrw { .. } | Csrrs { .. } | Csrrc { .. } | Csrrwi { .. } | Csrrsi { .. } | Csrrci { .. } => {
                todo!("CSR instructions")
            }

            // Memory is sequentially consistent, so a fence orders nothing
            // (CONTRACT.md §2, "Memory is sequentially consistent").
            Fence => Vec::new(),

            // These instructions must be dealt with within the warp!
            Beq { .. } | Bne { .. } | Blt { .. } | Bge { .. } | Bltu { .. } | Bgeu { .. }
            | Jal { .. } | Jalr { .. }
            | Lb { .. } | Lh { .. } | Lw { .. } | Lbu { .. } | Lhu { .. } | Flw { .. }
            | Sb { .. } | Sh { .. } | Sw { .. } | Fsw { .. }
            | Binit { .. } | Bsync { .. } | Yield
            | Wdone { .. } => unreachable!("{instruction:?} is not valid for eval_other"),
        };

        // An instruction that can raise a flag accrues it into fflags, so it
        // reads fflags (CONTRACT.md §2, "Initial state").
        let accrues = effects.iter().any(|e| matches!(e, Effect::AccumulateFflags { .. }));
        if accrues && self.fflags.is_none() {
            return Err(Illegal::UnwrittenRegister);
        }
        Ok(effects)
    }
}

#[cfg(test)]
mod tests {
    // Instruction semantics are tested next to the pure functions that compute
    // them (int_utils.rs, float.rs); these tests cover what Thread adds: the
    // registers, `pc`, accruing `fflags`, and illegal acts.

    use super::*;
    use crate::control_unit::Instruction::*;
    use crate::softfloat;

    /// A thread that has written zero to every register and to `fflags`.
    fn test_thread() -> Thread {
        let mut t = Thread::new(0);
        for r in 0..32 {
            t.xregs.write(r, 0);
            t.fregs.write(r, 0);
        }
        t.zero_fflags();
        t
    }

    /// Executes and commits one instruction, as the warp does for each thread.
    fn step(t: &mut Thread, pc: u32, instruction: Instruction) -> Result<(), Illegal> {
        let effects = t.eval_other(pc, instruction)?;
        t.commit(effects);
        Ok(())
    }

    #[test]
    fn x0_reads_as_zero_and_ignores_writes() {
        let mut t = test_thread();
        step(&mut t, 0, Addi { rd: 0, rs1: 0, imm: 5 }).unwrap();
        assert_eq!(t.xregs.read(0), Some(0));
        step(&mut t, 0, Addi { rd: 1, rs1: 0, imm: 7 }).unwrap();
        assert_eq!(t.xregs.read(1), Some(7));
    }

    #[test]
    fn auipc_adds_the_immediate_to_pc_wrapping() {
        let mut t = test_thread();
        step(&mut t, 0xFFFF_F000, Auipc { rd: 1, imm: 0x0000_2000 }).unwrap();
        assert_eq!(t.xregs.read(1), Some(0x0000_1000));
    }

    #[test]
    fn fflags_accrue_across_instructions() {
        let mut t = test_thread();
        t.fregs.write(1, 0x3F80_0000); // 1.0
        t.fregs.write(2, 0x4040_0000); // 3.0
        step(&mut t, 0, FdivS { rd: 3, rs1: 1, rs2: 2, rm: 0b000 }).unwrap(); // inexact
        step(&mut t, 0, FaddS { rd: 4, rs1: 1, rs2: 2, rm: 0b000 }).unwrap(); // exact
        assert_eq!(t.fregs.read(4), Some(0x4080_0000));
        assert_eq!(t.fflags(), Some(softfloat::FLAG_INEXACT));
    }

    #[test]
    fn illegal_acts_return_an_error() {
        let t = test_thread();
        assert_eq!(t.eval_other(0, FaddS { rd: 1, rs1: 1, rs2: 1, rm: 0b101 }), Err(Illegal::ReservedRoundingMode));
        assert_eq!(t.eval_other(0, FsgnjS { rd: 1, rs1: 1, rs2: 1, rm: 0b011 }), Err(Illegal::IllegalInstruction));
        assert_eq!(t.eval_other(0, FcmpS { rd: 1, rs1: 1, rs2: 1, rm: 0b011 }), Err(Illegal::IllegalInstruction));
        assert_eq!(t.eval_other(0, FminmaxS { rd: 1, rs1: 1, rs2: 1, rm: 0b010 }), Err(Illegal::IllegalInstruction));
    }

    #[test]
    fn execute_does_not_change_the_thread() {
        let mut t = test_thread();
        t.fregs.write(1, 0x3F80_0000); // 1.0
        t.fregs.write(2, 0x4040_0000); // 3.0
        let before = t.clone();
        let effects = t.eval_other(0, FdivS { rd: 3, rs1: 1, rs2: 2, rm: 0b000 }).unwrap();
        assert_eq!(t, before);
        assert_eq!(effects.len(), 2);
        assert_eq!(effects[0], Effect::WriteF { rd: 3, value: 0x3EAA_AAAB });
        assert_eq!(effects[1], Effect::AccumulateFflags { flags: softfloat::FLAG_INEXACT });
    }

    #[test]
    fn fmv_moves_bits_between_register_files_without_conversion() {
        let mut t = test_thread();
        const SIGNALING_NAN: u32 = 0x7F80_0001;
        t.xregs.write(1, SIGNALING_NAN);
        step(&mut t, 0, FmvWX { rd: 1, rs1: 1, rm: 0b000 }).unwrap();
        step(&mut t, 0, FmvXW { rd: 2, rs1: 1, rm: 0b000 }).unwrap();
        assert_eq!(t.xregs.read(2), Some(SIGNALING_NAN));
        assert_eq!(t.fflags(), Some(0));
    }

    #[test]
    fn a_new_thread_has_written_nothing() {
        let t = Thread::new(0);
        assert_eq!(t.xregs.read(0), Some(0));
        assert_eq!(t.xregs.read(1), None);
        assert_eq!(t.fregs.read(0), None);
        assert_eq!(t.fflags(), None);
    }

    #[test]
    fn reading_a_register_before_writing_it_is_illegal() {
        // CONTRACT.md §2, "Initial state".
        let mut t = Thread::new(0);
        assert_eq!(t.eval_other(0, Addi { rd: 1, rs1: 2, imm: 0 }), Err(Illegal::UnwrittenRegister));
        assert_eq!(t.eval_other(0, FmvXW { rd: 1, rs1: 2, rm: 0b000 }), Err(Illegal::UnwrittenRegister));
        assert_eq!(t.eval_branch(Beq { rs1: 0, rs2: 2, imm: 8 }), Err(Illegal::UnwrittenRegister));
        assert_eq!(t.eval_jalr(Jalr { rd: 1, rs1: 2, imm: 0 }), Err(Illegal::UnwrittenRegister));
        assert_eq!(t.new_mem_access(Lw { rd: 1, rs1: 2, imm: 0 }), Err(Illegal::UnwrittenRegister));

        // x0 always counts as written, and a write makes a register readable.
        step(&mut t, 0, Addi { rd: 2, rs1: 0, imm: 7 }).unwrap();
        step(&mut t, 0, FmvWX { rd: 2, rs1: 2, rm: 0b000 }).unwrap();
        step(&mut t, 0, FmvXW { rd: 1, rs1: 2, rm: 0b000 }).unwrap();
        assert_eq!(t.xregs.read(1), Some(7));
    }

    #[test]
    fn an_instruction_that_can_raise_a_flag_reads_fflags() {
        // fsgnj raises no flag, so it does not read fflags; fadd accrues into
        // it even when it raises none (CONTRACT.md §2, "Initial state").
        let mut t = Thread::new(0);
        t.fregs.write(1, 0x3F80_0000); // 1.0
        let fadd = FaddS { rd: 2, rs1: 1, rs2: 1, rm: 0b000 };
        assert_eq!(t.eval_other(0, fadd), Err(Illegal::UnwrittenRegister));
        step(&mut t, 0, FsgnjS { rd: 2, rs1: 1, rs2: 1, rm: 0b000 }).unwrap();

        t.zero_fflags();
        step(&mut t, 0, fadd).unwrap();
        assert_eq!(t.fregs.read(2), Some(0x4000_0000)); // 2.0, exact
        assert_eq!(t.fflags(), Some(0));
    }

    #[test]
    fn fence_does_nothing() {
        // CONTRACT.md §2, "Memory is sequentially consistent".
        assert_eq!(Thread::new(0).eval_other(0, Fence), Ok(Vec::new()));
    }
}
