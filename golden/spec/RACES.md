# Races between warps

**Status: approved 2026-12-14; amended 2026-12-16, 2026-12-21 and 2026-12-22.** Sections marked TBD are not written yet.
*TBD* and *illegal* have the meanings in
[`README.md`](README.md#terminology).

If the warps took turns in a fixed order, a warp that stalls — waiting for a
transfer ([`MEMORY.md`](MEMORY.md), draft), or on a bank conflict — would
stall every warp. This document lets the warps run in any interleaving
instead, and keeps the spec
deterministic by making a **race** between warps illegal, with only
synchronisation that cannot itself race. §1–§4 are the rules; §5 is analysis;
§6 lists what is TBD.

## 1. Warps run in any interleaving

Each warp executes its warp program order (WPO), with its paths scheduled as
[`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §1–§2 say. The machine executes
**some interleaving** of the warps' WPOs, which the spec does not fix: a warp
that waits or stalls does not hold the others back. Each element of a WPO
stays atomic to every observer outside its warp
([`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §1).

A valid kernel is race-free (§4), and every interleaving of a race-free kernel
gives the same result (§5.1). So the spec stays deterministic for every valid
kernel (`../CONTRACT.md` §1), without fixing the interleaving.

## 2. Accesses and conflicts

The **accesses** are the reads and writes of memory that the spec gives each
instruction: loads, stores, atomic accesses ([`ATOMICS.md`](ATOMICS.md)),
`binit` and `bsync` ([`BARRIERS.md`](BARRIERS.md)); and the reads and writes
of a transfer's blocks ([`MEMORY.md`](MEMORY.md) §3). A fetch reads only code,
which nothing writes, so it conflicts with nothing.

Two accesses **conflict** when they touch a common **word** (the aligned 4
bytes holding a byte), at least one of them writes it, and either they come
from different warps, or one of them is a transfer's and the other is not
that transfer's.

**One exception:** two atomic accesses do not conflict with each other when
both apply **the same** operation, that operation is one whose result does
not depend on the order of its applications (add, and, or, xor, min, max,
minu, maxu, [`ATOMICS.md`](ATOMICS.md) §4.4), and both have `rd = x0`, so
neither returns the old value. Either order leaves the same word, and nothing
sees the value between them. Two different operations, such as an add and an
or, do conflict: their order changes the word.

## 3. Happens-before

**Happens-before** is the smallest transitive relation in which:

1. within a warp, every access is ordered by the WPO;
2. the instruction that issues a transfer happens before the transfer's
   accesses;
3. a transfer's accesses happen before every `dma.wait` whose handle names
   that transfer, or a later transfer of the same warp — whichever of those
   waits completes it, and whichever finds it already complete;
4. for each signal ID *s*, the *j*-th `sig s` happens before every `wait s`
   whose target is *j* or beyond (§3.1).

Edge 3 does not depend on which wait completes the transfer, and so not on
the interleaving. Atomic accesses add no edges: the exception of §2 only stops
them from conflicting.

So there are two kinds of synchronisation between warps: DMA handles, and
signals (§3.1). For a handle, warp B continues past a wait for warp A's
*k*-th transfer only once A has issued it ([`MEMORY.md`](MEMORY.md) §3.3),
and everything A did before that issue happens before everything B does after
the wait.

### 3.1 Signals

A **signal** is named by an **ID**, a number the kernel chooses and passes in
a register. There are 32 IDs, 0 to 31. Each ID has a **count**: how many
`sig`s on it have taken effect. It starts at zero and is 16 bits wide: a `sig`
on a count that is already 65,535 is illegal, and so is a `wait` whose target
is above 65,535. Both numbers are provisional (§6).

- `sig rs1` adds one to the count of *s* = `x[rs1]`.
- `wait rs1, rs2` waits for the count of *s* = `x[rs1]` to reach the
  **target** *t* = `x[rs2]`: the warp **waits** — it executes nothing, on any
  of its paths — until the count of *s* is at least *t*. If it already is,
  the warp continues at once.

The kernel keeps its own targets: a warp that waits for *N* more `sig`s
adds *N* to the target it waited for last. As for an atomic access
([`ATOMICS.md`](ATOMICS.md) §1), each instruction executes **once for the
active path**: every thread of the active path supplies the same ID, and for
`wait` the same target; anything else is illegal, and so is an ID that does
not exist.

The *j*-th `sig s` is the *j*-th to take effect. One rule makes that
numbering the same in every interleaving. A `wait` with target *t* **splits**
*s* at *t*, and:

> For every split of *s* at *t*, each of the first *t* `sig`s on *s* happens
> before each later one. Anything else is illegal.

Between two splits the `sig`s need no order, as atomic adds that discard the
old value need none (§2): a wait sees only how many there are.

Example: a producer and three consumers, each keeping its target in `t`; the
IDs are written as numbers for short.

```
# producer                    # each consumer
  li   t, 0                     li   t, 0
loop:                         loop:
  fill buffer                   addi t, t, 1
  sig  5                        wait 5, t
  addi t, t, 3                  use buffer
  wait 6, t                     sig  6
  j    loop                     j    loop
```

Each consumer's next `sig 6` comes after its next `wait 5`, which comes after
the producer's next `sig 5`, which comes after the producer's `wait 6` that
split 6 there. So the rule holds without anything added to the code.

A warp whose target is never reached waits forever (§5.3).

## 4. Races

A **race** is two conflicting accesses, neither of which happens before the
other. A race is **illegal**.

This rule subsumes the lock of [`MEMORY.md`](MEMORY.md) §3.4: an access to a
block in flight is a race unless it happens before the issue or after a wait
that covers the transfer.

Breaking the rule of §3.1 is illegal like a race, and reported like one: the
two `sig`s, and the `wait` that made the split.

## 5. Analysis

### 5.1 Why a race-free kernel is deterministic

Every edge of happens-before (§3) is fixed by the warps' own programs: the
WPO by each warp's code; the edges of the DMA handles by the handles, which
each warp computes from its own count ([`MEMORY.md`](MEMORY.md) §5.4); and
the edges of signals by the targets, which each warp computes itself, and by
the numbering of the `sig`s, which the rule of §3.1 makes the same in every
interleaving: each of the first *t* `sig`s on an ID happens before each later
one, so no interleaving can take a later one first. So in a race-free kernel,
by induction over the accesses of any interleaving:

- every load has one latest write to each byte it reads, in happens-before:
  conflicting writes are ordered, and atomic accesses exempt from §2 leave the
  same word in any order and must still happen before the load;
- so every load returns the same value in every interleaving, every warp
  executes the same instructions, and the same happens-before graph results.

The two parts the induction leans on are exactly the two restrictions: no
synchronisation whose outcome depends on timing, and no atomic access between
warps whose returned value depends on order.

**Loads can be evaluated in any memory order.** Every edge of
happens-before points forward in every interleaving, so happens-before is
contained in each memory order ([`EXECUTION-MODEL.md`](EXECUTION-MODEL.md)
§3). In a race-free kernel every store that conflicts with a load is
ordered with it, so the latest store before the load in the memory order is
the latest store that happens before it, up to exempt atomic accesses,
whose order does not change the word. The model relies on this: it keeps
one memory and reads it in its reference run, and the check of §5.2 stops
it at the first race, before any load whose value this would not fix.

### 5.2 How the model checks it

The model still executes **one interleaving of its own choosing**, the
**reference run**: any order the model fixes, so its observation stays
reproducible (`../CONTRACT.md` §1, guarantee 1). Today it is the round robin
of `../model/src/schedule.rs`; the spec does not name it, and by §5.1 the
choice changes nothing for a valid kernel. It checks §4 on that
run with **vector clocks**: a clock per warp and per transfer, and for each
word of memory its last write and its reads since, as in FastTrack (Flanagan
and Freund, PLDI 2009). An access costs a comparison of epochs in the common
case; a lockstep instruction of 32 threads costs 32.

The check is exact for the reference run, and by §5.1 that is enough for
every run. Take any interleaving that has a race, and the first one in it.
Before it, the run was race-free, so by §5.1 every warp has executed the same
instructions as in the reference run, with the same happens-before. The two
racing accesses therefore occur in the reference run too, and are unordered
there as well: the model reports the race. A race-free reference run proves
the kernel race-free in every interleaving.

For signals the model keeps, for each ID, the clock of each `sig` and the
join of the clocks of the first *j* `sig`s, for every *j*. A `wait` with
target *t* joins the *t*-th of those into its warp's clock: edge 4 of §3.
The rule of §3.1 is checked from both sides, since a split is known only
once a `wait` makes it: a `sig` against the largest split below it made so
far, and a `wait` against the `sig`s already past its target. A broken split
is reported as the first race is, by the same argument: the two `sig`s and
the `wait`. The top of a count (§3.1) bounds how many joins the model must
keep.

What the model reports is the two accesses: warp, PC and threads of each, and
the word. That points at the cause, as the illegal acts of
[`BARRIERS.md`](BARRIERS.md) §6.3 do.

**Other interleavings, as a sanity check** (maintainer). Besides the
reference run, the model also runs the kernel in other interleavings and
compares each with the reference run. By §5.1 they cannot differ: if the
reference run does not end as `illegal`, every other run must give the same
observation, bitwise; if it does, every other run must end as `illegal` too,
though the first illegal act it finds may differ (§5.4). A difference is a
defect in the model or in this argument, never a property of the kernel. The
observation is always the reference run's, so it stays reproducible
(`../CONTRACT.md` §1, guarantee 1). Which interleavings, how many, and how a
difference is reported are not decided yet.

### 5.3 Checking that a waited-for transfer is issued

A warp waiting for another warp's handle continues only once that warp
issues the transfer ([`MEMORY.md`](MEMORY.md) §3.3). Whether it ever does is
a property of the other warp's program, so it is the same in every
interleaving (§5.1); what remains is to detect, in the reference run, a wait
that can never end.

Each waiting warp waits for exactly one other warp, so the waits form a graph
in which every node has at most one outgoing edge. A waiting warp can never
continue exactly when following the edges from it reaches either:

1. **a warp that has executed `wdone`** without issuing the transfer: that is
   already illegal at the wait ([`MEMORY.md`](MEMORY.md) §3.3), and so is a
   wait that reaches such a warp through other waiting warps; or
2. **a cycle** of waiting warps: each waits for one that is itself waiting.

Both are found by walking the edges from the warp that starts to wait, and
again from the warps waiting on a warp that executes `wdone`: at most one
step per warp. So the model finds a deadlock **at the instruction that
completes it**: the wait that closes a cycle, or the `wdone` of a warp another
warp waits on. That instruction is illegal.

**A deadlock ends the run** as `illegal`, at once, even while other warps
can still execute (maintainer). The run can no longer end as `all-wdone`, so
continuing would only delay the report and move it away from its cause. Whether
a kernel deadlocks is the same in every interleaving (§5.1), so the termination class is too
(`../CONTRACT.md` §1, guarantee 2).

A warp waiting on a signal waits for no particular warp: any warp that can
still run may yet send the `sig`. So it adds no edge to the graph, and the
model can find the deadlock only once no warp can run: when every warp that
has not executed `wdone` is waiting, for a transfer or a signal. The wait or
`wdone` that brings the machine there is illegal, and the run ends as
`illegal`. If some warp has instead run out of its budget (§5.4), it
might still have sent the `sig`, so the run ends as `timeout`. Signals thus
give up the early report that handles give: a warp waiting for a `sig` no one
will send is reported only once the rest of the machine has stopped too.
Whether a target is ever reached is a property of the programs, the same in
every interleaving (§5.1).

What the walk cannot see is a warp that never issues the transfer because it
runs forever, for example spinning on `j .`. A warp that **provably** never
ends is illegal (maintainer), as a deadlock is: which cases count as proof
is §6.2. Any other warp that runs forever ends as `timeout`.

### 5.4 Ending the run

A run ends as soon as the model finds an illegal act, in
whichever warp it finds it first. Each warp has an **instruction budget of
its own**; a warp that exhausts it stops, and the others go on, so a warp
that runs forever cannot hide another warp's illegal act. The run ends as
`timeout` only once every warp that has not executed `wdone` has stopped. So
`illegal` — certain — always wins over `timeout` — possible (maintainer).
The model reports the first illegal act it finds,
and the observation names the warp.

### 5.5 What it gains and what it forecloses

- **Hardware:** warps may run in any interleaving, so a stalled warp — on a
  wait or on a bank conflict — no longer stalls every warp, and the pipeline
  of [`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §4.5 is no longer the simplest
  correct one. Instructions stay atomic to other warps.
- **G2:** model and RTL are compared only on valid kernels, which are
  race-free, so every interleaving the RTL picks gives the model's
  observation, bitwise.
- **Kernels lose** every pattern whose outcome depends on timing between
  warps: locks (`../../ss/src/mutex.c`), work queues whose consumers claim
  items (`../../ss/kernels/spmc.c`), and a bump allocator shared between warps
  (`../../ss/src/shared_heap.c`). Work is divided between warps statically,
  by warp ID, instead. Within a warp nothing changes: paths still switch in
  the fixed order, and atomic accesses between its paths are ordered by its
  WPO. Signals (§3.1) keep the patterns whose outcome does not depend on
  timing: a pipeline of a producer and its consumers, and a barrier over
  warps, built by the kernel.
- **Atomic accesses between warps** remain useful only for reductions into a
  word that is read after a wait: a counter, a histogram bin, a minimum.

### 5.6 A warp of one thread, and a machine of one warp

With one warp, every access is ordered by its WPO, nothing conflicts, and the
spec is the execution model as it stands. With one thread per warp, each warp
is a hart, and §4 is the data-race freedom of C11 restricted to programs whose
only synchronisation is DMA handles and signals.

With one warp, a `wait` whose target its own earlier `sig`s have not reached
waits forever.

### 5.7 Signals in the hardware

The hardware keeps one count per ID, reset to zero, and nothing per warp, so
its cost grows with the number of IDs, not of warps.

- `sig` increments one count. If at most one instruction of the machine takes
  effect per cycle, no two `sig`s meet, and the increment needs no
  arbitration.
- `wait` reads two registers and compares the count with the target. A
  count does not wrap (§3.1), so this is a plain unsigned comparison.
  A `wait` that fails does not advance its warp's PC and executes again on
  the warp's next turn; no other warp stalls. Counts only grow, so a `wait`
  that reads a stale count is only delayed, never let through early.
- Whether a warp's next turn comes for free depends on the pipeline: if each
  warp has a slot of its own, a failing `wait` costs its own slot and nothing
  else; with fewer warps than stages the scheduler must skip a waiting warp.
- The rule of §3.1, and every thread supplying the same ID and target, are
  checked by the model only: an implementation need execute only valid
  kernels.

## 6. TBD

1. **Signals (§3.1).** Open:
   1. **How many IDs, and the width of a count.** Provisionally 32 IDs and
      16 bits, kept small for the RTL, with a `sig` past the top illegal
      (§3.1). If kernels need more `sig`s than a count holds, the plan is a
      count that wraps, compared modulo its width. A wait is then ambiguous
      once the count lies half the range or more past its target, so that
      change needs a rule making it illegal.
   2. **The observation:** counts are architectural state, which G2 compares
      bitwise; `../CONTRACT.md` §4 has no line for them.
   3. **Zero-length transfers as signals** ([`MEMORY.md`](MEMORY.md) §6.6):
      signals may make them unnecessary.
2. **Which warps provably never end** (§5.3): at least a control transfer to
   the instruction itself, such as `j .`.
3. **Whether `illegal` is too harsh for a race** (raised by the maintainer,
   2026-12-22). Nothing is decided, and §4 holds until it is. Three questions:
   1. **Is a kernel with a race valid**, and a race only a warning? Its result
      would depend on the interleaving: `../CONTRACT.md` §1 could not promise
      one result, a mismatch between model and RTL would not prove a defect,
      and one run would not stand for all (§5.1). Polling a flag in memory is
      a race for the same reason; `sig` and `wait` replace it.
   2. **Must the model stop at the first race?** It could note a race or a
      broken split, commit the instruction, go on, and still end as `illegal`,
      with all it found and a result of that interleaving only. But other
      illegal acts have no effect to continue with, what follows the first
      race may be only its consequence, and the check of §5.2 is exact only up
      to it. As an option or as the rule, this changes §5.4 and
      `../CONTRACT.md` §4.
   3. **Are some races harmless?** Two warps that store the same value to one
      word leave it the same in either order, as when marking visited nodes in
      a graph search. An exempt `wamo.or` (§2) takes one address for the whole
      path, so its threads cannot each mark another node. Exempting equal
      stores would make validity depend on the values stored.

   **A possible solution: `--allow-races`** (maintainer, 2026-12-22; not
   adopted). An option of the model, in the spirit of `unsafe` in Rust and C#:
   races are allowed, and the user answers for the kernel being deterministic.
   The model still runs it in random orders of the warps, as a sanity check.
   It would allow work queues and ticket locks, which balance irregular work
   between warps, and equal stores. The agent's analysis found these issues:
   - **A sample replaces a proof.** One race-free run stands for every
     interleaving (§5.2). With races, other orders can only find a
     counterexample, and may miss a defect that needs a rare order.
   - **The value of a racing load is not specified.**
     [`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §3 gives a load of another
     warp's store a value only in a race-free kernel. A rule for the rest
     would bind the RTL too, for example in when a store becomes visible.
   - **"Deterministic" needs a definition.** G2 compares the whole state
     bitwise. With a work queue, which warp takes which item varies, and so do
     registers and memory, even when the kernel's output does not. Comparing
     the output alone would make G2 weaker.
   - **Other verdicts may vary with the order:** reading an unwritten word, a
     deadlock, `timeout`.
   - **It covers the whole kernel.** `unsafe` marks a block of the source; the
     option would also hide every race that is not intended, and validity would
     depend on how the kernel is run.
   - **Broken splits** (§3.1) are a separate choice: allowing them makes the
     numbering of the `sig`s depend on the interleaving.
   - **The model:** not checking is a small change, but there is no command
     line yet to give the option on. Reports after the first race would not be
     exact as the checker stands: it forgets the accesses before a write,
     which is sound only while no race has happened.

   Alternatives, none adopted either: an option to continue past races that
   still ends the run as `illegal` (question 2), for debugging; or races
   declared in the kernel itself, for named instructions or ranges of memory,
   with everything else still checked. The agent advises keeping races illegal
   until a kernel needs one that a static division of work with `sig` and
   `wait` serves badly, and then preferring the declaration to the option.

There is no barrier over warps in the hardware (maintainer): warps and
threads are too different in the RTL to share `bsync`'s mechanism, and a
second mechanism beside it and the signals is not worth its cost. A kernel
builds one from signals: each of *W* warps executes `sig s`, adds *W* to its
target, and executes `wait s`.

There are no floating-point atomic operations (maintainer): none is
order-independent, so §2 could not exempt them, and they would cost the RTL
a floating-point unit at the scratchpad.
