"""Random kernels for the core testbench.

What an illegal kernel does is not specified (golden/CONTRACT.md §1), so only a
legal one can be compared. Three rules keep these legal:

- The start of a kernel writes every register. Reading one before that is
  illegal.
- Each warp has a part of the scratchpad for itself. A word that two warps use
  without synchronising is a race.
- Threads that store in the same instruction store to different bytes.

The golden model executes a kernel before the core does, so a mistake in here is
found there.

The core has no wdone yet, and no way for threads that parted to meet again. So
a kernel ends in an endless loop.
"""

from __future__ import annotations

import random
from collections.abc import Callable
from dataclasses import dataclass
from enum import Enum
from struct import pack


class Kind(Enum):
    """The kinds of instructions a kernel may have.

    A person types these, so it is a string enum.
    """

    INTEGER = "integer"
    JUMP = "jump"
    BRANCH = "branch"
    MEMORY = "memory"
    FLOAT = "float"
    DIVISION = "division"  # and square roots


# How often a kernel has each of them.
WEIGHTS = {
    Kind.INTEGER: 45,
    Kind.JUMP: 5,
    Kind.BRANCH: 12,
    Kind.MEMORY: 20,
    Kind.FLOAT: 25,
    Kind.DIVISION: 5,
}

# How many random pieces a kernel has between its start and its end. A piece is
# a few instructions.
PIECES = 100

# The registers with a purpose. The random pieces use the ones below as they like.
COUNT = 29  # how many times a loop still has to run
OWN = 30  # the address of the thread's own word, in the first block of its warp
THREAD = 31  # the thread's ID
FREE_REGISTERS = range(29)

# The part of the scratchpad a warp has for itself: 16 blocks, and in each one a
# word for each thread.
SPAD_BASE = 0x1000_0000
BLOCK = 4 * 32
BLOCKS = 16
LOG_WARP_BYTES = 11

# Integers at the ends of ranges, and shift amounts.
INTEGERS = (
    *(0, 1, 2, 31, 32, 0xFFFF, 0x5555_5555, 0x7FFF_FFFF),
    *(0x8000_0000, 0x8000_0001, 0xFFFF_FFFE, 0xFFFF_FFFF),
)
# Zeros, ones, infinities, NaNs, subnormals, and floats at the limits of the
# integers.
FLOATS = (
    *(0x0000_0000, 0x8000_0000, 0x3F80_0000, 0xBF80_0000, 0x7F80_0000),
    *(0xFF80_0000, 0x7FC0_0000, 0x7F80_0001, 0xFFC1_2345, 0x0000_0001),
    *(0x807F_FFFF, 0x0080_0000, 0x7F7F_FFFF, 0x4B00_0000, 0x4F00_0000),
    *(0xCF00_0000, 0x4F80_0000, 0x3F00_0000, 0x3FC0_0000, 0x3380_0000),
)
# Every rounding mode, and the one that says to use the one in fcsr.
ROUNDINGS = (0, 1, 2, 3, 4, 7)

# A load or a store without its address: it still needs the register with the
# address, and the offset.
Access = Callable[[int, int], int]


# -----------------------------------------------------------------------------
# Instruction words
#
# The formats and the numbers are those of the RISC-V unprivileged
# specification, "RV32/64G Instruction Set Listings". The CSRs of Dolunay are in
# golden/spec/ISA.md §3.
# -----------------------------------------------------------------------------

LOAD, LOAD_FP, STORE, STORE_FP = 0x03, 0x07, 0x23, 0x27
OP, OP_IMM, OP_FP = 0x33, 0x13, 0x53
FFLAGS, XWARPID, XTHRID = 0x001, 0xCC0, 0xCC1


def r_type(op: int, funct3: int, funct7: int, rd: int, rs1: int, rs2: int) -> int:
    return funct7 << 25 | rs2 << 20 | rs1 << 15 | funct3 << 12 | rd << 7 | op


def i_type(op: int, funct3: int, rd: int, rs1: int, imm: int) -> int:
    assert -2048 <= imm < 2048
    return (imm & 0xFFF) << 20 | rs1 << 15 | funct3 << 12 | rd << 7 | op


def s_type(op: int, funct3: int, rs1: int, rs2: int, imm: int) -> int:
    assert -2048 <= imm < 2048
    return r_type(op, funct3, imm >> 5 & 0x7F, imm & 0x1F, rs1, rs2)


def b_type(funct3: int, rs1: int, rs2: int, offset: int) -> int:
    high = (offset >> 12 & 1) << 6 | offset >> 5 & 0x3F
    low = offset & 0x1E | offset >> 11 & 1
    return r_type(0x63, funct3, high, low, rs1, rs2)


def j_type(rd: int, offset: int) -> int:
    imm = (offset >> 20 & 1) << 19 | (offset >> 1 & 0x3FF) << 9
    imm |= (offset >> 11 & 1) << 8 | offset >> 12 & 0xFF
    return imm << 12 | rd << 7 | 0x6F


def lui(rd: int, value: int) -> int:
    return value & 0xFFFF_F000 | rd << 7 | 0x37


def auipc(rd: int, value: int) -> int:
    return value & 0xFFFF_F000 | rd << 7 | 0x17


def add(rd: int, rs1: int, rs2: int) -> int:
    return r_type(OP, 0, 0, rd, rs1, rs2)


def xor(rd: int, rs1: int, rs2: int) -> int:
    return r_type(OP, 4, 0, rd, rs1, rs2)


def addi(rd: int, rs1: int, imm: int) -> int:
    return i_type(OP_IMM, 0, rd, rs1, imm)


def slli(rd: int, rs1: int, by: int) -> int:
    return i_type(OP_IMM, 1, rd, rs1, by)


def xori(rd: int, rs1: int, imm: int) -> int:
    return i_type(OP_IMM, 4, rd, rs1, imm)


def andi(rd: int, rs1: int, imm: int) -> int:
    return i_type(OP_IMM, 7, rd, rs1, imm)


def li(rd: int, value: int) -> list[int]:
    """Put a value into a register."""
    low = (value & 0xFFF ^ 0x800) - 0x800  # addi sign-extends it
    return [lui(rd, value - low), addi(rd, rd, low)]


def csrr(rd: int, csr: int) -> int:
    return csr << 20 | 2 << 12 | rd << 7 | 0x73


def csrrw(rd: int, csr: int, rs1: int) -> int:
    return csr << 20 | rs1 << 15 | 1 << 12 | rd << 7 | 0x73


def fmv_w_x(rd: int, rs1: int) -> int:
    return r_type(OP_FP, 0, 0x78, rd, rs1, 0)


# -----------------------------------------------------------------------------
# The kernel
# -----------------------------------------------------------------------------


@dataclass(frozen=True)
class Kernel:
    """A kernel, and how many instructions of it are worth running."""

    image: bytes
    budget: int  # a warp that has executed this many is in the endless loop


def random_kernel(seed: int, kinds: set[Kind]) -> Kernel:
    """A random legal kernel with these kinds of instructions.

    The same seed always gives the same kernel.
    """
    generator = Generator(random.Random(seed), kinds)
    words = generator.kernel()
    budget = len(words) + generator.repeated + 1
    return Kernel(pack(f"<{len(words)}I", *words), budget)


class Generator:
    """Makes one kernel. Every method returns the words of a piece of it."""

    def __init__(self, rng: random.Random, kinds: set[Kind]) -> None:
        self.rng = rng
        self.kinds = [kind for kind in Kind if kind in kinds]
        self.repeated = 0  # how many instructions the loops repeat

        # A kernel that uses few registers waits for its own results all the
        # time, and one that uses many has many instructions under way.
        self.registers = rng.sample(FREE_REGISTERS, rng.choice((4, 8, 29)))
        self.float_registers = rng.sample(range(32), rng.choice((4, 8, 32)))

    def x(self) -> int:
        return self.rng.choice(self.registers)

    def two_nonzero_x(self) -> list[int]:
        """Two different registers that can hold a value, so not x0."""
        return self.rng.sample([x for x in self.registers if x != 0], 2)

    def f(self) -> int:
        return self.rng.choice(self.float_registers)

    def kernel(self) -> list[int]:
        words = self.start()
        for _ in range(PIECES):
            words += self.piece(self.kinds)
        return [*words, j_type(0, 0)]

    def start(self) -> list[int]:
        """Write every register and the warp's own part of the scratchpad.

        Every value is another one on every thread of every warp.
        """
        last = OWN - 1
        words = [
            csrr(THREAD, XTHRID),
            csrr(OWN, XWARPID),
            slli(OWN, OWN, LOG_WARP_BYTES - 2),
            add(OWN, OWN, THREAD),
            slli(OWN, OWN, 2),
            lui(1, SPAD_BASE),
            add(OWN, OWN, 1),
        ]
        for x in range(1, last + 1):
            words += [lui(x, self.number() - SPAD_BASE), add(x, x, OWN)]
        for f in range(32):
            words += [fmv_w_x(f, 1 + f % last)]
        for block in range(BLOCKS):
            words += [s_type(STORE, 2, OWN, 1 + block, BLOCK * block)]
        return [*words, csrrw(0, FFLAGS, 0)]

    def number(self) -> int:
        """Any 32 bits, or a float that is not far from 1 or -1.

        A sum of two floats that are far apart is just the larger one.
        """
        bits = self.rng.getrandbits(32)
        if self.rng.randrange(2) == 0:
            return bits
        return bits & 0x807F_FFFF | self.rng.randrange(120, 136) << 23

    def piece(self, kinds: list[Kind]) -> list[int]:
        """A random piece with one of these kinds of instructions."""
        weights = [WEIGHTS[kind] for kind in kinds]
        match self.rng.choices(kinds, weights)[0]:
            case Kind.INTEGER:
                return self.integer()
            case Kind.JUMP:
                return self.jump()
            case Kind.BRANCH:
                return self.branch()
            case Kind.MEMORY:
                return self.memory()
            case Kind.FLOAT:
                return self.float()
            case Kind.DIVISION:
                return self.division()

    def integer(self) -> list[int]:
        rd, rs1, rs2 = self.x(), self.x(), self.x()
        imm = self.rng.randrange(-2048, 2048)
        match self.rng.randrange(12):
            case 0 | 1 | 2 | 3 | 4:
                # add sub sll slt sltu xor srl sra or and, sh1add sh2add sh3add,
                # czero.eqz czero.nez
                funct7, funct3 = self.rng.choice(
                    [(0, funct3) for funct3 in range(8)]
                    + [(0x20, 0), (0x20, 5), (0x10, 2), (0x10, 4), (0x10, 6)]
                    + [(7, 5), (7, 7)]
                )
                return [r_type(OP, funct3, funct7, rd, rs1, rs2)]
            case 5 | 6:  # addi slti sltiu xori ori andi
                funct3 = self.rng.choice((0, 2, 3, 4, 6, 7))
                return [i_type(OP_IMM, funct3, rd, rs1, imm)]
            case 7:  # slli srli srai
                funct3, funct7 = self.rng.choice(((1, 0), (5, 0), (5, 0x20)))
                return [r_type(OP_IMM, funct3, funct7, rd, rs1, imm & 31)]
            case 8:
                return [self.rng.choice((lui, auipc))(rd, self.rng.getrandbits(32))]
            case _:
                return self.value(self.two_nonzero_x(), self.rng.choice(INTEGERS))

    def value(self, registers: list[int], value: int) -> list[int]:
        """Put a value into the first register, most of the time a little
        different on each thread. The second one gets lost."""
        rd, other = registers
        words = li(rd, value)
        if self.rng.random() < 0.7:
            words += [slli(other, THREAD, self.rng.randrange(28)), xor(rd, rd, other)]
        return words

    def without_branch(self) -> list[int]:
        """A piece that ends where it is expected to, and leaves COUNT alone."""
        others = [kind for kind in self.kinds if kind != Kind.BRANCH]
        return self.piece(others or [Kind.INTEGER])

    def jump(self) -> list[int]:
        """A jump over a piece, then one back to it, and then on.

        What follows a jump must not run until something jumps there.
        """
        body = self.integer()
        over = j_type(self.x(), 4 * (len(body) + 2))
        back = j_type(self.x(), -4 * (len(body) + 1))
        return [over, *body, j_type(self.x(), 8), back]

    def branch(self) -> list[int]:
        """A loop, or a branch over a piece.

        Where threads part, the one with the lowest ID goes on with those that
        agree with it (golden/spec/EXECUTION-MODEL.md §2). The others wait for
        good, so only few branches may part them.
        """
        body = self.without_branch() if self.rng.randrange(8) else []
        after = 4 * (len(body) + 1)
        condition = self.rng.choice((0, 1, 4, 5, 6, 7))  # beq bne blt bge bltu bgeu
        a, b = self.two_nonzero_x()
        match self.rng.randrange(10):
            case 0 | 1 | 2 | 3:
                times = self.rng.randrange(1, 6)
                loop = [*body, addi(COUNT, COUNT, -1), b_type(1, COUNT, 0, -after)]
                self.repeated += (times - 1) * len(loop)
                return [addi(COUNT, 0, times), *loop]
            case 4 | 5 | 6 | 7:  # every thread has the same two numbers
                compared = li(a, self.rng.choice(INTEGERS))
                compared += li(b, self.rng.choice(INTEGERS))
            case _:  # every thread has another one, and half of them are negative
                compared = [xori(a, THREAD, self.rng.randrange(32)), slli(a, a, 27)]
                compared += [lui(b, self.rng.randrange(32) << 27)]
                # The piece also runs right before the threads part. What it wrote
                # there has to reach the threads that do not run it again.
                compared += body
        return [*compared, b_type(condition, a, b, after), *body]

    def memory(self) -> list[int]:
        """A load or a store in the warp's own part of the scratchpad.

        The threads of a warp reach each other's words, but no two of them store
        to the same byte at once.
        """
        address, other = self.two_nonzero_x()
        to_first_block = andi(other, OWN, -BLOCK)
        match self.rng.randrange(8):
            # Each thread stores a word, or a byte, where another one's address
            # points with some bits flipped.
            case 0:
                words = [xori(address, OWN, 4 * self.rng.randrange(32))]
                access, offset = self.store(2), 0
            case 1:
                words = [xori(address, OWN, self.rng.randrange(BLOCK))]
                access, offset = self.store(0), 0
            # Four threads store to each word, or two.
            case 2:
                words = [to_first_block, add(address, other, THREAD)]
                access, offset = self.store(0), 32 * self.rng.randrange(4)
            case 3:
                words = [to_first_block, slli(address, THREAD, 1)]
                words += [add(address, address, other)]
                access, offset = self.store(1), 64 * self.rng.randrange(2)
            # Each thread loads from its own word, or from any word of the block.
            case 4:
                words = [addi(address, OWN, 0)]
                access, offset = self.load()
            case _:
                words = [andi(address, self.x(), BLOCK - 4), to_first_block]
                words += [add(address, address, other)]
                access, offset = self.load()
        offset += BLOCK * self.rng.randrange(BLOCKS)

        # The offset can be in the instruction or in the register. Put a random
        # part of it into each.
        imm = self.rng.randrange(-2048, 2048)
        rest = offset - imm
        words += [addi(address, address, rest // 2)]
        words += [addi(address, address, rest - rest // 2)]
        return [*words, access(address, imm)]

    def float_access(self) -> bool:
        """Whether a load or a store of a word uses a floating-point register."""
        return Kind.FLOAT in self.kinds and self.rng.random() < 0.3

    def store(self, size: int) -> Access:
        """A store of 1 << size bytes."""
        if size == 2 and self.float_access():
            f = self.f()
            return lambda address, imm: s_type(STORE_FP, size, address, f, imm)
        x = self.x()
        return lambda address, imm: s_type(STORE, size, address, x, imm)

    def load(self) -> tuple[Access, int]:
        """A load of a word or a part of it, and the offset of that part."""
        # lb lh lw lbu lhu
        funct3, size = self.rng.choice(((0, 0), (1, 1), (2, 2), (4, 0), (5, 1)))
        part = self.rng.randrange(0, 4, 1 << size)
        if size == 2 and self.float_access():
            f = self.f()
            return lambda address, imm: i_type(LOAD_FP, 2, f, address, imm), part
        x = self.x()
        return lambda address, imm: i_type(LOAD, funct3, x, address, imm), part

    def float(self) -> list[int]:
        rd, rs1, rs2, rs3 = self.f(), self.f(), self.f(), self.f()
        x = self.x()
        rounding = self.rng.choice(ROUNDINGS)
        either = self.rng.randrange(2)
        match self.rng.randrange(14):
            case 0 | 1 | 2 | 3:
                registers = self.two_nonzero_x()
                number = self.rng.choice((*FLOATS, *(self.number() for _ in FLOATS)))
                return [*self.value(registers, number), fmv_w_x(rd, registers[0])]
            case 4 | 5 | 6:  # fadd fsub fmul, and csrrw right behind it
                funct7 = self.rng.choice((0x00, 0x04, 0x08))
                words = [r_type(OP_FP, rounding, funct7, rd, rs1, rs2)]
                if self.rng.randrange(3) == 0:
                    words += [csrrw(x, FFLAGS, self.x())]
                return words
            case 7:  # fmadd fmsub fnmsub fnmadd
                op = self.rng.choice((0x43, 0x47, 0x4B, 0x4F))
                return [r_type(op, rounding, rs3 << 2, rd, rs1, rs2)]
            case 8:  # fmin fmax
                return [r_type(OP_FP, either, 0x14, rd, rs1, rs2)]
            case 9:  # fsgnj fsgnjn fsgnjx
                return [r_type(OP_FP, self.rng.randrange(3), 0x10, rd, rs1, rs2)]
            case 10:  # fle flt feq
                return [r_type(OP_FP, self.rng.randrange(3), 0x50, x, rs1, rs2)]
            case 11:  # fcvt.w.s fcvt.wu.s
                return [r_type(OP_FP, rounding, 0x60, x, rs1, either)]
            case 12:  # fcvt.s.w fcvt.s.wu
                return [r_type(OP_FP, rounding, 0x68, rd, x, either)]
            case _:  # fmv.x.w fclass.s
                return [r_type(OP_FP, either, 0x70, x, rs1, 0)]

    def division(self) -> list[int]:
        rd, rs1, rs2 = self.f(), self.f(), self.f()
        rounding = self.rng.choice(ROUNDINGS)
        if self.rng.randrange(2) == 0:
            return [r_type(OP_FP, rounding, 0x0C, rd, rs1, rs2)]
        return [r_type(OP_FP, rounding, 0x2C, rd, rs1, 0)]  # fsqrt
