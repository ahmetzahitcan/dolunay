# Barriers

**Status: approved 2026-12-09.**
*TBD* and *illegal* have the meanings in
[`README.md`](README.md#terminology).

This document specifies `binit` and `bsync`, whose rules
[`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §2 leaves to it. A barrier is a word in memory,
and `bsync` is an atomic access to it ([`ATOMICS.md`](ATOMICS.md)). §1–§5 are
the rules; §6 is analysis.

Below, *P* is the set of threads of the active path, and *N* is the number of
threads per warp.

## 1. The barrier word

A barrier is a naturally aligned 32-bit word in memory that a store may write.
Software chooses its address and passes it to `binit` and `bsync`. The word
holds two sets of threads of one warp, as masks in which bit *t* stands for
thread *t*:

| Bits | Field | Meaning |
|---|---|---|
| `2N-1 : N` | *E* | the **expected** threads |
| `N-1 : 0` | *R* | the threads that have **arrived** |
| `31 : 2N` | — | zero |

This format requires *N* ≤ 16.

As for an atomic access ([`ATOMICS.md`](ATOMICS.md) §1), every thread of the
active path supplies the same address, and anything else is illegal; a
misaligned address, an unmapped one, or one in memory that cannot be written is
illegal (`../CONTRACT.md` §2, No traps).

## 2. Words that hold a barrier

A word **holds a barrier** from a `binit` that writes it until it is written by
anything other than `binit` or `bsync`. The barrier belongs to the warp that
executed that `binit`. It is:

- **idle** while *R* is empty;
- **waiting** while *R* is neither empty nor *E*; the paths **blocked on it**
  are those whose threads are in *R*;
- **spent** once *R* = *E*.

While a word holds a barrier:

- reading it other than by `bsync` is illegal: loads, atomic accesses, other
  warps, and DMA;
- writing it while the barrier is waiting is illegal, whoever writes it,
  `binit` included;
- writing it from a warp other than the barrier's is illegal unless the
  barrier is spent: stores, atomic accesses and `binit`.

## 3. `binit`

`binit` writes, once for the active path, the barrier word *E* = *P*, *R*
empty. It is one store, not one per thread, so the store-conflict rule
([`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §3) does not apply among its
threads.

## 4. `bsync`

`bsync` is an atomic access to the barrier word ([`ATOMICS.md`](ATOMICS.md)
§1) that writes no register. With *E* and *R* read from the word:

1. If the word holds no barrier, the barrier belongs to another warp, *P* is
   not contained in *E*, or *P* and *R* share a thread, the `bsync` is illegal.
2. Let *R′* = *R* ∪ *P*. The `bsync` writes *E* and *R′* to the word.
3. If *R′* ≠ *E*, the `bsync` **blocks**: the active path becomes blocked on
   the barrier, and the path at the front of the queue becomes active
   ([`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §2, which also makes this
   illegal when no path is paused).
4. If *R′* = *E*, the `bsync` **releases**: the active path and every path
   blocked on the barrier combine into one active path, which continues after
   the `bsync`. The barrier is now spent.

That the paths a release combines are all blocked at the same `bsync`
instruction as the active path is already required
([`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §2).

## 5. Encodings

Both use the custom-0 major opcode, `0001011` ([`ISA.md`](ISA.md) §4), in the
I-type format (unprivileged ISA, "Base Instruction Formats"), with `rd` zero.
The barrier's address is `x[rs1]` plus the sign-extended 12-bit immediate, as
for a load.

| funct3 | Instruction |
|---|---|
| `001` | `binit imm(rs1)` |
| `010` | `bsync imm(rs1)` |

These are the encodings of `../../control_unit/control_unit.csv` and of
`../../ss/src/simt.c`.

## 6. Analysis

### 6.1 Parity with the RTL

All of a barrier's state is in its word, with a fixed format, so the
observation's memory dump shows it, and a model and an RTL are compared on it
bitwise (`../CONTRACT.md` §4); no line of its own is needed. The rules of §2
and §4 that make an act illegal cost that comparison nothing, because only
valid kernels are compared. A model tracks which words hold a barrier, and
whose, only to detect those acts; that record is not part of the observation.

### 6.2 Blocked threads need no state outside memory

A blocked thread exists only as a bit in *R*, and its registers. Its PC is not
needed: every thread a release combines is at the same `bsync`, so they all
continue after it. §2 makes the word unreadable and, while threads are blocked,
unwritable, so nothing can disturb that record.

### 6.3 Why a write to a waiting barrier is illegal at once

While a barrier waits, its blocked threads can be released only by a `bsync`
on it. A write that ended it would strand them: the kernel could only end later
in `deadlock` or an illegal `wdone`, far from the cause. Making the write itself
illegal reports the cause.

### 6.4 Why a release leaves the barrier spent

A spent barrier has *R* = *E*, so a `bsync` on it is illegal by §4, step 1,
since *P* and *R* share a thread. A barrier is used again only after another
`binit`, and a forgotten `binit` is reported. Every barrier in the previous
corpus runs `binit` before each use.

### 6.5 A warp of one thread

`binit` writes *E* = {0}, *R* empty; `bsync` finds *R′* = {0} = *E*, writes it
and releases at once. On a hart, a barrier changes no path state.

### 6.6 Geometry

The format fixes *N* ≤ 16 for every implementation; the geometry is otherwise
open (`../CONTRACT.md` §2).
