# Memory: the scratchpad and DMA

**Status: draft, not approved.** Nothing here is authoritative until the
maintainer approves it. Every choice this draft makes is listed in §7, with
its alternatives. *TBD* and *illegal* have the meanings in
[`README.md`](README.md#terminology).

This document specifies the memories of the machine and how data moves
between them: the **scratchpad**, which the threads of every warp load from
and store to, and **main memory**, which only **DMA** reaches
(`../CONTRACT.md` §2, Memory). §1–§4 are the rules; §5 is analysis; §6 lists
what is TBD; §7 lists the decisions.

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
to a warp or a thread. Memory is sequentially consistent in the memory order
([`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §3), and §3 below keeps it so with
DMA.

## 2. The scratchpad

- **Accesses** are those of RV32I and F: byte, halfword and word, naturally
  aligned (`../CONTRACT.md` §2, No traps).
- **Banks are not architectural.** The scratchpad is banked, but which bank
  holds an address, and how many accesses an instruction's threads make to one
  bank, change only how long the instruction takes, never what it does. A
  kernel cannot observe the banking, and the model does not reproduce it
  (`../CONTRACT.md` §2). The model *may* count bank conflicts for profiling
  (G3), under a bank layout that is a profiling parameter, not part of the
  spec (§5.2).
- **Initial contents.** No byte of the scratchpad has a value until a store,
  an atomic access, `binit`, `bsync` or a transfer writes it. Reading a byte
  before then is illegal, as reading a register before writing it is
  ([`ISA.md`](ISA.md) §2). The code region holds the program's image, a flat
  binary, from its base. A byte past the image's end has no value, and loading
  or fetching it is illegal.

## 3. DMA

### 3.1 Transfers

A **transfer** copies a block of bytes between main memory and the
scratchpad, in one of two directions:

- **get**: main memory → scratchpad;
- **put**: scratchpad → main memory.

It is described by a scratchpad address, a main-memory address and a length.
Both addresses are word-aligned, the length is a nonzero multiple of 4, and
the scratchpad block lies wholly in the scratchpad; anything else is illegal.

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
**count**, in the low bits, modulo the field's size. How many bits the warp
ID takes is TBD with the number of warps (§6). So a handle depends only on
its warp's own program, and any warp can compute the handle of another
warp's *k*-th transfer without being told it.

A transfer is **in flight** from the instruction that issues it until a
`dma.wait` (§3.3), of any warp, completes it.

### 3.3 Waiting

`dma.wait` takes a handle. Any warp may wait for any handle. Every thread of
the active path supplies the same handle, and anything else is illegal.

The transfers of each warp complete **in order**, in the order that warp
issued them. A `dma.wait` completes the transfer its handle names and every
transfer the same warp issued before it. After it, those transfers have taken
effect and their blocks may be accessed again; that warp's later transfers,
and every other warp's, stay in flight. So waiting for a warp's latest handle
completes all of its transfers.

- **A finished transfer.** Waiting for a transfer that is no longer in flight
  does nothing, as awaiting a finished task does.
- **Not issued yet, by another warp.** The waiting warp **waits**: it
  executes nothing, on any of its paths, until the warp the handle names
  issues that transfer; the `dma.wait` then completes it as above. A
  transfer that is never issued leaves the warp waiting forever, and if
  every warp that has not executed `wdone` is waiting, the run ends as
  `illegal`: the last of them to wait deadlocks the machine (`../CONTRACT.md` §1). Waiting for a handle of a warp that has
  executed `wdone` without issuing it is illegal.
- **Not issued yet, by the waiting warp itself.** Illegal: the warp would wait
  for itself.
- **Reuse.** Issuing a transfer whose handle is that of one still in flight
  is illegal; only a warp whose count has wrapped can do it.

A run may end with transfers in flight: each copied its bytes at the
instruction that issued it (§3.4), so the observation shows them. An
implementation therefore ends the run only once its transfers have
finished.

### 3.4 What a transfer in flight locks

While a transfer is in flight, it **locks** its scratchpad block and its
main-memory block. Then:

- any access to a byte of its scratchpad block by anything but the transfer
  is illegal, whatever the warp: a load, a store, an atomic access, `binit`
  or `bsync`;
- two transfers in flight whose blocks in the same memory overlap are illegal,
  unless both only read it (two puts from one scratchpad block, or two gets
  from one main-memory block).

So nothing can tell *when* between issue and wait a transfer copies its bytes.
The spec says it copies them **at the instruction that issues it**: in the
memory order, a get writes and a put reads its whole block there, at once.

## 4. Encodings

funct3 selects the instruction within its major opcode (unprivileged ISA,
"RISC-V base opcode map"), as on custom-0 ([`ISA.md`](ISA.md) §4). The
opcode alone gives the format: every instruction on custom-0 is I-type or a
single fixed word, and every one on custom-1 is R4-type.

`dma.get` and `dma.put` need three source registers, so they use the R4-type
format of F's fused multiply-adds (unprivileged ISA, "Single-Precision
Floating-Point Computational Instructions"): `rs3` in bits 31:27, a 2-bit
field in bits 26:25, which is zero. `dma.wait` is I-type, like `binit` and
`bsync`, with `rd` and the immediate zero.

| Opcode | funct3 | Format | Instruction | Operands |
|---|---|---|---|---|
| custom-1, `0101011` | `000` | R4 | `dma.get rd, rs1, rs2, rs3` | `rd` ← handle; `x[rs1]` scratchpad address, `x[rs2]` main-memory address, `x[rs3]` length in bytes |
| custom-1, `0101011` | `001` | R4 | `dma.put rd, rs1, rs2, rs3` | as `dma.get` |
| custom-0, `0001011` | `011` | I | `dma.wait rs1` | `x[rs1]` the handle |

With `sig` on `101` ([`ISA.md`](ISA.md) §4), this leaves custom-0 two free
funct3 values (`110`, `111`); the rest of custom-1 is TBD.
[`ISA.md`](ISA.md) §4 already names custom-1 as the R4-type opcode of the
transfers; approving this section adds these three rows to its table.

## 5. Analysis

### 5.1 Why a transfer may be taken to copy at issue

A real DMA engine copies over many cycles while the warps run. §3.4 makes
every byte the transfer touches unobservable until the wait: no access may
read its destination, which would show how far the copy has got, or write its
source, which would change what it copies. So every point between issue and
wait gives the same result, and the spec can fix one: the issue. The spec
stays deterministic (`../CONTRACT.md` §1) without timing, and DMA is not a
scheduled agent: it takes no turns, and the schedule stays the warps' round
robin ([`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §3).

The model needs no timing either. It copies the block at issue, and records
each transfer's blocks until its warp's wait only to detect the illegal acts
of §3.4.

### 5.2 Banks

Word-interleaved banks, as many as a warp has threads, serve a lockstep
word access at consecutive addresses in one cycle; a stride that is a multiple
of the bank count serialises it. Because banks change only timing, the bank
layout can be chosen for the hardware without touching the spec, and the
model can report conflicts per instruction for G3. Whatever the
serialisation, the instruction stays atomic to other warps and to DMA
([`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §4.5). Whether the hardware must
keep other warps' accesses out while it serialises is open (§6, item 10).

### 5.3 Barriers and atomics

A barrier pair inside a block in flight is unreachable by §3.4, so `binit`
and `bsync` on it are illegal. A transfer that writes a pair holding a
barrier ends it ([`BARRIERS.md`](BARRIERS.md) §2), and §2 there makes that
illegal while the barrier waits, or when the warp is not the barrier's. A
transfer that reads a pair holding a barrier is illegal there too.

§3.4 answers [`ATOMICS.md`](ATOMICS.md) §5, item 2: an atomic access to a
block in flight is illegal.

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
transfer continues only once A has issued it. A transfer of length zero would
be a pure signal (§6). Which transfers a wait completes depends only on the
handle, so this synchronisation cannot race ([`RACES.md`](RACES.md)).

In-order completion makes a warp's transfers in flight a contiguous range of
counts, so the hardware needs two counters per warp, issued and completed:
a transfer is in flight from the completed count up to, not including, the
issued count, and `dma.wait` stalls until the named warp's completed count
passes the handle's count. The model keeps the same counters. One FIFO of
transfers for the whole machine, completing in its own order, serves: it
completes at least what the spec requires, and §3.4 makes completing more
unobservable. The cost is head-of-line blocking: waiting for a short transfer
issued behind a long one waits for both.

The order is only of completion. The spec already takes every transfer to
copy at issue (§3.4), so a warp's transfers also take effect in issue order;
only the lock on overlapping transfers in flight (§3.4) stops a kernel from
relying on that, for example by putting a block out and getting a new one
into it without a wait between.

A count wraps when it fills its field, and §3.3 makes the wrap harmless: a
handle names at most one transfer in flight.

### 5.5 Why `fence` does nothing

Between warps, memory is ordered only by happens-before
([`RACES.md`](RACES.md) §3), whose edges are signals and DMA handles, and
§3.4 leaves no order of a transfer's effects to observe. `dma.wait` orders
completion, not visibility. So `fence` has nothing left to order, and it
does nothing ([`ISA.md`](ISA.md) §2; §7, D8).

### 5.6 Uninitialised bytes and the observation

Under §2, a valid kernel never reads a byte nobody wrote, but an RTL's
scratchpad holds something there, and a bitwise comparison of dumps
(`../CONTRACT.md` §4) would fail on it. The observation would have to dump
only written bytes, or mark the unwritten ones. Main memory, too, needs its own
dump lines, since a kernel's output lands there after its last put.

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
2. **Main memory's size**, and how a run's inputs and the program's data are
   placed in it.
3. **Strided and two-dimensional transfers**, as a matrix tile needs.
4. **How many transfers** a warp may have in flight, and whether issuing more
   is illegal or only stalls.
5. **The handle's layout:** how many bits the warp ID takes, and so when a
   count wraps; it follows the number of warps (`../CONTRACT.md` §2, Open).
6. **Transfers of length zero**, as pure signals between warps (§5.4); §3.1
   makes them illegal today.
7. **The observation:** main-memory lines, and how unwritten scratchpad bytes
   are dumped (§5.6); a change to `../CONTRACT.md` §4.
8. **A third integer read port.** `dma.get` and `dma.put` read three integer
   registers (§4), unlike F's R4 instructions, which read float registers: the
   RTL needs a third read port on the integer register file, or two cycles to
   read the operands. To be checked with the RTL before the encodings settle.
9. **Alignment with [`RACES.md`](RACES.md)**, if it is approved: §3.4 and
   §5.1 still speak of one fixed memory order of the warps.
10. **Serialising without keeping other warps out.**
    [`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §4.5 says a lockstep access
    that banks serialise over several cycles must keep other warps'
    conflicting accesses out until it completes. Under
    [`RACES.md`](RACES.md) that may be unnecessary. In a kernel that is not
    illegal, another warp's access that conflicts with the instruction is
    ordered with it by happens-before (RACES §2–§4). Ordered before it, the
    access has already executed. Ordered after it, the order runs through a
    `sig` or a transfer this warp issues after the instruction (RACES §3), so
    the access cannot start before the instruction completes. Either way it
    cannot fall between the serialised cycles, and the RTL could let other
    warps' accesses through freely; an illegal kernel's result does not
    matter. Not yet checked: exempt atomics (RACES §2), transfers (§3.4), and
    whether anything else the hardware does relies on the lock. If it does not
    hold, the RTL keeps other warps out, for example by stalling; D3 stands
    either way.

## 7. Decisions this draft makes

Each is a proposal; the alternatives are what the draft rejected.

| # | Decision | Alternatives | What the choice costs or forecloses |
|---|---|---|---|
| D1 | Main memory is a separate address space, reached only by DMA (maintainer, §1) | main memory mapped into the thread address space, with slow loads and stores | Threads cannot touch main memory directly; in exchange, every thread access has scratchpad latency, and main memory never takes part in the warps' memory order |
| D2 | Code is in its own read-only region at 0 (maintainer, §1) | code in the scratchpad, loaded by DMA | Code does not compete with data for scratchpad space or banks; a kernel cannot load code at run time |
| D3 | Banks are not architectural: conflicts cost only time (maintainer, §2; whether serialising must keep other warps out is §6, item 10) | a bank layout in the spec, with conflicts illegal or counted | The spec stays simple and the RTL free to choose; kernels cannot rely on conflict-free patterns beyond profiling |
| D4 | Reading an unwritten scratchpad byte, or a byte of the code region past the image's end, is illegal (maintainer, §2) | initial contents zero; or loaded from the program image | Catches uninitialised reads, as for registers; costs the observation a way to skip unwritten bytes (§5.6) |
| D5 | Transfers are asynchronous, completed by `dma.wait` (maintainer, §3.3) | synchronous: the transfer completes within its instruction | Keeps DMA's point, overlapping copies with computation; synchronous would stall every warp for the whole copy ([`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §4.5) |
| D6 | A block in flight is locked, and accessing it is illegal (maintainer, §3.4) | DMA as a scheduled agent, copying a fixed amount per turn | The spec stays timeless and DMA takes no turns; software cannot consume a block while it streams in |
| D7 | Issued once per active path, operands uniform (maintainer, §3.2) | one transfer per thread | Matches atomics and barriers |
| D8 | `fence` does nothing (maintainer, §5.5) | `fence` as a wait for all of the warp's transfers; `fence` illegal | Standard code, compiled code included, runs unchanged; a kernel that relies on `fence` to order warps has a race, which the model reports |
| D9 | A handle is the issuing warp's ID and its count of transfers issued before, broadcast to the active path's `rd`; any warp may wait for any handle; waiting for a finished one does nothing (maintainer: waiting for one transfer, handles global and named by warp; §3.2–§3.3) | a slot number in a hardware queue; a count over the whole machine; handles private to their warp; IDs chosen by the kernel, or transfers raising a kernel-chosen signal ([`RACES.md`](RACES.md) §3.1) — rejected by the maintainer, 2026-12-13 | Counting keeps handles independent of hardware queue depth; naming the warp keeps them deterministic when warps do not take turns in a fixed order |
| D10 | `dma.get` and `dma.put` take funct3 `000` and `001` of custom-1 (`0101011`), R4-type; `dma.wait` takes funct3 `011` of custom-0, I-type (maintainer, §4) | all three on custom-0's free funct3 values; a descriptor in the scratchpad, one operand; the length in an immediate | The opcode alone gives the format; costs a second decoded opcode, and keeps funct3 values of custom-0 free (§4) |
| D11 | Each warp's transfers complete in order: waiting for a handle completes every earlier transfer of the same warp (maintainer, §3.3) | completion in any order, each wait completing only its own transfer; one order over the whole machine | Two counters per warp instead of a set of handles; waiting for everything needs no instruction; waiting for a short transfer behind a long one waits for both |
| D12 | Waiting for a handle another warp has not issued yet waits until it does; for one the waiting warp has not issued, it is illegal (maintainer, §3.3) | illegal in both cases | Gives a signal between warps that cannot race; costs a waiting state for warps, and a cycle of waits ends the run as `illegal`, as a deadlock |
