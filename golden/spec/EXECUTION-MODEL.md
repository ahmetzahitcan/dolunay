# Execution model: warp program order, paths, lockstep

**Status: approved 2026-12-05.** Started from the maintainer's proposal of
2026-11-07; revised 2026-11-16 for the redesign, 2026-12-05 for the order
of paths and of warps, 2026-12-14 for races between warps, 2026-12-16 for
`fence`, and 2026-12-23 for bank conflicts. §1–§3 are the rules; §4 is analysis
behind them and §5 lists what is TBD. *TBD* and *illegal* have the meanings in
[`README.md`](README.md#terminology).

---

## 1. Warp program order and warp state

RVWMO (RISC-V unprivileged specification, chapter "RVWMO Memory Consistency
Model") defines **program order** informally as the architectural order in
which a hart executes its instructions. Dolunay defines the **warp program
order** (WPO) of a warp the same way: the architectural order in which the warp
executes its instructions. Each element of the WPO is one instruction executed
by the warp's active path, on all of that path's threads. **Each element is
atomic:** to any observer outside the warp, either every thread of the path has
executed it or none has.

At every point of the WPO, the warp's **path state** is:

- a set of **paths**; each path is a set of threads with one PC, and every
  thread of the warp belongs to exactly one path;
- each path in exactly one of three states:
  - **active** — exactly one path; it executes the next instruction;
  - **paused** — zero or more paths, in a **queue**, in the order they were
    paused; ready to run, waiting for control;
  - **blocked** — zero or more paths; waiting in `bsync`, and not eligible to
    receive control from `yield`.

Each path's **leader** is its thread with the lowest ID.

The path state is architectural state, carried through the WPO like any other.

## 2. How an instruction changes the path state

**Every instruction generates a set of next PCs.** It maps each thread of the
active path to one next PC — an N → 1 mapping from threads to PCs. For most
instructions the set has one element, `pc + 4`, so nothing changes; a branch or jump whose threads all agree is
the same case. When the set has more than one element:

- the active path is split by the mapping, one new path per PC;
- the next active path is the new path that holds the active path's leader;
- the other new paths join the back of the queue, in order of their leaders'
  IDs;
- every other path keeps its state.

**The PC rule.** A thread's next PC is a function of its own PC and
registers, and of memory as the spec orders it at that instruction. It never
depends on another thread's PC or registers, in its own path or any other. The
rule constrains only the PC: an instruction may move data between threads. So
where a path splits is a fact about each thread alone.

Further rules:

- **`yield`** puts the active path at the back of the queue and makes the path
  at the front active. The set of paths does not change. With no paused path,
  `yield` does nothing.
- **`bsync`** is the only way paths combine. Its rules are in
  [`BARRIERS.md`](BARRIERS.md); it does one of two things:
  - makes the active path blocked and the path at the front of the queue
    active; or
  - combines the active path with a set of blocked paths into one active path.

  Which of the two happens is decided by the release condition of
  [`BARRIERS.md`](BARRIERS.md) §4, not left to the implementation. A `bsync` whose release condition
  does not hold while no path is paused is **illegal**: it would leave the warp
  without an active path. A correctly used barrier never gets there, because
  once every other path is blocked, the condition holds.

  The paths a `bsync` combines must be blocked at the same `bsync` instruction
  as the active path. Combining threads at different instructions is
  **illegal**. The combined path continues after that instruction.
- **No implicit merging.** Two paths are never combined except by `bsync`, even
  when they reach the same PC. An implementation must not merge them, for
  example at a post-dominator (§4.2). Dolunay keeps a hardware path list, not a
  reconvergence stack.
- **Finishing.** Only the whole warp finishes. `wdone` is legal only when
  the active path holds every thread of the warp; executed by any other path it
  is **illegal**.

## 3. Warps and memory

**The warps run in any interleaving** ([`RACES.md`](RACES.md) §1). Each
element of a warp's WPO is atomic to other warps. A warp that has executed
`wdone` executes nothing more, and a warp waiting for a transfer
([`MEMORY.md`](MEMORY.md) §3.3) or a signal ([`RACES.md`](RACES.md)
§3.1) nothing until its wait ends.

The interleaving that one run takes is its **memory order**: one total
order of every instruction the run executes, with a transfer's accesses at
the instruction that issues it ([`MEMORY.md`](MEMORY.md) §3.4). It
differs between runs. For a race-free kernel, a load also returns, for each
byte, the latest store to it before the load in the memory order, whichever
interleaving that is ([`RACES.md`](RACES.md) §5.1). This follows from the
rules below; it is not a second rule.

**Within a warp, memory follows the WPO.** A load returns, for each byte,
the value of the latest store to it before the load in the WPO, or the
byte's initial value if there is none, so a load sees the latest earlier
store of *any* thread of the warp. Between warps, two conflicting accesses
must be ordered by happens-before ([`RACES.md`](RACES.md) §3–§4), so no
communication between warps needs a fence either. `fence` does nothing
([`ISA.md`](ISA.md) §2).

Further rules:

- **No standard atomics.** Dolunay implements neither A nor Zalrsc.
  Atomics between warps are warp-level and execute once for the active path;
  they are to be written (§5).
- **One WPO element holds the accesses of several threads**, all loads or all
  stores, and is one element of the memory order (§1). Stores by two of
  its threads to overlapping bytes are **illegal**. So no order among an
  element's accesses is observable.
- **No memory-mapped I/O.** Every mapped address is memory.

---

## 4. Analysis

### 4.1 Two sanity properties

- **A warp of one thread is a RISC-V hart**, with Dolunay's exemptions from the
  standard ([`ISA.md`](ISA.md)). It has one path, the WPO
  is its program order, and every rule above must reduce to the standard. This
  is a cheap test for every later rule, and what lets a stock RISC-V hart serve
  as an oracle for single-thread programs.
- **Each thread's program order is the WPO restricted to the instructions its
  path executed.** Per-thread RISC-V semantics (registers, dependencies) are
  untouched; the WPO only adds an order between threads.

### 4.2 Why implicit merging is observable

Take path A = threads {0, 2} and path B = threads {1, 3} at the same store
instruction; threads 1 and 2 store to `x`, threads 0 and 3 store to `y`. As two
paths, the stores take effect A then B (threads 0, 2, 1, 3: `x` from thread 1,
`y` from thread 3) or B then A (1, 3, 0, 2: `x` from thread 2, `y` from thread
0). Merged into one path, threads 1 and 2 store to `x` in one lockstep
instruction, which is an illegal store conflict the program as written does not
contain. So a merge is not a hidden optimisation; it changes the meaning, hence
§2 forbids it.

### 4.3 Finishing, and misused barriers

Finishing is per warp: `wdone` stops a warp. Apart from that, the only
way a warp could be left without an active path is the illegal `bsync` of §2 —
a split always activates one of its new paths, and `yield` with no paused path
does nothing. The misuse is illegal, and so is every other deadlock
([`RACES.md`](RACES.md) §5.3).

An illegal `wdone` or an illegal `bsync` is detected when it is executed, and
the model reports it as the `illegal` termination, with the PC of that
instruction (`../CONTRACT.md` §1, guarantee 2, and §4). An illegal instruction
has no effect, so a warp is never left holding only blocked paths. A typical
cause is two paths that should meet calling `bsync` on different barriers: the
second one blocks with no path paused.

### 4.4 No traps

Dolunay has no traps. Where RISC-V would trap, the act is illegal instead
(`../CONTRACT.md` §2, No traps), and the model ends the run as `illegal`. So a
fault never splits a path, and there is no trap state to specify.

### 4.5 Consequences

- **Kernels:** no communication needs fences, between the paths of one warp
  or between warps (§3); two paths that hand off through `yield` see each
  other's stores. Mutual exclusion
  between the paths of one warp needs no atomics either, because paths switch
  only at explicit points.
- **Hardware:** a warp's later loads must see its earlier stores from any
  thread, which means a per-warp store queue with forwarding across threads
  rather than a per-thread one. Warps run in any interleaving
  ([`RACES.md`](RACES.md)), so a stall of one warp need not stall the others.
- **Bank conflicts:** a banked scratchpad may spread one lockstep access over
  several cycles, and other warps' accesses may then come in between. In a
  kernel that is not illegal, a conflicting one never does. Happens-before
  ([`RACES.md`](RACES.md) §3–§4) puts it before this access, and then it is
  already complete, or after a `sig` or a transfer that follows this access.
  That needs two things of the hardware:
  - A `sig`, or the start of a transfer, takes effect only once its warp's
    earlier accesses to memory are complete.
  - No other atomic access to a word comes between an atomic's read and its
    write. Two warps may add to one counter without any order
    ([`RACES.md`](RACES.md) §2), and one of the adds could get lost.

---

## 5. TBD

1. **Synchronisation:** the data instructions within a warp, and whether
   they may read threads outside the active path; the operations of the
   warp-level atomics ([`ATOMICS.md`](ATOMICS.md) §5).
