# Memory: the scratchpad and DMA

**Status: approved 2026-12-23; amended 2026-12-24 and 2026-12-25.** Sections marked TBD are not written yet.
*TBD* and *illegal* have the meanings in
[`README.md`](README.md#terminology).

This document specifies the memories of the machine and how data moves
between them: the **scratchpad**, which the threads of every warp load from
and store to, and **main memory**, which only **DMA** reaches
(`../CONTRACT.md` §2, Memory). §1–§4 are the rules; §5 is analysis; §6 lists
what is TBD.

## 1. The memories

The machine has two address spaces.

- The **thread address space**: what a thread's loads, stores, atomic
  accesses ([`ATOMICS.md`](ATOMICS.md)), barriers ([`BARRIERS.md`](BARRIERS.md))
  and instruction fetches reach. It holds two regions, and every other
  address is unmapped:

  | Region | Base | Size | Access |
  |---|---|---|---|
  | **code** | `0x0000_0000` | TBD | fetch and load; a store to it is illegal |
  | **scratchpad** | TBD | TBD | load, store, atomic access, barrier; fetching from it is illegal |

- The **main address space**: main memory, 32-bit byte addresses, size TBD.
  No load, store or fetch reaches it; only a transfer (§3) does.

Every warp sees one scratchpad at the same addresses; nothing in it is private
to a warp or a thread. What a load returns is in
[`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §3, and which accesses must be
ordered in [`RACES.md`](RACES.md).

## 2. The scratchpad, and initial contents

- **Accesses** are those of RV32I and F: byte, halfword and word, naturally
  aligned (`../CONTRACT.md` §2, No traps).
- **Banks are not architectural.** The scratchpad is banked, but which bank
  holds an address, and how many accesses an instruction's threads make to one
  bank, change only how long the instruction takes, never what it does. A
  kernel cannot observe the banking, and the model does not reproduce it
  (`../CONTRACT.md` §2).
- **Initial contents.** No byte of the scratchpad has a value until a store,
  an atomic access, `binit`, `bsync` or a transfer gives it one. The code region
  holds the program's image, a flat binary, from its base. Main memory holds
  the run's **input**, if it has one, from address 0: a flat binary too. A byte
  past the end of either has no value, in main memory until a transfer gives it
  one. Reading a byte without a value is illegal, as reading a register before
  writing it is ([`ISA.md`](ISA.md) §2), except for a transfer, which copies it
  (§3.1).

## 3. DMA

### 3.1 Transfers

A **transfer** copies a block of bytes between main memory and the
scratchpad, in one of two directions:

- **get**: main memory → scratchpad;
- **put**: scratchpad → main memory.

It is described by a scratchpad address, a main-memory address and a length.
Both addresses are word-aligned, the length is a nonzero multiple of 4, and
each block lies wholly in its memory; anything else is illegal. A byte without
a value is copied as one: the byte it is copied to has no value afterwards, even
if it had one before. Copying it is still a read and a write
([`RACES.md`](RACES.md) §2).

### 3.2 Issuing

A transfer is started by a custom instruction (`dma.get` or `dma.put`, §4),
not by a memory-mapped register: there is no memory-mapped I/O
(`../CONTRACT.md` §2). As for an atomic access, the instruction executes
**once for the active path**: every thread of the active path supplies the
same three operands, and anything else is illegal
([`ATOMICS.md`](ATOMICS.md) §1). The transfer is **issued by** that warp.

The instruction writes the transfer's **handle** to `rd` of every thread of
the active path, as an atomic access writes its old value
([`ATOMICS.md`](ATOMICS.md) §1). A handle names the transfer in the whole
machine by two numbers: the ID of the warp that issued it, in the handle's
high bits, and the number of transfers that warp issued before it, its
**count**, in the low bits. How many bits the warp ID takes is TBD with the
number of warps (§6); the count has the rest. So a handle depends only on
its warp's own program, and any warp can compute the handle of another
warp's *k*-th transfer without being told it.

A count does not wrap: once a warp has issued as many transfers as the largest
number its count can hold, issuing another is illegal, as a `sig` past the top
of a signal's count is ([`RACES.md`](RACES.md) §3.1).

A warp may have any number of transfers under way. An implementation that has
room for only so many stalls a warp that issues one more, until there is room
again. That must be when a transfer completes, not when a warp waits for it:
the stalled warp may be the one that would wait.

### 3.3 Waiting

`dma.wait` takes a handle. Any warp may wait for any handle. Every thread of
the active path supplies the same handle, and anything else is illegal; so is
a handle of a warp that does not exist.

A transfer is **complete** once it has copied its whole block. The transfers of
each warp complete **in order**, in the order that warp issued them. A
`dma.wait` waits until the transfer its handle names is complete, so it
**covers** that transfer and every one the same warp issued before it: their
accesses happen before the wait ([`RACES.md`](RACES.md) §3), and the waiting
warp may use their blocks again. Another warp may only once it has waited too,
or has synchronised with a warp that has. Waiting for a warp's latest handle
covers all of its transfers.

- **Already complete.** The wait is over at once, as awaiting a finished task
  is. It covers the transfers all the same.
- **Not issued yet, by another warp.** The waiting warp **waits**: it
  executes nothing, on any of its paths, until the warp the handle names has
  issued that transfer and it is complete. If that can never happen, the
  machine has deadlocked, which is illegal ([`RACES.md`](RACES.md) §5.3); so is
  waiting for a warp that has executed `wdone` without issuing it.
- **Not issued yet, by the waiting warp itself.** Illegal: the warp would wait
  for itself.

A run may end with transfers that no warp has waited for: each copied its bytes
at the instruction that issued it (§3.4), so the observation shows them. An
implementation therefore ends the run only once every transfer is complete.

### 3.4 What may touch a transfer's blocks

A transfer reads one block and writes the other, and these accesses race like
any others ([`RACES.md`](RACES.md) §2–§4). They happen after the instruction
that issues it and before every `dma.wait` that covers it. So whatever else
touches one of its blocks, whether a warp, the issuing one included, or another
transfer, must do so before the issue or after such a wait, in happens-before.
Otherwise it is a race, and illegal. Only the block that the transfer reads may
be read in between, because two reads do not conflict.

So nothing can tell *when* between issue and wait a transfer copies its bytes.
The spec says it copies them **at the instruction that issues it**: in the
memory order, all of its accesses are there, at once.

## 4. Encodings

funct3 selects the instruction within its major opcode (unprivileged ISA,
"RISC-V base opcode map"), as on custom-0 ([`ISA.md`](ISA.md) §4). The
opcode alone gives the format: every instruction on custom-0 is I-type or a
single fixed word, and every one on custom-1 is R4-type.

`dma.get` and `dma.put` need three source registers, so they use the R4-type
format of F's fused multiply-adds (unprivileged ISA, "Single-Precision
Floating-Point Computational Instructions"): `rs3` in bits 31:27, a 2-bit
field in bits 26:25, which is zero. Their registers are integer registers,
unlike those of a fused multiply-add. `dma.wait` is I-type, like `binit` and
`bsync`, with `rd` and the immediate zero.

| Opcode | funct3 | Format | Instruction | Operands |
|---|---|---|---|---|
| custom-1, `0101011` | `000` | R4 | `dma.get rd, rs1, rs2, rs3` | `rd` ← handle; `x[rs1]` scratchpad address, `x[rs2]` main-memory address, `x[rs3]` length in bytes |
| custom-1, `0101011` | `001` | R4 | `dma.put rd, rs1, rs2, rs3` | as `dma.get` |
| custom-0, `0001011` | `011` | I | `dma.wait rs1` | `x[rs1]` the handle |

With `sig` on `101` ([`ISA.md`](ISA.md) §4), this leaves custom-0 two free
funct3 values (`110`, `111`); the rest of custom-1 is TBD.

## 5. Analysis

### 5.1 Why a transfer may be taken to copy at issue

A real DMA engine copies over many cycles while the warps run. Under §3.4,
nothing may read its destination before the wait, which would show how far the
copy has got, or write its source, which would change what it copies. So every
point between issue and wait gives the same result, and the spec can fix one:
the issue. The spec stays deterministic (`../CONTRACT.md` §1) without timing,
and DMA is not a scheduled agent: it takes no turns.

The model needs no timing either. It copies the block at the issue, and its race
checker ([`RACES.md`](RACES.md) §5.2) knows which waits cover it.

### 5.2 Banks

Word-interleaved banks, as many as a warp has threads, serve a lockstep
word access at consecutive addresses in one cycle; a stride that is a multiple
of the bank count serialises it. Because banks change only timing, the bank
layout can be chosen for the hardware without touching the spec. What the
hardware must ensure while it serialises an access, so that no valid kernel can
tell, is in [`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §4.5.

### 5.3 Barriers and atomics

`binit`, `bsync` and atomic accesses write memory, so until a wait covers a
transfer, §3.4 keeps them out of its scratchpad block, whichever way it copies.
A transfer that writes a pair holding a barrier ends it
([`BARRIERS.md`](BARRIERS.md) §2), and §2 there makes that illegal while the
barrier waits, or when the barrier belongs to another warp and is not spent. A
transfer that reads a pair holding a barrier is illegal there too.

### 5.4 Handles: async and await

A handle is a future: `dma.get` starts the work and returns at once, and
`dma.wait` on its handle is the await. A kernel can double-buffer by waiting
only for the tile it is about to use while the next one streams in, which a
wait for everything would forbid. Interrupts would let the hardware tell the
warp instead, but Dolunay has no traps (`../CONTRACT.md` §2), and a wait is a
point explicit in the code, like every other switch in the schedule.

Handles are deterministic because they count, per warp: their value
depends only on the issuing warp's own program, so the model and an RTL agree
on every register that holds one. A count over the whole machine would not
do: it would follow the order in which warps issue, which a machine whose
warps do not take turns in a fixed order ([`RACES.md`](RACES.md))
does not fix.

Because a warp can compute another warp's handles, a wait for a handle not
issued yet is a **signal** between warps: warp B waiting for warp A's *k*-th
transfer continues only once A has issued it. Which transfers a wait covers
depends only on the handle, so this synchronisation cannot race
([`RACES.md`](RACES.md)). For a signal without a transfer there are `sig` and
`wait` ([`RACES.md`](RACES.md) §3.1), so a transfer of length zero, which would
serve as one, stays illegal (§3.1).

In-order completion lets the hardware do with two counters per warp, of the
transfers it has issued and of those complete: `dma.wait` stalls until the named
warp's completed count passes the handle's count. The model needs only the
first, since it copies at the issue. One FIFO of transfers for the whole
machine, completing in its own order, serves: it completes at least what the
spec requires, and §3.4 makes completing more unobservable. The cost is
head-of-line blocking: waiting for a short transfer issued behind a long one
waits for both.

The order is only of completion. The spec already takes every transfer to
copy at issue (§3.4), so a warp's transfers also take effect in issue order;
only the race rule (§3.4) stops a kernel from relying on that, for example by
putting a block out and getting a new one into it without a wait between.

A count does not wrap (§3.2), because a warp may wait for a transfer not issued
yet. If counts wrapped, one handle could name a transfer long complete and one
still to come, and which of them a wait means would depend on timing.

### 5.5 Why `fence` does nothing

Between warps, memory is ordered only by happens-before
([`RACES.md`](RACES.md) §3), whose edges are signals and DMA handles, and a
transfer only by its issue and the waits that cover it (§3.4). So `fence` has
nothing left to order, and it does nothing ([`ISA.md`](ISA.md) §2).

### 5.6 Bytes without a value

Under §2, a valid kernel never loads a byte without a value, but an RTL's
memories hold something there, and a bitwise comparison of dumps
(`../CONTRACT.md` §4) would fail on it. So the observation marks those bytes, in
the scratchpad and in main memory, and they are not compared.

A transfer copies them (§3.1) instead of being illegal. So a kernel can get a
large buffer before it knows how much of it the input fills, and put one that it
filled only in part. No result depends on what the RTL holds there, because only
a transfer may read it. What the rule costs: a thread that forgets to fill its
part of a block leaves a hole in the output, and the run is still valid. The
observation shows the hole as `null`, but the comparison with the RTL skips it.

### 5.7 A warp of one thread

`dma.get`, `dma.put` and `dma.wait` are ordinary instructions on a hart, and
the warp's program order is its only order: the get's data is in the
scratchpad at the next instruction, though using it before the wait is
illegal. Nothing in §1–§3 needs a second thread to make sense
([`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §4.1).

### 5.8 Stacks

C needs a stack per thread. With the scratchpad the only writable memory a
thread reaches, every stack is in it: threads per warp × warps × stack size
bytes, carved out by software from `xwarpid` and `xthrid`
([`ISA.md`](ISA.md) §3). With 32 × 32 threads and 256-byte stacks that is
256 KiB, so the stack budget, not the data, may set the scratchpad's size.

## 6. TBD

1. **The scratchpad's base and size**, and the code region's size: the memory
   map and the initial PC (`../CONTRACT.md` §2, Open).
2. **Main memory's size.**
3. **Strided and two-dimensional transfers**, as a matrix tile needs.
4. **The handle's layout:** how many bits the warp ID takes, which leaves the
   rest to the count (§3.2); it follows the number of warps (`../CONTRACT.md`
   §2, Open).
