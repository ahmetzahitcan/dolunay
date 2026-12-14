# Races between warps

**Status: draft, not approved.** Nothing here is authoritative until the
maintainer approves it. It proposes changes to approved documents; §7 gives
their wording. *TBD* and *illegal* have the meanings in
[`README.md`](README.md#terminology).

Today the warps take turns in a fixed order, so a warp that stalls — waiting
for a transfer ([`MEMORY.md`](MEMORY.md), draft), or on a bank conflict —
stalls every warp ([`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §4.5). This
document lets the warps run in any interleaving instead, and keeps the spec
deterministic by making a **race** between warps illegal, with only
synchronisation that cannot itself race. §1–§4 are the rules; §5 is analysis;
§6 lists what is TBD; §7 gives the changes to approved documents.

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

Two accesses **conflict** when they touch a common byte, at least one of them
writes it, and either they come from different warps, or one of them is a
transfer's and the other is not that transfer's.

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
a register; how many IDs there are is TBD (§6). Each ID has a **count**: how
many `sig`s on it have taken effect. It starts at zero.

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

### 5.2 How the model checks it

The model still executes **one interleaving of its own choosing**, the
**reference run**: any order the model fixes, so its observation stays
reproducible (`../CONTRACT.md` §1, guarantee 1). Today it is the round robin
of `../model/src/machine.rs`; the spec does not name it, and by §5.1 the
choice changes nothing for a valid kernel. It checks §4 on that
run with **vector clocks**: a clock per warp and per transfer, and for each
byte of memory its last write and its reads since, as in FastTrack (Flanagan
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
the `wait`. The lag rule (§6.1.1) bounds how many joins the model must keep.

What the model reports is the two accesses: warp, PC and threads of each, and
the byte. That points at the cause, as the illegal acts of
[`BARRIERS.md`](BARRIERS.md) §6.3 do.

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
   already illegal at the wait ([`MEMORY.md`](MEMORY.md) §3.3), and a warp
   waiting on a warp that is stuck this way is stuck too; or
2. **a cycle** of waiting warps: each waits for one that is itself waiting.

Both are found by walking the edges from the warp that starts to wait, and
again from the warps waiting on a warp that executes `wdone`: at most one
step per warp. So the model reports the stuck warps **when they become
stuck**, exactly, even while other warps still run.

**A stuck warp ends the run** as `deadlock`, at once, even while other warps
can still execute (maintainer). The run can no longer end as `all-wdone`, so
continuing would only delay the report and move it away from its cause. The
same holds for a warp left with only blocked paths
([`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) §4.3), which today is reported
only once no thread can execute. Whether a warp is stuck is the same in every
interleaving (§5.1), so the termination class is too; §7 gives the wording
for `../CONTRACT.md`.

A warp waiting on a signal waits for no particular warp: any warp that can
still run may yet send the `sig`. So it adds no edge to the graph, and the
model can find it stuck only once no warp can run: when every warp that has
not executed `wdone` is waiting, for a transfer or a signal, or stuck. Then
the run ends as `deadlock`, and the report names each waiting warp with its
ID and target. If some warp has instead run out of its budget (§5.4), it
might still have sent the `sig`, so the run ends as `timeout`. Signals thus
give up the early report that handles give: a warp waiting for a `sig` no one
will send is reported only once the rest of the machine has stopped too.
Whether a target is ever reached is a property of the programs, the same in
every interleaving (§5.1).

What the walk cannot see is a warp that never issues the transfer because it
runs forever, for example spinning on `j .`. A warp that **provably** never
ends is illegal (maintainer), as a stuck warp is: which cases count as proof
is §6.2. Any other warp that runs forever ends as `timeout`.

### 5.4 Ending the run

A run ends as soon as the model finds an illegal act or a stuck warp, in
whichever warp it finds it first. Each warp has an **instruction budget of
its own**; a warp that exhausts it stops, and the others go on, so a warp
that runs forever cannot hide another warp's illegal act. The run ends as
`timeout` only once every warp that has not executed `wdone` has stopped. So
`illegal` — certain — always wins over `timeout` — possible (maintainer).
Between `illegal` and `deadlock` the model reports whichever it finds first:
a kernel with either is invalid, and the observation names the warp.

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
- `wait` reads two registers and compares the count with the target, modulo
  the count's range; the lag rule (§6.1.1) makes the comparison unambiguous.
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
   1. **How many IDs,** and the width of a count; how far a target may lie
      from its count before a wait becomes ambiguous (proposal: less than
      half the count's range, illegal otherwise).
   2. **Encodings.** `wait` reads two registers, so it needs an R-type
      format, which neither custom opcode has ([`MEMORY.md`](MEMORY.md) §4),
      or the ID and target packed in one register, as a DMA handle packs a
      warp ID and a count.
   3. **The observation:** counts are architectural state, which G2 compares
      bitwise; `../CONTRACT.md` §4 has no line for them.
   4. **Zero-length transfers as signals** ([`MEMORY.md`](MEMORY.md) §6.6):
      signals may make them unnecessary.
2. **Which warps provably never end** (§5.3): at least a control transfer to
   the instruction itself, such as `j .`.

There is no barrier over warps in the hardware (maintainer): warps and
threads are too different in the RTL to share `bsync`'s mechanism, and a
second mechanism beside it and the signals is not worth its cost. A kernel
builds one from signals: each of *W* warps executes `sig s`, adds *W* to its
target, and executes `wait s`.

There are no floating-point atomic operations (maintainer): none is
order-independent, so §2 could not exempt them, and they would cost the RTL
a floating-point unit at the scratchpad.

## 7. Changes to approved documents

What each approved document would say if this draft is approved. The
wording is a proposal like the rest.

### `../CONTRACT.md` §1, guarantee 2

Replace:

> `deadlock`, when no thread can execute, which is exact;

with:

> `deadlock`, as soon as some warp that has not executed `wdone` can never
> execute again — all its paths blocked, or waiting for a transfer that can
> never be issued (`spec/RACES.md` §5.3) — which is exact;

Replace:

> `timeout`, when an instruction budget runs out;

with:

> `timeout`, when every warp that has not executed `wdone` has run out of its
> own instruction budget (`spec/RACES.md` §5.4);

Replace:

> Non-termination in general is undecidable, so `timeout` is a report, not a
> verdict. The model may report a stronger class (such as a proven livelock)
> only with a proof from the run.

with:

> Non-termination in general is undecidable, so `timeout` is a report, not a
> verdict. A warp that provably never ends is illegal (`spec/RACES.md` §6.2).
> `illegal` wins over `timeout`.

and remove the row "A termination class for a provably stuck run" from §2,
Open.

### `../CONTRACT.md` §1, Determinism and correctness

Replace:

> Within a warp, the spec fixes which path executes next; between warps, the
> order in which their instructions take effect (§2, Scheduling). So a
> program and its initial state determine one execution, and an
> implementation is **correct** when it performs that execution.

with:

> Within a warp, the spec fixes which path executes next. Between warps it
> does not fix the order of their instructions, but a race between warps is
> illegal (`spec/RACES.md`), and every order gives a race-free kernel the same
> result. So a valid kernel and its initial state determine one result, and an
> implementation is **correct** when it produces it.

### `../CONTRACT.md` §2, Scheduling

Replace:

> Warps take turns in order of warp ID, one instruction each; a warp that has
> executed `wdone` is skipped (`spec/EXECUTION-MODEL.md` §3).

with:

> Warps run in any interleaving (`spec/RACES.md` §1). The model executes one
> interleaving of its own choosing, fixed so that its observation is
> reproducible (§1, guarantee 1).

### `../CONTRACT.md` §2, Memory is sequentially consistent

Replace the bullet with:

> - **No races between warps.** Two accesses from different warps to a
>   common byte, one of them a write, must be ordered by happens-before,
>   whose only edges between warps are DMA handles (`spec/RACES.md`). A race
>   is illegal. Within a warp, a load returns the latest store before it in
>   the warp program order, so no communication needs a fence. What `fence`
>   does is TBD until the rest of the memory model is.

### `../CONTRACT.md` §2, Scratchpad accesses are synchronisation

Remove the bullet: a plain access is not synchronisation between warps.

### `../CONTRACT.md` §6, Vocabulary

Replace the row of **agent** with:

> | **agent** | A warp, whose active path executes. Warps run in any
> | interleaving; a transfer is not an agent: it takes no turns. |

### `../EXECUTION-MODEL.md` §3

Replace its first two paragraphs with:

> **The warps run in any interleaving** ([`RACES.md`](RACES.md) §1). Each
> element of a warp's WPO is atomic to other warps. A warp that has executed
> `wdone` executes nothing more, and a waiting warp
> ([`MEMORY.md`](MEMORY.md) §3.3) nothing until its wait ends.
>
> **Within a warp, memory follows the WPO.** A load returns, for each byte,
> the value of the latest store to it before the load in the WPO, or the
> byte's initial value if there is none, so a load sees the latest earlier
> store of *any* thread of the warp. Between warps, two conflicting accesses
> must be ordered by happens-before ([`RACES.md`](RACES.md) §3–§4), so no
> communication between warps needs a fence either. What `fence` does is TBD
> until the rest of the memory model is.

### `../EXECUTION-MODEL.md` §4.5, Hardware

Replace its last sentence with:

> Warps run in any interleaving ([`RACES.md`](RACES.md)), so a stall of one
> warp need not stall the others.

### `../ATOMICS.md` §3, Which memory

Add:

> Between warps, two atomic accesses to the same word race unless they are
> ordered by happens-before, or both apply the same order-independent
> operation and discard the old value ([`RACES.md`](RACES.md) §2).

### `../ATOMICS.md` §5, item 1

Add at its end:

> None of them is a floating-point operation.
