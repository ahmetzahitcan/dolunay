# Warp-level atomic accesses

**Status: approved 2026-12-09; amended 2026-12-14.** Sections marked TBD are not written yet.
*TBD* and *illegal* have the meanings in
[`README.md`](README.md#terminology).

This document specifies the **atomic access**: the memory operation that the
warp-level atomics are built on (`../CONTRACT.md` §2,
Synchronisation). It adds no address space and no new kind of memory.
§1–§3 are the rules; §4 is analysis; §5 lists what is open.

## 1. What an atomic access is

An atomic access is one element of the warp program order
([`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §1) that, **once for the active
path as a whole**, not once per thread:

1. reads the word at one address, the **old value**;
2. computes a new value from the old value and the operands of the active
   path's threads;
3. writes the new value to the same word;
4. writes the old value to `rd` of **every thread of the active path**.

Every thread of the active path supplies the same address; an atomic access
whose threads supply different addresses is illegal. The word is a naturally
aligned 32-bit word. A misaligned address, an unmapped
one, or one in memory that cannot be written is illegal, as for any store
(`../CONTRACT.md` §2, No traps).

An atomic instruction is defined over the **set of threads** of the active
path, not over one thread: its definition gives the new value as a function of
the old value and of every one of those threads' operands, each known by its
thread's ID. It cannot depend on an order among the threads, because there is
none ([`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §3).

An atomic access is one access, not one per thread, so the store-conflict rule
([`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §3) does not apply among its
threads.

## 2. Atomicity and order

No rule beyond the execution model is needed. Every element of the WPO is atomic
to any observer outside the warp ([`EXECUTION-MODEL.md`](EXECUTION-MODEL.md)
§1), and the memory order interleaves whole elements
([`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §3). So the read and the write of an
atomic access are adjacent in the memory order: no access by another warp, and
none by DMA once it exists, falls between them.

Within the warp, an atomic access is ordered with the warp's other accesses by
the WPO, like any instruction.

## 3. Which memory

Any word that a store may write may be the target of an atomic access. Ordinary
loads and stores may access the same word; nothing marks a word as atomic.

Between warps, two atomic accesses to the same word race unless they are
ordered by happens-before, or both apply the same order-independent
operation and discard the old value ([`RACES.md`](RACES.md) §2).

## 4. Analysis

### 4.1 A warp of one thread

With one thread, the active path is that thread, it is its own leader, and the
old value goes to its `rd`: an atomic access is A's `AMO*.W` on a hart
([`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §4.1).

### 4.2 Why once per path

If every thread performed its own atomic access to one word, each thread's old
value would reveal the order of the threads within one lockstep instruction,
which the execution model makes unobservable
([`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §3). One access per path has no such
order.

### 4.3 Barriers

`bsync` reads a barrier's two words and writes one of them in one element of
the WPO ([`BARRIERS.md`](BARRIERS.md) §4), so it is atomic for the same reason
as an atomic access (§2).

### 4.4 Candidate operations

Not a rule: what the drafting found, for choosing the operations of §5.1.

An operation of A applied once per thread is well defined over the set of
threads when applying two threads' operands in either order gives the same
word. Add, and, or, xor, min, max, minu and maxu pass, so each can take every
thread's operand and combine them. Swap and compare-and-swap do not: as
instructions over a set of threads they need operands that are the same on
every thread.

The previous corpus needs: counters and allocation (add: `read_cnt` in
`../../ss/kernels/spmc.c`; the bump of `../../ss/src/shared_heap.c`, though its
check of the remaining size is not a fetch-add); reductions into memory (min,
for the distance in `../../ss/kernels/nearn.c`, though its index, kept beside
the distance with ties to the lower index, needs more than one word); barrier
arrival (or of each thread's bit, as `bsync` does to *R*); and locks and flags
(or with 1 is a test-and-set; and, or a store, releases), which is what
`../../ss/src/mutex.c` builds from LR/SC. None of it needs swap.

The recommendation: add, and, or, xor, min, max, minu and maxu, each combining
every thread's operand; no swap; compare-and-swap decided on its own, since it
is needed only by lock-free structures.

A broadcast old value gives every thread the same number, so a thread claiming
its own slot (old value plus its rank) needs its rank among the active path's
threads. A read-only CSR holding the number of lower-ID threads in the active
path, beside `xrole` ([`ISA.md`](ISA.md) §3), would provide it.

## 5. TBD

1. **Which operations**, and their encodings: A's AMOs, a compare-and-swap, a
   warp-level LR/SC (`../CONTRACT.md` §2, Open). None of them is a
   floating-point operation.
2. **Widths** other than a word.
3. **`aq` and `rl`:** memory needs no ordering beyond happens-before
   ([`RACES.md`](RACES.md) §3), and atomic accesses add no edges to it, so
   they would order nothing; whether the encodings keep them is TBD, with
   `fence` ([`ISA.md`](ISA.md) §2).
4. **DMA:** whether an atomic access may target memory that a transfer in
   flight reads or writes.
