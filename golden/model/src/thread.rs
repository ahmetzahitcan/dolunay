use crate::address_space::{Access, AccessKind, AddressSpace, Region, Store};
use crate::control_unit::{Csr, Instruction};
use crate::float;
use crate::geometry::{THREADS_PER_WARP, WARPS_PER_MACHINE};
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
    WriteFflags { value: u8 },
}

/// What a CSR instruction reads from outside its thread (spec/ISA.md §3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CsrContext {
    pub warp_id: usize,
    /// The leader of the active path: its thread with the lowest ID
    /// (spec/EXECUTION-MODEL.md §1).
    pub leader_id: usize,
    /// How many threads of the active path have a lower ID than this one:
    /// what `xrank` reads (spec/ISA.md §3).
    pub rank: usize,
}

/// How a CSR instruction combines its operand with the CSR's old value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CsrOp {
    Write,
    Set,
    Clear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RegFile {
    X,
    F,
}

/// Whether a [`LoadStore`] loads into `rd` or stores from `rs2`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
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

/// One thread's load or store, decoded and with its address computed: the
/// bytes it accesses, and the register it loads into or stores from. The
/// bytes alone, for the race checker, are an [`Access`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadStore {
    addr: u32,
    align: u32,
    direction: Direction,
    element_size: ElementSize,
    sign_extend: Option<bool>,
}

impl LoadStore {
    /// The first byte accessed, and how many bytes.
    pub fn bytes(&self) -> (u32, u32) {
        (self.addr + self.align, self.element_size.size_in_bytes() as u32)
    }

    /// Returns true if overlaps with `other`.
    pub fn overlap(&self, other: &LoadStore) -> bool {
        let ((self_begin, self_size), (other_begin, other_size)) = (self.bytes(), other.bytes());
        self_begin < other_begin + other_size && other_begin < self_begin + self_size
    }

    /// This thread's access, as a [`Step`](crate::warp::Step) lists it.
    pub fn access(&self, thread_id: usize) -> Access {
        let (address, size) = self.bytes();
        let kind = match self.direction {
            Direction::Load { .. } => AccessKind::Load,
            Direction::Store { .. } => AccessKind::Store,
        };
        Access { thread_ids: vec![thread_id], address, size, kind }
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

    /// Reads xr as an instruction does.
    pub fn x(&self, r: u8) -> Result<u32, Illegal> {
        self.xregs.read(r).ok_or(Illegal::UnwrittenRegister)
    }

    /// Reads fr as an instruction does.
    pub fn f(&self, r: u8) -> Result<u32, Illegal> {
        self.fregs.read(r).ok_or(Illegal::UnwrittenRegister)
    }

    /// Evaluates the load or store `instruction` makes on this thread: the
    /// bytes it accesses, and the register it loads into or stores from.
    /// Returns an error if the address is not aligned to the access size,
    /// or if the memory region is unmapped.
    ///
    /// Panics: If instruction is not a load or store.
    pub fn new_load_store(&self, instruction: Instruction) -> Result<LoadStore, Illegal> {
        use Instruction::*;
        let addr_align = |rs1, imm| self.x(rs1).map(|base: u32| extract_alignment(base.wrapping_add(imm)));

        let (addr, align) = match instruction {
            Lb { rs1, imm, .. } | Lbu { rs1, imm, .. } | Sb { rs1, imm, .. }
            | Lh { rs1, imm, ..} | Lhu {rs1, imm, ..} | Sh {rs1, imm, ..}
            | Lw { rs1, imm, .. } | Sw { rs1, imm, .. }
            | Flw { rs1, imm, .. } | Fsw { rs1, imm, .. } => addr_align(rs1, imm)?,

            _ => unreachable!("{instruction:?} is not a load or store"),
        };

        if Region::of(addr) == Region::Unmapped {
            return Err(Illegal::UnmappedAddress);
        }

        let element_size = match instruction {
            Lb { .. } | Lbu { .. } | Sb { .. } => ElementSize::Byte,
            Lh { .. } | Lhu { .. } | Sh { .. } => ElementSize::Half,
            Lw { .. } | Sw { .. } | Flw { .. } | Fsw { .. } => ElementSize::Word,
            _ => unreachable!("{instruction:?} is not a load or store"),
        };

        if !element_size.is_aligned(align) {
            return Err(Illegal::UnalignedAccess);
        }

        let direction = match instruction {
            Lb { rd, .. } | Lh { rd, .. } | Lw { rd, .. }
            | Lbu { rd, .. } | Lhu { rd, .. } => Direction::Load{ rd, file: RegFile::X },
            Flw { rd, .. } => Direction::Load{ rd, file: RegFile::F },

            Sb { rs2, .. } | Sh { rs2, .. } | Sw { rs2, .. } => Direction::Store{ rs2, file: RegFile::X },
            Fsw { rs2, .. } => Direction::Store{ rs2, file: RegFile::F },

            _ => unreachable!("{instruction:?} is not a load or store"),
        };

        let sign_extend = match instruction {
            Lb { .. } | Lh { .. } => Some(true),
            Lbu { .. } | Lhu { .. } => Some(false),
            Lw { .. } | Flw { .. } | Sb { .. } | Sh { .. } | Sw { .. } | Fsw { .. } => None,
            _ => unreachable!("{instruction:?} is not a load or store"),
        };

        Ok(LoadStore {
            addr,
            align,
            direction,
            element_size,
            sign_extend,
        })
    }

    /// Evaluates the Effect operation generated by a load in LoadStore.
    /// Returns an error if a byte it reads has no value yet.
    ///
    /// Panics: If `load_store` is not a load, or if it is badly formed.
    pub fn eval_load(&self, load_store: LoadStore, address_space: &AddressSpace) -> Result<Effect, Illegal> {
        let Direction::Load { rd, file } = load_store.direction else { panic!("{load_store:?} is not a load"); };
        let size = load_store.element_size.size_in_bytes() as u32;
        let value = address_space.load(load_store.addr + load_store.align, size)?;
        let sign_extend = || load_store.sign_extend.expect("LoadStore is badly formed");
        let value = match load_store.element_size {
            ElementSize::Byte if sign_extend() => int_utils::sext8(value as u8),
            ElementSize::Half if sign_extend() => int_utils::sext16(value as u16),
            ElementSize::Byte | ElementSize::Half | ElementSize::Word => value,
        };
        Ok(match file {
            RegFile::X => Effect::WriteX { rd, value },
            RegFile::F => Effect::WriteF { rd, value },
        })
    }

    /// Evaluates the Store operation generated by a store in LoadStore:
    /// the low bytes of rs2 that it writes, and only those, so that stores to
    /// different bytes of one word do not overwrite each other.
    ///
    /// Panics: If `load_store` is not a store.
    pub fn eval_store(&self, warp_id: usize, load_store: LoadStore, address_space: &AddressSpace) -> Result<Store, Illegal> {
        let Direction::Store { rs2, file } = load_store.direction else { panic!("{load_store:?} is not a store"); };
        let value = match file {
            RegFile::X => self.x(rs2)?,
            RegFile::F => self.f(rs2)?,
        };
        address_space.eval_store(
            warp_id,
            load_store.addr + load_store.align,
            load_store.element_size.size_in_bytes() as u32,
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

    /// Applies the effects that evaluating an instruction computed, in order.
    pub fn commit(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::WriteX { rd, value } => self.xregs.write(rd, value),
                Effect::WriteF { rd, value } => self.fregs.write(rd, value),
                Effect::AccumulateFflags { flags } => {
                    *self.fflags.as_mut().expect("eval checks that fflags was written") |= flags
                }
                Effect::WriteFflags { value } => self.fflags = Some(value),
            }
        }
    }

    /// Evaluates what `instruction` does to this thread, without changing it.
    /// The warp computes every thread's effects before it commits any, so an
    /// instruction that is illegal on one thread changes none (CONTRACT.md §1,
    /// guarantee 2).
    /// 
    /// Panics: If `instruction` is one of load, store, branch, jump or warp-level types,
    /// or one `check_instruction` rejects.
    pub fn eval_other(&self, pc: u32, instruction: Instruction) -> Result<Vec<Effect>, Illegal> {
        use Instruction::*;
        let x = |r| self.x(r);
        let f = |r| self.f(r);
        let to_x = |rd, value| Vec::from([Effect::WriteX { rd, value }]);
        let to_f = |rd, value| Vec::from([Effect::WriteF { rd, value }]);
        let rounded = |r: Result<float::Output, float::Error>| r.expect("check_instruction rejects a reserved rounding mode");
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
            FaddS { rd, rs1, rs2, rm } => float_to_f(rd, rounded(float::add(f(rs1)?, f(rs2)?, rm))),
            FsubS { rd, rs1, rs2, rm } => float_to_f(rd, rounded(float::sub(f(rs1)?, f(rs2)?, rm))),
            FmulS { rd, rs1, rs2, rm } => float_to_f(rd, rounded(float::mul(f(rs1)?, f(rs2)?, rm))),
            FdivS { rd, rs1, rs2, rm } => float_to_f(rd, rounded(float::div(f(rs1)?, f(rs2)?, rm))),
            FsqrtS { rd, rs1, rm, .. } => float_to_f(rd, rounded(float::sqrt(f(rs1)?, rm))),
            FmaddS { rd, rs1, rs2, rs3, rm } => float_to_f(rd, rounded(float::mul_add(f(rs1)?, f(rs2)?, f(rs3)?, rm))),
            FmsubS { rd, rs1, rs2, rs3, rm } => float_to_f(rd, rounded(float::mul_sub(f(rs1)?, f(rs2)?, f(rs3)?, rm))),
            FnmsubS { rd, rs1, rs2, rs3, rm } => float_to_f(rd, rounded(float::neg_mul_sub(f(rs1)?, f(rs2)?, f(rs3)?, rm))),
            FnmaddS { rd, rs1, rs2, rs3, rm } => float_to_f(rd, rounded(float::neg_mul_add(f(rs1)?, f(rs2)?, f(rs3)?, rm))),
            FminmaxS { rd, rs1, rs2, rm } => float_to_f(
                rd,
                match rm {
                    0b000 => float::min(f(rs1)?, f(rs2)?),
                    0b001 => float::max(f(rs1)?, f(rs2)?),
                    _ => unreachable!("check_instruction rejects {instruction:?}"),
                },
            ),
            FsgnjS { rd, rs1, rs2, rm } => to_f(
                rd,
                match rm {
                    0b000 => float::sgnj(f(rs1)?, f(rs2)?),
                    0b001 => float::sgnjn(f(rs1)?, f(rs2)?),
                    0b010 => float::sgnjx(f(rs1)?, f(rs2)?),
                    _ => unreachable!("check_instruction rejects {instruction:?}"),
                },
            ),
            FcmpS { rd, rs1, rs2, rm } => float_to_x(
                rd,
                match rm {
                    0b010 => float::eq(f(rs1)?, f(rs2)?),
                    0b001 => float::lt(f(rs1)?, f(rs2)?),
                    0b000 => float::le(f(rs1)?, f(rs2)?),
                    _ => unreachable!("check_instruction rejects {instruction:?}"),
                },
            ),
            FclassS { rd, rs1, .. } => to_x(rd, float::classify(f(rs1)?)),
            FcvtWS { rd, rs1, rm } => float_to_x(rd, rounded(float::to_i32(f(rs1)?, rm))),
            FcvtWuS { rd, rs1, rm } => float_to_x(rd, rounded(float::to_u32(f(rs1)?, rm))),
            FcvtSW { rd, rs1, rm } => float_to_f(rd, rounded(float::from_i32(x(rs1)?, rm))),
            FcvtSWu { rd, rs1, rm } => float_to_f(rd, rounded(float::from_u32(x(rs1)?, rm))),
            FmvXW { rd, rs1, .. } => to_x(rd, f(rs1)?),
            FmvWX { rd, rs1, .. } => to_f(rd, x(rs1)?),

            Fence => Vec::new(),

            // These instructions must be dealt with within the warp!
            Beq { .. } | Bne { .. } | Blt { .. } | Bge { .. } | Bltu { .. } | Bgeu { .. }
            | Jal { .. } | Jalr { .. }
            | Lb { .. } | Lh { .. } | Lw { .. } | Lbu { .. } | Lhu { .. } | Flw { .. }
            | Sb { .. } | Sh { .. } | Sw { .. } | Fsw { .. }
            | Csrrw { .. } | Csrrs { .. } | Csrrc { .. } | Csrrwi { .. } | Csrrsi { .. } | Csrrci { .. }
            | Binit { .. } | Bsync { .. } | Yield
            | WamoAdd { .. } | WamoAnd { .. } | WamoOr { .. } | WamoXor { .. }
            | WamoMin { .. } | WamoMax { .. } | WamoMinu { .. } | WamoMaxu { .. }
            | Sig { .. } | Wait { .. } | DmaGet { .. } | DmaPut { .. }
            | Wdone => unreachable!("{instruction:?} is not valid for eval_other"),
        };

        // An instruction that can raise a flag accrues it into fflags, so it
        // reads fflags (CONTRACT.md §2, "Initial state").
        let accrues = effects.iter().any(|e| matches!(e, Effect::AccumulateFflags { .. }));
        if accrues && self.fflags.is_none() {
            return Err(Illegal::UnwrittenRegister);
        }
        Ok(effects)
    }

    /// Evaluates a Zicsr instruction on this thread, without changing it.
    ///
    /// Panics: If `instruction` is not a CSR instruction, or is one
    /// `check_instruction` rejects.
    pub fn eval_csr(&self, instruction: Instruction, context: CsrContext) -> Result<Vec<Effect>, Illegal> {
        use Instruction::*;
        // Whether an instruction reads and writes its CSR is Zicsr's (RISC-V
        // unprivileged ISA, "Zicsr", "CSR Instructions"; spec/ISA.md §3):
        // csrrw and csrrwi read only if rd != x0, and always write; the others
        // always read, and write only if rs1 != x0 or uimm != 0. `operand` is
        // `None` when the instruction does not write.
        let register = |rs1| if rs1 == 0 { Ok(None) } else { self.x(rs1).map(Some) };
        let immediate = |uimm: u8| (uimm != 0).then_some(u32::from(uimm));
        let (rd, csr, op, operand) = match instruction {
            Csrrw { rd, rs1, csr } => (rd, csr, CsrOp::Write, Some(self.x(rs1)?)),
            Csrrwi { rd, uimm, csr } => (rd, csr, CsrOp::Write, Some(u32::from(uimm))),
            Csrrs { rd, rs1, csr } => (rd, csr, CsrOp::Set, register(rs1)?),
            Csrrsi { rd, uimm, csr } => (rd, csr, CsrOp::Set, immediate(uimm)),
            Csrrc { rd, rs1, csr } => (rd, csr, CsrOp::Clear, register(rs1)?),
            Csrrci { rd, uimm, csr } => (rd, csr, CsrOp::Clear, immediate(uimm)),
            _ => unreachable!("{instruction:?} is not a CSR instruction"),
        };

        let reads = op != CsrOp::Write || rd != 0;
        let old = if reads { Some(self.read_csr(csr, context)?) } else { None };

        let mut effects = Vec::new();
        if let Some(old) = old {
            effects.push(Effect::WriteX { rd, value: old });
        }
        if let Some(operand) = operand {
            let new = match (op, old) {
                (CsrOp::Write, _) => operand,
                (CsrOp::Set, Some(old)) => old | operand,
                (CsrOp::Clear, Some(old)) => old & !operand,
                (_, None) => unreachable!("csrrs and csrrc always read"),
            };
            effects.push(write_csr(csr, new)?);
        }
        Ok(effects)
    }

    /// What reading `csr` gives on this thread (spec/ISA.md §3).
    fn read_csr(&self, csr: Csr, context: CsrContext) -> Result<u32, Illegal> {
        Ok(match csr {
            // fcsr's frm field and bits 31:8 read as zero.
            Csr::FFLAGS | Csr::FCSR => self.fflags.map(u32::from).ok_or(Illegal::UnwrittenRegister)?,
            Csr::FRM => 0,
            Csr::XWARPID => context.warp_id as u32,
            Csr::XTHRID => self.thread_id as u32,
            Csr::XROLE => u32::from(self.thread_id != context.leader_id),
            Csr::XTHRCNT => THREADS_PER_WARP as u32,
            Csr::XWARPCNT => WARPS_PER_MACHINE as u32,
            Csr::XRANK => context.rank as u32,
            csr if csr.is_timing() => todo!("timing CSRs: TBD (spec/ISA.md §3)"),
            _ => unreachable!("check_instruction rejects {csr:?}"),
        })
    }
}

/// Checks the rules that `instruction` breaks whichever thread executes it: a
/// reserved rounding mode, a field value RISC-V assigns no instruction to, a
/// CSR spec/ISA.md §3 does not list, and a write to a read-only CSR. They
/// depend on the instruction word alone, so the warp checks them once for the
/// path, before it evaluates any thread, and they are never a thread's fault
/// (CONTRACT.md §4).
pub fn check_instruction(instruction: Instruction) -> Result<(), Illegal> {
    use Instruction::*;
    match instruction {
        FaddS { rm, .. } | FsubS { rm, .. } | FmulS { rm, .. } | FdivS { rm, .. } | FsqrtS { rm, .. }
        | FmaddS { rm, .. } | FmsubS { rm, .. } | FnmsubS { rm, .. } | FnmaddS { rm, .. }
        | FcvtWS { rm, .. } | FcvtWuS { rm, .. } | FcvtSW { rm, .. } | FcvtSWu { rm, .. } => {
            Ok(float::check_rounding_mode(rm)?)
        }
        // Here `rm` is funct3, which selects the operation (FINDINGS.md F7).
        FminmaxS { rm, .. } if rm > 0b001 => Err(Illegal::IllegalInstruction),
        FsgnjS { rm, .. } | FcmpS { rm, .. } if rm > 0b010 => Err(Illegal::IllegalInstruction),
        // Whether a CSR instruction writes is Zicsr's: see `Thread::eval_csr`.
        Csrrw { csr, .. } | Csrrwi { csr, .. } => check_csr(csr, true),
        Csrrs { rs1, csr, .. } | Csrrc { rs1, csr, .. } => check_csr(csr, rs1 != 0),
        Csrrsi { uimm, csr, .. } | Csrrci { uimm, csr, .. } => check_csr(csr, uimm != 0),
        _ => Ok(()),
    }
}

/// Whether an instruction may access `csr`, and write it if `writes`
/// (spec/ISA.md §3).
fn check_csr(csr: Csr, writes: bool) -> Result<(), Illegal> {
    match csr {
        Csr::FFLAGS | Csr::FCSR => Ok(()),
        Csr::FRM | Csr::XWARPID | Csr::XTHRID | Csr::XROLE | Csr::XTHRCNT | Csr::XWARPCNT | Csr::XRANK => {
            if writes { Err(Illegal::ReadOnlyCsr) } else { Ok(()) }
        }
        // TBD (spec/ISA.md §3): evaluating an access to one is `todo!()`.
        csr if csr.is_timing() => Ok(()),
        _ => Err(Illegal::NoSuchCsr),
    }
}

/// The effect of writing `value` to `csr` (spec/ISA.md §3).
///
/// Panics: If `check_instruction` rejects the write.
fn write_csr(csr: Csr, value: u32) -> Result<Effect, Illegal> {
    // fflags is fcsr[4:0] (RISC-V unprivileged ISA, "F", "Floating-Point
    // Control and Status Register").
    let fflags = Effect::WriteFflags { value: (value & 0x1F) as u8 };
    match csr {
        Csr::FFLAGS => Ok(fflags),
        // A nonzero frm field is illegal; bits 31:8 ignore writes.
        Csr::FCSR if (value >> 5) & 0b111 != 0 => Err(Illegal::NonzeroFrm),
        Csr::FCSR => Ok(fflags),
        csr if csr.is_timing() => todo!("timing CSRs: TBD (spec/ISA.md §3)"),
        _ => unreachable!("check_instruction rejects a write to {csr:?}"),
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

    /// Warp 3, in a path led by thread 0, with one thread below this one.
    const CONTEXT: CsrContext = CsrContext { warp_id: 3, leader_id: 0, rank: 1 };

    /// `csrwi fflags, 0`, which writes `fflags` without reading it.
    const ZERO_FFLAGS: Instruction = Csrrwi { rd: 0, uimm: 0, csr: Csr::FFLAGS };

    /// A thread that has written zero to every register and to `fflags`.
    fn test_thread() -> Thread {
        let mut t = Thread::new(0);
        for r in 0..32 {
            t.xregs.write(r, 0);
            t.fregs.write(r, 0);
        }
        csr(&mut t, ZERO_FFLAGS).unwrap();
        t
    }

    /// Executes and commits one instruction, as the warp does for each thread.
    fn step(t: &mut Thread, pc: u32, instruction: Instruction) -> Result<(), Illegal> {
        check_instruction(instruction)?;
        let effects = t.eval_other(pc, instruction)?;
        t.commit(effects);
        Ok(())
    }

    /// Executes and commits one CSR instruction in `CONTEXT`.
    fn csr(t: &mut Thread, instruction: Instruction) -> Result<(), Illegal> {
        check_instruction(instruction)?;
        let effects = t.eval_csr(instruction, CONTEXT)?;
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
    fn an_instruction_illegal_for_every_thread_fails_its_check() {
        assert_eq!(check_instruction(FaddS { rd: 1, rs1: 1, rs2: 1, rm: 0b101 }), Err(Illegal::ReservedRoundingMode));
        assert_eq!(check_instruction(FsgnjS { rd: 1, rs1: 1, rs2: 1, rm: 0b011 }), Err(Illegal::IllegalInstruction));
        assert_eq!(check_instruction(FcmpS { rd: 1, rs1: 1, rs2: 1, rm: 0b011 }), Err(Illegal::IllegalInstruction));
        assert_eq!(check_instruction(FminmaxS { rd: 1, rs1: 1, rs2: 1, rm: 0b010 }), Err(Illegal::IllegalInstruction));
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
    fn fence_does_nothing() {
        // spec/ISA.md §2: fence, fence.tso and pause alike.
        for word in [0x0FF0_000F, 0x8330_000F, 0x0100_000F] {
            assert_eq!(crate::control_unit::decode(word), Some(Fence));
        }
        let mut t = test_thread();
        t.xregs.write(1, 5);
        let before = t.clone();
        step(&mut t, 0, Fence).unwrap();
        assert_eq!(t, before);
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
        assert_eq!(t.new_load_store(Lw { rd: 1, rs1: 2, imm: 0 }), Err(Illegal::UnwrittenRegister));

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

        csr(&mut t, ZERO_FFLAGS).unwrap();
        step(&mut t, 0, fadd).unwrap();
        assert_eq!(t.fregs.read(2), Some(0x4000_0000)); // 2.0, exact
        assert_eq!(t.fflags(), Some(0));
    }

    // CSRs (spec/ISA.md §3).

    #[test]
    fn csrwi_writes_fflags_without_reading_it_unless_rd_is_not_x0() {
        let mut t = Thread::new(0);
        let read_and_zero = Csrrwi { rd: 1, uimm: 0, csr: Csr::FFLAGS };
        assert_eq!(t.eval_csr(read_and_zero, CONTEXT), Err(Illegal::UnwrittenRegister));
        csr(&mut t, ZERO_FFLAGS).unwrap();
        assert_eq!(t.fflags(), Some(0));
        csr(&mut t, read_and_zero).unwrap();
        assert_eq!(t.xregs.read(1), Some(0));
    }

    #[test]
    fn csrrs_and_csrrc_set_and_clear_bits_and_return_the_old_value() {
        let mut t = test_thread();
        csr(&mut t, Csrrwi { rd: 0, uimm: 0b10101, csr: Csr::FFLAGS }).unwrap();
        t.xregs.write(2, 0b00010);
        csr(&mut t, Csrrs { rd: 1, rs1: 2, csr: Csr::FFLAGS }).unwrap();
        assert_eq!(t.xregs.read(1), Some(0b10101));
        assert_eq!(t.fflags(), Some(0b10111));
        csr(&mut t, Csrrci { rd: 1, uimm: 0b00011, csr: Csr::FFLAGS }).unwrap();
        assert_eq!(t.xregs.read(1), Some(0b10111));
        assert_eq!(t.fflags(), Some(0b10100));
    }

    #[test]
    fn csrrs_reads_its_register_operand_unless_it_is_x0() {
        let mut t = Thread::new(0);
        csr(&mut t, ZERO_FFLAGS).unwrap();
        assert_eq!(t.eval_csr(Csrrs { rd: 1, rs1: 2, csr: Csr::FFLAGS }, CONTEXT), Err(Illegal::UnwrittenRegister));
        csr(&mut t, Csrrs { rd: 1, rs1: 0, csr: Csr::FFLAGS }).unwrap();
        assert_eq!(t.xregs.read(1), Some(0));
    }

    #[test]
    fn fcsr_holds_fflags_and_a_zero_frm_field() {
        let mut t = test_thread();
        // Bits 31:8 ignore writes and read as zero.
        t.xregs.write(2, 0xFFFF_FF1F);
        csr(&mut t, Csrrw { rd: 0, rs1: 2, csr: Csr::FCSR }).unwrap();
        assert_eq!(t.fflags(), Some(0x1F));
        csr(&mut t, Csrrs { rd: 1, rs1: 0, csr: Csr::FCSR }).unwrap();
        assert_eq!(t.xregs.read(1), Some(0x1F));

        for frm in 1..8 {
            t.xregs.write(2, frm << 5);
            assert_eq!(t.eval_csr(Csrrw { rd: 0, rs1: 2, csr: Csr::FCSR }, CONTEXT), Err(Illegal::NonzeroFrm));
            assert_eq!(t.eval_csr(Csrrs { rd: 0, rs1: 2, csr: Csr::FCSR }, CONTEXT), Err(Illegal::NonzeroFrm));
        }
        // Clearing frm bits leaves them zero.
        t.xregs.write(2, 0xE0);
        csr(&mut t, Csrrc { rd: 0, rs1: 2, csr: Csr::FCSR }).unwrap();
    }

    #[test]
    fn frm_reads_as_zero_and_is_read_only() {
        let mut t = test_thread();
        t.xregs.write(1, 7);
        csr(&mut t, Csrrs { rd: 1, rs1: 0, csr: Csr::FRM }).unwrap();
        assert_eq!(t.xregs.read(1), Some(0));
        // A write is illegal whatever its value.
        assert_eq!(check_instruction(Csrrwi { rd: 0, uimm: 0, csr: Csr::FRM }), Err(Illegal::ReadOnlyCsr));
        assert_eq!(check_instruction(Csrrw { rd: 1, rs1: 0, csr: Csr::FRM }), Err(Illegal::ReadOnlyCsr));
    }

    #[test]
    fn id_csrs_read_the_thread_and_its_warp_and_are_read_only() {
        let mut t = Thread::new(2);
        let read = |t: &mut Thread, csr, context| {
            t.commit(t.eval_csr(Csrrs { rd: 1, rs1: 0, csr }, context).unwrap());
            t.xregs.read(1).unwrap()
        };
        assert_eq!(read(&mut t, Csr::XWARPID, CONTEXT), 3);
        assert_eq!(read(&mut t, Csr::XTHRID, CONTEXT), 2);
        assert_eq!(read(&mut t, Csr::XROLE, CONTEXT), 1);
        assert_eq!(read(&mut t, Csr::XROLE, CsrContext { warp_id: 3, leader_id: 2, rank: 0 }), 0);
        assert_eq!(read(&mut t, Csr::XTHRCNT, CONTEXT), THREADS_PER_WARP as u32);
        assert_eq!(read(&mut t, Csr::XWARPCNT, CONTEXT), WARPS_PER_MACHINE as u32);
        assert_eq!(read(&mut t, Csr::XRANK, CONTEXT), 1);

        // rs1 != x0 writes, even a zero value.
        t.xregs.write(5, 0);
        for id in [Csr::XWARPID, Csr::XTHRID, Csr::XROLE, Csr::XTHRCNT, Csr::XWARPCNT, Csr::XRANK] {
            assert_eq!(check_instruction(Csrrs { rd: 1, rs1: 5, csr: id }), Err(Illegal::ReadOnlyCsr), "{id:?}");
            assert_eq!(check_instruction(Csrrwi { rd: 0, uimm: 0, csr: id }), Err(Illegal::ReadOnlyCsr), "{id:?}");
        }
    }

    #[test]
    fn a_csr_the_isa_does_not_list_is_illegal() {
        const MHARTID: Csr = Csr(0xF14); // RISC-V privileged ISA; Dolunay has none
        for c in [MHARTID, Csr(0x004), Csr(0xCC6)] {
            assert_eq!(check_instruction(Csrrs { rd: 1, rs1: 0, csr: c }), Err(Illegal::NoSuchCsr), "{c:?}");
            assert_eq!(check_instruction(Csrrw { rd: 0, rs1: 0, csr: c }), Err(Illegal::NoSuchCsr), "{c:?}");
        }
    }
}
