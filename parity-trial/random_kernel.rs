//! Writes a random legal kernel and what the model makes of it:
//!
//!     random_kernel SEED GROUPS FOLDER
//!
//! GROUPS says what the RTL can do, one letter for each:
//!
//!     a  integer instructions, lui and auipc
//!     j  jal, forward only
//!     f  float instructions and fflags, without division
//!     d  fdiv.s and fsqrt.s (needs f)
//!     m  loads and stores
//!     i  xwarpid and xthrid
//!
//! Without i, both sides start with the registers that the RTL's
//! register_file.sv has in simulation. With it, nothing is preset.
//!
//! FOLDER gets two files. `kernel.hex` is the image for $readmemh, with each
//! instruction spelled out. `model` is the model's trace, with a line for each
//! instruction of each warp:
//!
//!     WARP PC THREADS REGISTER VALUE... [| FLAGS...] [= FLAGS...]
//!
//! There is a value for each active thread, in order of ID, and the same for
//! the flags the instruction raised (|) or wrote (=). A kernel that the model
//! does not end as all-wdone is not written.

use std::fmt::Write;
use std::path::Path;

use dolunay::address_space::AddressSpace;
use dolunay::control_unit::decode;
use dolunay::geometry::{SCRATCHPAD_BASE, THREADS_PER_WARP, WARPS_PER_MACHINE};
use dolunay::machine::{Machine, Outcome};
use dolunay::random::Random;
use dolunay::schedule::RoundRobin;
use dolunay::test_code::{add, addi, j, lb, lbu, lh, lhu, lw, sb, sh, sw, J_SELF, WDONE};
use dolunay::thread::Effect;

/// How many random pieces a kernel has between its start and its end.
const PIECES: usize = 100;

// The pieces read and write x0 to x29 and every float register as they like.
const FREE: usize = 30;
/// The address of the thread's own word in block 0.
const OWN: u32 = 30;
/// The thread's ID.
const THREAD: u32 = 31;

// Each warp uses its own 2 KiB of scratchpad: 15 blocks with a word for each
// thread. Without barriers and signals, a word that two warps share is a race.
const BLOCK: i32 = 4 * THREADS_PER_WARP as i32;
const BLOCKS: i32 = 15;

const XWARPID: u32 = 0xCC0;
const XTHRID: u32 = 0xCC1;

/// Integers at the ends of ranges, and shift amounts.
const INTEGERS: [u32; 12] = [
    0, 1, 2, 31, 32, 0xFFFF, 0x5555_5555, 0x7FFF_FFFF, 0x8000_0000, 0x8000_0001, 0xFFFF_FFFE, 0xFFFF_FFFF,
];
/// Zeros, ones, infinities, NaNs, subnormals, and floats at the limits of the integers.
const FLOATS: [u32; 20] = [
    0x0000_0000, 0x8000_0000, 0x3F80_0000, 0xBF80_0000, 0x7F80_0000, 0xFF80_0000, 0x7FC0_0000, 0x7F80_0001,
    0xFFC1_2345, 0x0000_0001, 0x807F_FFFF, 0x0080_0000, 0x7F7F_FFFF, 0x4B00_0000, 0x4F00_0000, 0xCF00_0000,
    0x4F80_0000, 0x3F00_0000, 0x3FC0_0000, 0x3380_0000,
];
/// Every rounding mode, and the one that fcsr holds (7).
const ROUNDINGS: [u32; 6] = [0, 1, 2, 3, 4, 7];

fn op(funct7: u32, rs2: u32, rs1: u32, funct3: u32, rd: u32) -> u32 {
    funct7 << 25 | rs2 << 20 | rs1 << 15 | funct3 << 12 | rd << 7 | 0x33
}
fn op_imm(imm: u32, rs1: u32, funct3: u32, rd: u32) -> u32 {
    (imm & 0xFFF) << 20 | rs1 << 15 | funct3 << 12 | rd << 7 | 0x13
}
fn op_fp(funct7: u32, rs2: u32, rs1: u32, funct3: u32, rd: u32) -> u32 {
    funct7 << 25 | rs2 << 20 | rs1 << 15 | funct3 << 12 | rd << 7 | 0x53
}
fn slli(rd: u32, rs1: u32, by: u32) -> u32 {
    op_imm(by, rs1, 1, rd)
}
fn srli(rd: u32, rs1: u32, by: u32) -> u32 {
    op_imm(by, rs1, 5, rd)
}
fn xori(rd: u32, rs1: u32, imm: u32) -> u32 {
    op_imm(imm, rs1, 4, rd)
}
fn andi(rd: u32, rs1: u32, imm: u32) -> u32 {
    op_imm(imm, rs1, 7, rd)
}
fn xor(rd: u32, rs1: u32, rs2: u32) -> u32 {
    op(0, rs2, rs1, 4, rd)
}
fn or(rd: u32, rs1: u32, rs2: u32) -> u32 {
    op(0, rs2, rs1, 6, rd)
}
fn lui(rd: u32, value: u32) -> u32 {
    value & 0xFFFF_F000 | rd << 7 | 0x37
}
fn auipc(rd: u32, value: u32) -> u32 {
    value & 0xFFFF_F000 | rd << 7 | 0x17
}
fn csrr(rd: u32, csr: u32) -> u32 {
    csr << 20 | 2 << 12 | rd << 7 | 0x73
}
fn csrrw_fflags(rd: u32, rs1: u32) -> u32 {
    1 << 20 | rs1 << 15 | 1 << 12 | rd << 7 | 0x73
}
fn fmv_w_x(rd: u32, rs1: u32) -> u32 {
    op_fp(0x78, 0, rs1, 0, rd)
}
fn fsgnj(rd: u32, rs1: u32, rs2: u32) -> u32 {
    op_fp(0x10, rs2, rs1, 0, rd)
}
// A float load or store is the integer one with another opcode.
fn flw(rd: u32, rs1: u32, imm: i32) -> u32 {
    lw(rd, rs1, imm) | 0x04
}
fn fsw(rs2: u32, rs1: u32, imm: i32) -> u32 {
    sw(rs2, rs1, imm) | 0x04
}

struct Generator {
    random: Random,
    groups: String,
}

impl Generator {
    fn has(&self, group: char) -> bool {
        self.groups.contains(group)
    }

    fn below(&mut self, n: u32) -> u32 {
        self.random.below(n as usize) as u32
    }

    fn x(&mut self) -> u32 {
        self.random.below(FREE) as u32
    }

    fn f(&mut self) -> u32 {
        self.below(32)
    }

    fn kernel(&mut self) -> Vec<u32> {
        let mut words = Vec::new();
        if self.has('i') {
            words.extend(self.start_from_ids());
        }
        words.push(andi(THREAD, 1, 31));
        if self.has('m') {
            words.extend(start_of_memory());
        }
        for _ in 0..PIECES {
            words.extend(self.piece());
        }
        words.extend(self.read_back());
        words.push(WDONE);
        words
    }

    /// The values of [`start_value`], out of xwarpid and xthrid.
    fn start_from_ids(&self) -> Vec<u32> {
        let mut words = vec![csrr(OWN, XWARPID), csrr(THREAD, XTHRID), slli(OWN, OWN, 22), or(OWN, OWN, THREAD)];
        if self.has('f') {
            words.push(csrrw_fflags(0, 0));
            for f in 0..32 {
                words.extend([lui(1, (32 | f) << 16), add(1, 1, OWN), fmv_w_x(f, 1)]);
            }
        }
        for x in 1..FREE as u32 {
            words.extend([lui(x, x << 16), add(x, x, OWN)]);
        }
        words
    }

    fn piece(&mut self) -> Vec<u32> {
        loop {
            match self.below(100) {
                0..45 if self.has('a') => return self.integer(),
                45..50 if self.has('j') => return self.jump(),
                50..75 if self.has('f') => return self.float(),
                75..80 if self.has('d') => return self.division(),
                80..100 if self.has('m') => return self.memory(),
                _ => {}
            }
        }
    }

    fn integer(&mut self) -> Vec<u32> {
        let (rd, rs1, rs2) = (self.x(), self.x(), self.x());
        let imm = if self.random.chance(30) { self.random.pick(&INTEGERS) } else { self.random.next() as u32 };
        match self.below(12) {
            0..5 => {
                // add sub sll slt sltu xor srl sra or and, sh1add sh2add sh3add, czero.eqz czero.nez
                let (funct7, funct3) = self.random.pick(&[
                    (0, 0), (0x20, 0), (0, 1), (0, 2), (0, 3), (0, 4), (0, 5), (0x20, 5), (0, 6), (0, 7),
                    (0x10, 2), (0x10, 4), (0x10, 6), (7, 5), (7, 7),
                ]);
                vec![op(funct7, rs2, rs1, funct3, rd)]
            }
            5..7 => vec![op_imm(imm, rs1, self.random.pick(&[0, 2, 3, 4, 6, 7]), rd)],
            7 => vec![op_imm(imm & 31 | self.random.pick(&[0, 0x400]), rs1, 5, rd)], // srli, srai
            8 => vec![slli(rd, rs1, imm & 31)],
            9 => vec![self.random.pick(&[lui(rd, imm), auipc(rd, imm)])],
            _ => {
                let value = self.random.pick(&INTEGERS);
                self.value(rd, value)
            }
        }
    }

    /// Puts `value` into x`rd` (x1 for x0), most of the time a little
    /// different in each thread.
    fn value(&mut self, rd: u32, value: u32) -> Vec<u32> {
        let rd = rd.max(1);
        // addi sign-extends its immediate, and the upper part makes up for it.
        let mut words = vec![lui(rd, value.wrapping_add(0x800)), op_imm(value, rd, 0, rd)];
        let other = 1 + self.below(FREE as u32 - 1);
        if other != rd && self.random.chance(70) {
            words.extend([slli(other, THREAD, self.below(28)), xor(rd, rd, other)]);
        }
        words
    }

    /// A jump over an integer piece, which must then not run.
    fn jump(&mut self) -> Vec<u32> {
        let over = self.integer();
        let mut words = vec![j(4 * (over.len() as i32 + 1)) | self.x() << 7];
        words.extend(over);
        words
    }

    fn float(&mut self) -> Vec<u32> {
        let (rd, rs1, rs2, rs3) = (self.f(), self.f(), self.f(), self.f());
        let x = self.x();
        let rounding = self.random.pick(&ROUNDINGS);
        let either = self.below(2);
        let word = match self.below(14) {
            0..5 => {
                let value = self.random.pick(&FLOATS);
                let mut words = self.value(x, value);
                words.push(fmv_w_x(rd, x.max(1)));
                return words;
            }
            5..7 => op_fp(self.random.pick(&[0x00, 0x04, 0x08]), rs2, rs1, rounding, rd), // fadd fsub fmul
            7 => {
                let opcode = self.random.pick(&[0x43, 0x47, 0x4B, 0x4F]); // fmadd fmsub fnmsub fnmadd
                rs3 << 27 | rs2 << 20 | rs1 << 15 | rounding << 12 | rd << 7 | opcode
            }
            8 => op_fp(0x14, rs2, rs1, either, rd), // fmin fmax
            9 => op_fp(0x10, rs2, rs1, self.below(3), rd), // fsgnj fsgnjn fsgnjx
            10 => op_fp(0x50, rs2, rs1, self.below(3), x), // fle flt feq
            11 => op_fp(0x60, either, rs1, rounding, x), // fcvt.w.s fcvt.wu.s
            12 => op_fp(0x68, either, x, rounding, rd), // fcvt.s.w fcvt.s.wu
            _ => match self.below(3) {
                2 => csrrw_fflags(x, self.x()),
                funct3 => op_fp(0x70, 0, rs1, funct3, x), // fmv.x.w fclass.s
            },
        };
        vec![word]
    }

    fn division(&mut self) -> Vec<u32> {
        let (rd, rs1, rs2) = (self.f(), self.f(), self.f());
        let rounding = self.random.pick(&ROUNDINGS);
        vec![self.random.pick(&[op_fp(0x0C, rs2, rs1, rounding, rd), op_fp(0x2C, 0, rs1, rounding, rd)])]
    }

    /// A load or a store in the warp's own blocks. The threads of a warp reach
    /// each other's words, but no two store to the same byte at once.
    fn memory(&mut self) -> Vec<u32> {
        let x = self.x();
        let f = self.f();
        let floats = self.has('f') && self.random.chance(30);
        let block = BLOCK * self.below(BLOCKS as u32) as i32;
        let (byte, half) = (self.below(4) as i32, 2 * self.below(2) as i32);
        // Two different registers for addresses.
        let address = 1 + self.below(FREE as u32 - 1);
        let base = 1 + (address + self.below(FREE as u32 - 2)) % (FREE as u32 - 1);
        let base_of_warp = andi(base, OWN, -BLOCK as u32); // the block's first word, for every thread
        match self.below(8) {
            // Each thread stores a word, or a byte, that another one's address becomes with some bits flipped.
            0 if floats => vec![xori(address, OWN, 4 * self.below(32)), fsw(f, address, block)],
            0 => vec![xori(address, OWN, 4 * self.below(32)), sw(x, address, block)],
            1 => vec![xori(address, OWN, self.below(BLOCK as u32)), sb(x, address, block)],
            // Four threads store to each word, or two.
            2 => vec![base_of_warp, add(address, base, THREAD), sb(x, address, block + 32 * byte)],
            3 => vec![
                base_of_warp, add(address, base, THREAD), add(address, address, THREAD), sh(x, address, block + 32 * half),
            ],
            // Each thread loads from any word of the block, or from its own.
            kind => {
                let mut words = vec![andi(address, x, 0x7C), base_of_warp, add(address, address, base)];
                if kind == 4 {
                    words = vec![addi(address, OWN, 0)];
                }
                words.push(match self.below(5) {
                    _ if floats => flw(f, address, block),
                    0 => lb(x, address, block + byte),
                    1 => lbu(x, address, block + byte),
                    2 => lh(x, address, block + half),
                    3 => lhu(x, address, block + half),
                    _ => lw(x, address, block),
                });
                words
            }
        }
    }

    /// Reads every register, then every word of the thread's own, so that a
    /// wrong register file or memory shows in the trace.
    fn read_back(&self) -> Vec<u32> {
        let mut words: Vec<u32> = (1..32).map(|x| addi(x, x, 0)).collect();
        if self.has('f') {
            words.extend((0..32).map(|f| fsgnj(f, f, f)));
        }
        if self.has('m') {
            words.extend((0..BLOCKS).map(|b| lw(1, OWN, BLOCK * b)));
        }
        words
    }
}

/// Puts the address of the thread's own word into x[OWN], and stores to that
/// word in every block. x1 still has its start value.
fn start_of_memory() -> Vec<u32> {
    let mut words = vec![srli(OWN, 1, 22), slli(OWN, OWN, 11)]; // xwarpid * 2048
    words.extend([slli(29, THREAD, 2), add(OWN, OWN, 29)]);
    words.extend([lui(29, SCRATCHPAD_BASE), add(OWN, OWN, 29)]);
    words.extend((0..BLOCKS).map(|b| sw(1 + b as u32, OWN, BLOCK * b)));
    words
}

/// What register_file.sv puts into a register before a simulation. `file` is 0
/// for x registers and 1 for f registers.
fn start_value(warp: usize, file: u32, register: u32, thread: usize) -> u32 {
    ((warp as u32) << 6 | file << 5 | register) << 16 | thread as u32
}

fn preset(machine: &mut Machine) {
    for warp in 0..WARPS_PER_MACHINE {
        for thread in 0..THREADS_PER_WARP {
            let mut effects = vec![Effect::WriteFflags { value: 0 }];
            for r in 0..32 {
                effects.push(Effect::WriteX { rd: r as u8, value: start_value(warp, 0, r, thread) });
                effects.push(Effect::WriteF { rd: r as u8, value: start_value(warp, 1, r, thread) });
            }
            machine.warp_mut(warp).thread_mut(thread).commit(effects);
        }
    }
}

/// One instruction of one warp, as a line of the trace.
fn line(warp: usize, pc: u32, threads: u32, effects: &[(usize, Vec<Effect>)]) -> String {
    let (mut register, mut values, mut raised, mut written) =
        ("-".to_string(), String::new(), String::new(), String::new());
    for effect in effects.iter().flat_map(|(_, effects)| effects) {
        match effect {
            Effect::WriteX { rd: 0, .. } => {}
            Effect::WriteX { rd, value } => {
                register = format!("x{rd}");
                write!(values, " {value:08x}").unwrap();
            }
            Effect::WriteF { rd, value } => {
                register = format!("f{rd}");
                write!(values, " {value:08x}").unwrap();
            }
            Effect::AccumulateFflags { flags } => write!(raised, " {flags:02x}").unwrap(),
            Effect::WriteFflags { value } => write!(written, " {value:02x}").unwrap(),
        }
    }
    let mut line = format!("{warp} {pc:08x} {threads:08x} {register}{values}");
    for (mark, flags) in [(" |", raised), (" =", written)] {
        if !flags.is_empty() {
            line += mark;
            line += &flags;
        }
    }
    line + "\n"
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [seed, groups, folder] = &arguments[..] else {
        panic!("usage: random_kernel SEED GROUPS FOLDER");
    };
    let mut generator = Generator { random: Random::new(seed.parse().unwrap()), groups: groups.clone() };
    let words = generator.kernel();

    let mut listing = String::new();
    for (n, &word) in words.iter().enumerate() {
        let instruction = decode(word).unwrap_or_else(|| panic!("seed {seed}: {word:08x} does not decode"));
        let on_the_rtl = if word == WDONE { J_SELF } else { word }; // the RTL has no wdone yet
        writeln!(listing, "{on_the_rtl:08x} // {:03x} {instruction:?}", 4 * n).unwrap();
    }

    let image: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    let mut machine = Machine::new(AddressSpace::new(image.into()), 100_000);
    if !generator.has('i') {
        preset(&mut machine);
    }
    let mut trace = String::new();
    let (outcome, _) = machine.run_watched(&mut RoundRobin::new(), |warp, step| {
        if !step.finishes() {
            trace += &line(warp, step.pc(), step.threads(), step.effects());
        }
    });
    if outcome != Outcome::AllWdone {
        eprintln!("seed {seed}: the model ends as {outcome:?}, so the kernel is not written");
        std::process::exit(1);
    }
    std::fs::write(Path::new(folder).join("kernel.hex"), listing).unwrap();
    std::fs::write(Path::new(folder).join("model"), trace).unwrap();
}
