# ISA

**Status: approved 2026-12-05; amended 2026-12-14, 2026-12-16 and 2026-12-23.** Sections marked TBD are not written yet.
*TBD* and *illegal* have the meanings in [`README.md`](README.md#terminology).

Each thread of Dolunay is a RISC-V hart as the ratified unprivileged ISA
defines it, changed only as this document says. How threads form paths and
warps, and how they share memory, is in [`EXECUTION-MODEL.md`](EXECUTION-MODEL.md).

## 1. Extensions

A thread implements RV32I, Zicsr, F, Zba and Zicond, and nothing else: no M,
A, Zalrsc, C or D. In GCC's terms, `-march=rv32if_zicsr_zba_zicond`. Every
instruction is 32 bits wide.

There is no privileged architecture: no privilege modes, no traps, and none of
the privileged CSRs, such as `mstatus` or `mhartid`. F is always enabled.

## 2. Exemptions from the standard

- **No traps.** Where RISC-V would trap, the act is illegal: an instruction
  word that decodes to no instruction; a reserved rounding mode; a load or
  store that is misaligned, to an unmapped address, or a store to memory that
  cannot be written; a jump or taken branch to a misaligned target; an access
  to a CSR that §3 does not list, or a write to a read-only one.
- **Not implemented**, so their words decode to no instruction: `ecall`,
  `ebreak`, `fence.i` (there is no Zifencei) and `wfi`.
- **`fence`**, and every other MISC-MEM word with funct3 = 000, such as
  `fence.tso` and `pause`, does nothing. Memory needs no ordering beyond
  the warp program order and happens-before
  ([`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §3,
  [`RACES.md`](RACES.md) §3), so a fence has nothing to order. It does not
  order accesses between warps: only signals and DMA handles do.
- **Rounding.** `frm` reads as zero and cannot be changed (§3), so `rm = 111`
  (dynamic) selects RNE.
- **Initial state.** Reading a register (`x1`–`x31`, `f0`–`f31`) or `fflags`
  before the thread has written it is illegal. An instruction that can raise a
  floating-point exception flag reads `fflags`, because it accrues the flag
  into it. The initial PC is TBD until the memory map is.

## 3. CSRs

| Number | Name | Access | Value |
|---|---|---|---|
| `0x001` | `fflags` | read-write | the thread's accrued exception flags (F) |
| `0x002` | `frm` | read-only | zero |
| `0x003` | `fcsr` | read-write | bits 4:0 are `fflags`; bits 7:5 (`frm`) read as zero, and writing a nonzero value to them is illegal; bits 31:8 read as zero and ignore writes |
| `0xCC0` | `xwarpid` | read-only | the warp's ID |
| `0xCC1` | `xthrid` | read-only | the thread's ID within its warp |
| `0xCC2` | `xrole` | read-only | 0 on the leader of the active path, 1 on its other threads |
| `0xCC3` | `xthrcnt` | read-only | threads per warp |
| `0xCC4` | `xwarpcnt` | read-only | warps per machine |
| `0xCC5` | `xrank` | read-only | the number of threads of the active path whose ID is lower than this thread's |

IDs count from zero. The custom CSRs use RISC-V's custom read-only range,
`0xCC0`–`0xCFF` (privileged ISA, "CSR Address Mapping Conventions"). That
numbering convention is the only part of the privileged ISA Dolunay uses.

Whether a CSR instruction reads or writes its CSR is as Zicsr defines it
(unprivileged ISA, "Zicsr", "CSR Instructions"). For example, `csrrw` with
`rd = x0` does not read, and `csrrs` with `rs1 = x0` does not write. So
`csrwi fflags, 0` sets `fflags` without reading it, and `csrr` reads an ID
CSR without writing it.

The timing CSRs (Zicntr's `cycle`, `time` and `instret`, and Zihpm's
counters) are TBD.

## 4. Custom instructions

Custom instructions use three major opcodes (unprivileged ISA, "RISC-V base
opcode map"), with funct3 selecting the instruction and the opcode alone
giving the format: on custom-0, `0001011`, every instruction is I-type or a
single fixed word; on custom-1, `0101011`, every one is R4-type, and holds
the DMA transfers ([`MEMORY.md`](MEMORY.md) §4); on custom-2, `1011011`,
every one is R-type.

`wdone` and `yield` are the single word given: every field other than the
opcode and funct3 is zero. `binit` and `bsync` are I-type
([`BARRIERS.md`](BARRIERS.md) §5). The rest of the three opcodes is TBD. The
table gives the custom-0 instructions first, then those of custom-1 and of
custom-2.

| Word | funct3 | Instruction | What it does |
|---|---|---|---|
| `0x0000000B` | `000` | `wdone` | finishes the warp. Legal only when the active path holds every thread of the warp ([`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §2); the warp then takes no more turns (§3) |
| `0x0000400B` | `100` | `yield` | passes control to the front of the queue of paused paths ([`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §2) |
| I-type | `001` | `binit imm(rs1)` | makes a barrier at `x[rs1] + imm` ([`BARRIERS.md`](BARRIERS.md) §3) |
| I-type | `010` | `bsync imm(rs1)` | arrives at that barrier, and blocks or releases ([`BARRIERS.md`](BARRIERS.md) §4) |
| I-type, `rd` and the immediate zero | `011` | `dma.wait rs1` | waits until the transfer with handle `x[rs1]` is complete, and every earlier one of the same warp ([`MEMORY.md`](MEMORY.md) §3.3) |
| I-type, `rd` and the immediate zero | `101` | `sig rs1` | adds one to the count of signal `x[rs1]` ([`RACES.md`](RACES.md) §3.1) |
| R4-type, custom-1; bits 26:25 zero | `000` | `dma.get rd, rs1, rs2, rs3` | starts copying `x[rs3]` bytes from `x[rs2]` in main memory to `x[rs1]` in the scratchpad; `rd` receives the handle ([`MEMORY.md`](MEMORY.md) §3) |
| R4-type, custom-1; bits 26:25 zero | `001` | `dma.put rd, rs1, rs2, rs3` | the same, from `x[rs1]` in the scratchpad to `x[rs2]` in main memory |
| R-type, custom-2; funct7 = A's funct5 for `<op>` followed by `00`: add `0000000`, xor `0010000`, or `0100000`, and `0110000`, min `1000000`, max `1010000`, minu `1100000`, maxu `1110000`; any other funct7 is illegal | `000` | `wamo.<op> rd, rs2, (rs1)` | the atomic access ([`ATOMICS.md`](ATOMICS.md) §1.1) |
| R-type, custom-2; funct7 and `rd` zero | `001` | `wait rs1, rs2` | waits until the count of signal `x[rs1]` reaches `x[rs2]` ([`RACES.md`](RACES.md) §3.1) |

TBD, with their encodings: the instructions that pass data between the
threads of a path ([`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §5.1).
