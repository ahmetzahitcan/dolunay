//! RISC-V and Dolunay instruction words for tests that write programs. For
//! tests only; the decoder's own tests check it against other words.

use std::rc::Rc;

use crate::address_space::{AddressSpace, ROM_SIZE};
use crate::geometry::SCRATCHPAD_BASE;

pub const CSRR_X5_XWARPID: u32 = 0xCC0022F3; // csrrs x5, xwarpid, x0
pub const CSRR_X6_XTHRID: u32 = 0xCC102373; // csrrs x6, xthrid, x0
pub const LUI_X10_SCRATCHPAD: u32 = SCRATCHPAD_BASE | 10 << 7 | 0x37;
pub const SLLI_X11_X6_2: u32 = 0x00231593;
pub const J_SELF: u32 = 0x0000006F; // jal x0, 0
pub const YIELD: u32 = 0x0000400B; // spec/ISA.md §4
pub const WDONE: u32 = 0x0000000B; // spec/ISA.md §4

/// The funct7 of each `wamo.<op>` (spec/ISA.md §4).
pub const ADD: u32 = 0b0000000;
pub const XOR: u32 = 0b0010000;
pub const OR: u32 = 0b0100000;
pub const AND: u32 = 0b0110000;
pub const MIN: u32 = 0b1000000;
pub const MAX: u32 = 0b1010000;
pub const MINU: u32 = 0b1100000;
pub const MAXU: u32 = 0b1110000;

/// The immediate of an instruction that is not a branch or a jump.
fn immediate(imm: i32) -> u32 {
    assert!((-(1 << 11)..1 << 11).contains(&imm), "the immediate {imm} does not fit");
    imm as u32
}
/// The offset of a branch or a jump, forward or backward, whose sign bit is
/// bit `sign`.
fn offset(offset: i32, sign: u32) -> u32 {
    assert!(offset % 4 == 0, "the offset {offset} is not to an instruction");
    assert!((-(1 << sign)..1 << sign).contains(&offset), "the offset {offset} does not fit");
    offset as u32
}

pub fn addi(rd: u32, rs1: u32, imm: i32) -> u32 {
    immediate(imm) << 20 | rs1 << 15 | rd << 7 | 0x13
}
pub fn add(rd: u32, rs1: u32, rs2: u32) -> u32 {
    rs2 << 20 | rs1 << 15 | rd << 7 | 0x33
}
fn load(funct3: u32, rd: u32, rs1: u32, imm: i32) -> u32 {
    immediate(imm) << 20 | rs1 << 15 | funct3 << 12 | rd << 7 | 0x03
}
pub fn lb(rd: u32, rs1: u32, imm: i32) -> u32 {
    load(0, rd, rs1, imm)
}
pub fn lh(rd: u32, rs1: u32, imm: i32) -> u32 {
    load(1, rd, rs1, imm)
}
pub fn lw(rd: u32, rs1: u32, imm: i32) -> u32 {
    load(2, rd, rs1, imm)
}
pub fn lbu(rd: u32, rs1: u32, imm: i32) -> u32 {
    load(4, rd, rs1, imm)
}
pub fn lhu(rd: u32, rs1: u32, imm: i32) -> u32 {
    load(5, rd, rs1, imm)
}
fn store(funct3: u32, rs2: u32, rs1: u32, imm: i32) -> u32 {
    let imm = immediate(imm);
    (imm >> 5) << 25 | rs2 << 20 | rs1 << 15 | funct3 << 12 | (imm & 31) << 7 | 0x23
}
pub fn sb(rs2: u32, rs1: u32, imm: i32) -> u32 {
    store(0, rs2, rs1, imm)
}
pub fn sh(rs2: u32, rs1: u32, imm: i32) -> u32 {
    store(1, rs2, rs1, imm)
}
pub fn sw(rs2: u32, rs1: u32, imm: i32) -> u32 {
    store(2, rs2, rs1, imm)
}
fn branch(funct3: u32, rs1: u32, rs2: u32, by: i32) -> u32 {
    let by = offset(by, 12);
    let high = (by >> 12 & 1) << 31 | (by >> 5 & 63) << 25;
    let low = (by >> 1 & 15) << 8 | (by >> 11 & 1) << 7;
    high | rs2 << 20 | rs1 << 15 | funct3 << 12 | low | 0x63
}
pub fn beq(rs1: u32, rs2: u32, offset: i32) -> u32 {
    branch(0, rs1, rs2, offset)
}
pub fn bne(rs1: u32, rs2: u32, offset: i32) -> u32 {
    branch(1, rs1, rs2, offset)
}
pub fn bltu(rs1: u32, rs2: u32, offset: i32) -> u32 {
    branch(6, rs1, rs2, offset)
}
pub fn bgeu(rs1: u32, rs2: u32, offset: i32) -> u32 {
    branch(7, rs1, rs2, offset)
}
/// `jal x0, offset`.
pub fn j(by: i32) -> u32 {
    let by = offset(by, 20);
    (by >> 20 & 1) << 31 | (by >> 1 & 0x3FF) << 21 | (by >> 11 & 1) << 20 | (by >> 12 & 0xFF) << 12 | 0x6F
}
/// `wamo.<op> rd, rs2, (rs1)`.
pub fn wamo(funct7: u32, rd: u32, rs2: u32, rs1: u32) -> u32 {
    funct7 << 25 | rs2 << 20 | rs1 << 15 | rd << 7 | 0x5B
}
pub fn binit(rs1: u32) -> u32 {
    rs1 << 15 | 1 << 12 | 0x0B
}
pub fn bsync(rs1: u32) -> u32 {
    rs1 << 15 | 2 << 12 | 0x0B
}
/// `sig` on signal `id`, through x20.
pub fn sig(id: u32) -> [u32; 2] {
    [addi(20, 0, id as i32), 20 << 15 | 0x500B]
}
/// `wait` for signal `id` to reach `target`, through x20 and x21.
pub fn wait(id: u32, target: u32) -> [u32; 3] {
    let [id, wait] = wait_register(id, 21);
    [id, addi(21, 0, target as i32), wait]
}
/// `wait` for signal `id`, through x20, to reach the target in x`rs2`.
pub fn wait_register(id: u32, rs2: u32) -> [u32; 2] {
    [addi(20, 0, id as i32), rs2 << 20 | 20 << 15 | 0x105B]
}
/// R4-type on custom-1 (spec/MEMORY.md §4).
fn transfer(funct3: u32, rd: u32, rs1: u32, rs2: u32, rs3: u32) -> u32 {
    rs3 << 27 | rs2 << 20 | rs1 << 15 | funct3 << 12 | rd << 7 | 0x2B
}
pub fn dma_get(rd: u32, rs1: u32, rs2: u32, rs3: u32) -> u32 {
    transfer(0, rd, rs1, rs2, rs3)
}
pub fn dma_put(rd: u32, rs1: u32, rs2: u32, rs3: u32) -> u32 {
    transfer(1, rd, rs1, rs2, rs3)
}

/// An address space whose ROM holds `words` from address 0.
pub fn rom_of(words: &[u32]) -> AddressSpace {
    let mut rom = [0; ROM_SIZE];
    for (i, w) in words.iter().enumerate() {
        rom[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
    }
    AddressSpace::new(Rc::new(rom))
}

#[test]
fn the_words_are_what_they_say() {
    use crate::control_unit::{decode, Csr, Instruction::*};
    assert_eq!(decode(CSRR_X5_XWARPID), Some(Csrrs { rd: 5, rs1: 0, csr: Csr::XWARPID }));
    assert_eq!(decode(CSRR_X6_XTHRID), Some(Csrrs { rd: 6, rs1: 0, csr: Csr::XTHRID }));
    assert_eq!(decode(LUI_X10_SCRATCHPAD), Some(Lui { rd: 10, imm: SCRATCHPAD_BASE }));
    assert_eq!(decode(SLLI_X11_X6_2), Some(Slli { rd: 11, rs1: 6, imm: 2 }));
    assert_eq!(decode(J_SELF), Some(Jal { rd: 0, imm: 0 }));
    assert_eq!(decode(YIELD), Some(Yield));
    assert_eq!(decode(WDONE), Some(Wdone));
    for imm in [5, -1, -2048, 2047] {
        assert_eq!(decode(addi(20, 9, imm)), Some(Addi { rd: 20, rs1: 9, imm: imm as u32 }));
    }
    for imm in [-1, -4, -2048, 2047] {
        let (rd, rs1, rs2, bits) = (7, 12, 5, imm as u32);
        assert_eq!(decode(lb(7, 12, imm)), Some(Lb { rd, rs1, imm: bits }));
        assert_eq!(decode(lbu(7, 12, imm)), Some(Lbu { rd, rs1, imm: bits }));
        assert_eq!(decode(lh(7, 12, imm)), Some(Lh { rd, rs1, imm: bits }));
        assert_eq!(decode(lhu(7, 12, imm)), Some(Lhu { rd, rs1, imm: bits }));
        assert_eq!(decode(lw(7, 12, imm)), Some(Lw { rd, rs1, imm: bits }));
        assert_eq!(decode(sb(5, 12, imm)), Some(Sb { rs1, rs2, imm: bits }));
        assert_eq!(decode(sh(5, 12, imm)), Some(Sh { rs1, rs2, imm: bits }));
        assert_eq!(decode(sw(5, 12, imm)), Some(Sw { rs1, rs2, imm: bits }));
    }
    assert_eq!(decode(add(11, 11, 10)), Some(Add { rd: 11, rs1: 11, rs2: 10 }));
    assert_eq!(decode(lw(7, 11, 124)), Some(Lw { rd: 7, rs1: 11, imm: 124 }));
    assert_eq!(decode(lb(7, 12, 3)), Some(Lb { rd: 7, rs1: 12, imm: 3 }));
    assert_eq!(decode(lbu(7, 12, 3)), Some(Lbu { rd: 7, rs1: 12, imm: 3 }));
    assert_eq!(decode(lh(7, 12, 2)), Some(Lh { rd: 7, rs1: 12, imm: 2 }));
    assert_eq!(decode(lhu(7, 12, 2)), Some(Lhu { rd: 7, rs1: 12, imm: 2 }));
    assert_eq!(decode(sh(5, 12, 1038)), Some(Sh { rs1: 12, rs2: 5, imm: 1038 }));
    assert_eq!(decode(sw(5, 11, 1036)), Some(Sw { rs1: 11, rs2: 5, imm: 1036 }));
    assert_eq!(decode(sb(5, 12, 1)), Some(Sb { rs1: 12, rs2: 5, imm: 1 }));
    assert_eq!(decode(bne(5, 13, 1068)), Some(Bne { rs1: 5, rs2: 13, imm: 1068 }));
    assert_eq!(decode(bltu(5, 13, 8)), Some(Bltu { rs1: 5, rs2: 13, imm: 8 }));
    assert_eq!(decode(bgeu(6, 15, 1068)), Some(Bgeu { rs1: 6, rs2: 15, imm: 1068 }));
    assert_eq!(decode(j(1068)), Some(Jal { rd: 0, imm: 1068 }));
    // Backward, and at the ends of the range.
    for by in [-4, -1068, -2048, 2048, -4096, 4092] {
        assert_eq!(decode(beq(5, 13, by)), Some(Beq { rs1: 5, rs2: 13, imm: by as u32 }));
        assert_eq!(decode(bne(5, 13, by)), Some(Bne { rs1: 5, rs2: 13, imm: by as u32 }));
        assert_eq!(decode(bltu(5, 13, by)), Some(Bltu { rs1: 5, rs2: 13, imm: by as u32 }));
        assert_eq!(decode(bgeu(5, 13, by)), Some(Bgeu { rs1: 5, rs2: 13, imm: by as u32 }));
    }
    for by in [-4, -1068, -2048, 2048, -4096, 4096, 0xFF000, -(1 << 20), (1 << 20) - 4] {
        assert_eq!(decode(j(by)), Some(Jal { rd: 0, imm: by as u32 }));
    }
    assert_eq!(decode(binit(10)), Some(Binit { rs1: 10, imm: 0 }));
    assert_eq!(decode(bsync(10)), Some(Bsync { rs1: 10, imm: 0 }));
    let (rd, rs1, rs2) = (7, 10, 5);
    for (funct7, expected) in [
        (ADD, WamoAdd { rd, rs1, rs2 }), (XOR, WamoXor { rd, rs1, rs2 }),
        (OR, WamoOr { rd, rs1, rs2 }), (AND, WamoAnd { rd, rs1, rs2 }),
        (MIN, WamoMin { rd, rs1, rs2 }), (MAX, WamoMax { rd, rs1, rs2 }),
        (MINU, WamoMinu { rd, rs1, rs2 }), (MAXU, WamoMaxu { rd, rs1, rs2 }),
    ] {
        assert_eq!(decode(wamo(funct7, 7, 5, 10)), Some(expected));
    }
    assert_eq!(decode(sig(5)[1]), Some(Sig { rs1: 20 }));
    assert_eq!(decode(wait(5, 1)[2]), Some(Wait { rs1: 20, rs2: 21 }));
    assert_eq!(decode(wait_register(5, 18)[1]), Some(Wait { rs1: 20, rs2: 18 }));
    assert_eq!(decode(dma_get(7, 10, 5, 31)), Some(DmaGet { rd: 7, rs1: 10, rs2: 5, rs3: 31 }));
    assert_eq!(decode(dma_put(7, 10, 5, 31)), Some(DmaPut { rd: 7, rs1: 10, rs2: 5, rs3: 31 }));
}

#[test]
#[should_panic(expected = "the offset 4096 does not fit")]
fn a_branch_too_far_panics() {
    bne(5, 13, 4096);
}

#[test]
#[should_panic(expected = "the immediate 2048 does not fit")]
fn an_immediate_too_large_panics() {
    lw(7, 11, 2048);
}
