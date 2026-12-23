# Golden Model Contract

**Status: authoritative for everything under `golden/`.** Written 2026-11-04;
amended 2026-11-06, 2026-11-07, 2026-11-16, 2026-11-17, 2026-11-26, 2026-12-05, 2026-12-09, 2026-12-14, 2026-12-16, 2026-12-18, 2026-12-19, 2026-12-21 and 2026-12-23 for the redesign. History is in
git.

This file says what the golden model *is*, what it must guarantee, and what it is
allowed to assume. The previous variant's design documents, now only in git
history, describe a machine this one replaces; nothing in them is assumed.

**This file is closed.** It states everything the model may assume. Anything not
written here is *TBD* — not "implied by the RTL". An absent rule is a
question to raise, not a gap to fill in from `../src`.

If this file and the **model's own code** disagree, **report it to the
maintainer** and change neither side until they decide which one is wrong. The
one exception is code that does not yet implement something this file or
[`spec/`](spec/) requires: that is unfinished work, not a disagreement. Code that
settles something this file or `spec/` leaves open or TBD *is* a disagreement,
and must be reported, even when the choice looks harmless. The RTL is not part
of that loop. While working under `golden/` the RTL is
**read-only**, and a difference between the model and the RTL is a *finding to
report*, never something to reconcile by editing either side from here.

---

## 1. What the model is

An executable, **functional** reference model of the Dolunay SIMT/ITS machine.
Not cycle-accurate; it does not model microarchitecture. Three jobs, in priority
order:

| # | Job | What "correct" means |
|---|-----|----------------------|
| G1 | Verify the kernels | A kernel is valid: it does nothing illegal, and it produces its intended output (below). |
| G2 | Verify the machine | The RTL executes what the spec says. Checked by running a kernel on both and comparing their observations (§4). |
| G3 | Profile the kernels | A dynamic instruction histogram and a memory-access trace good enough to answer "is extension X worth implementing?". |

How it is built: the model executes the spec literally, one step of the active
path at a time. It is a program of its own, written in Rust; the code is
described in [`AGENTS.md`](AGENTS.md) §6.

### Determinism and correctness

The spec is **deterministic**: every behaviour is specified, TBD or illegal,
and none is left to the implementation's choice. Within a warp, the spec fixes
which path executes next. Between warps it does not fix the order of their
instructions, but a race between warps is illegal (`spec/RACES.md`), and
every order gives a race-free kernel the same result. So a valid kernel and
its initial state determine one result, and an implementation is **correct**
when it produces it.

No order within one lockstep instruction is observable: its threads either all
load or all store, stores to overlapping bytes are **illegal**, and the
instruction is atomic to every observer outside the warp (§2).

A kernel's **output** is defined by its **output descriptor**: the memory
regions that hold its result, with integers compared bitwise, floats within a
stated tolerance, and fields that count only when a condition on other fields
holds. How the run ends (§4 `termination`) is always part of the output.

### Guarantees the model must satisfy

1. **Reproducibility.** Same program and same initial state ⇒ byte-identical
   observation. Nothing
   observable may depend on wall-clock time, host-thread scheduling, hash-set
   ordering, or file enumeration order.
2. **Termination is classified, never rescued.** A run ends as `all-wdone`, when
   every warp has executed `wdone`; `timeout`, when every warp that has not
   executed `wdone` has run out of its own instruction budget
   (`spec/RACES.md` §5.4); or `illegal`, when the model detects an act the
   spec makes *illegal* (`spec/README.md`), such as `wdone` from a path that
   does not hold the whole warp. A deadlock is an illegal act like any other:
   an instruction that would leave some warp unable ever to execute again is
   illegal — a `bsync` that blocks with no path paused, the wait or `wdone`
   after which a waited-for transfer can never be issued, or the wait or
   `wdone` after which every warp left is waiting (`spec/RACES.md` §5.3). The
   model finds these exactly.
   An instruction that is illegal on any thread of the active path has no
   effect: the observation shows the state from before it.
   Non-termination in general is undecidable, so `timeout` is a report, not a
   verdict. A warp that provably never ends is illegal (`spec/RACES.md`
   §6.2). `illegal` wins over `timeout`. The model never rescues a kernel that does not terminate. A
   kernel whose paths hand off through `yield` must complete; it would
   deadlock only under a model that does not honour `yield`, so such kernels
   test the model's scheduling.
3. **The observation is the interface.** Model and RTL are compared only through
   the format in §4.

---

## 2. The machine being modelled

**We are modelling the next variant, not the one in `../src`.** The RTL in this
repository implements the *previous* variant. **Nothing in it is part of this
contract unless this file says so** — not its modules, parameters, memory map,
instruction behaviour, start-up sequence, or termination mechanism.

Reading it is allowed, and sometimes unavoidable: it is how you learn how a
kernel binary is built and what the software expects of the machine. But reading
it does not make anything in it a requirement. If you want to rely on an RTL
detail, stop and ask for that detail to be written into this file *first*.

### Decided (stated direction)

- **Execution.** Each thread has its own PC and architectural state. The threads
  of a warp execute in **lockstep until they diverge**; a set of threads in
  lockstep is a **path**, and the schedule runs paths, not threads. A
  path splits after an instruction whose threads' next PCs differ, and a
  thread's next PC never depends on another thread's PC or registers.
  Lockstep is a semantic rule, not a requirement for SIMD execution.
- **Scheduling.** Paths of a warp switch **cooperatively**, only at points
  explicit in the code, in an order the spec fixes: after a split, the new path
  holding the leader of the path that split — its thread with the lowest ID —
  continues; `yield`, and a `bsync` that blocks, pass control to the front of a
  queue that holds the paused paths in the order they were paused
  (`spec/EXECUTION-MODEL.md` §1–§2). `yield` guarantees that before the
  yielding path executes its next instruction, every other thread of its warp
  that can execute — not waiting at a barrier — executes at least one
  instruction. Warps run in any interleaving (`spec/RACES.md` §1). The model
  executes one interleaving of its own choosing, fixed so that its
  observation is reproducible (§1, guarantee 1).
- **Finishing.** Only the whole warp finishes: `wdone` is legal only when the
  active path holds every thread of the warp.
- **Instructions are atomic.** To any observer outside the warp — another
  warp, or a transfer — each instruction of the warp program order has
  been executed either by every thread of the path that executes it or by none.
  An implementation may spread an instruction over several cycles if no such
  observer can tell.
- **Store conflicts are illegal.** Two threads of one lockstep instruction
  storing to overlapping bytes is illegal, whatever the values; the model
  reports it as the `illegal` termination.
- **Memory.** A redesigned memory hierarchy around a **scratchpad + DMA**
  (`spec/MEMORY.md`). The previous variant's region decode, per-thread TLS port,
  leader selection and replay are **not** assumed to survive. **The model owns every shared
  resource**: every thread reaches shared memory through the model. There is
  **no memory-mapped I/O**: every mapped address is memory, and no access has a
  side effect beyond reading or writing it.
- **No races between warps.** Two accesses from different warps to a
  common word, one of them a write, must be ordered by happens-before,
  whose only edges between warps are DMA handles and signals
  (`spec/RACES.md` §3). A race is illegal. A transfer's
  accesses count as another warp's here, even for the warp that issued it.
  Within a warp, a load returns
  the latest store before it in the warp program order, so no
  communication needs a fence. `fence` does nothing (`spec/ISA.md` §2).
- **Geometry.** A warp has 32 threads. How many warps a machine has is open.
- **Barriers.** A barrier is a pair of words in memory with a fixed format, and `binit`
  and `bsync` work on it (`spec/BARRIERS.md`). A blocked thread needs no state
  outside memory.
- **Synchronisation.** No A extension and no Zalrsc. Within a warp, custom
  instructions pass data between the threads of the active path; between warps,
  warp-level atomics execute once for the active path, under encodings of
  their own (`spec/ATOMICS.md`). Between warps, a warp waits for another through DMA
  handles and signals (`spec/RACES.md` §3). There is no barrier over warps in
  the hardware; a kernel builds one from signals.
- **Floating point.** RV32F as the RISC-V specification defines it, subnormals
  included, with static rounding only: `frm` is a read-only CSR that reads as
  zero, `fcsr`'s `frm` field reads as zero and writing a nonzero value to it
  is illegal, `fflags` is per-thread state, and so `rm = 111` selects RNE. No
  D extension.
- **Initial state.** Each thread starts at the initial PC, which is TBD until
  the memory map is. Reading a register
  (`x1`–`x31`, `f0`–`f31`) or `fflags` before the thread has written it is
  illegal. An instruction that can raise a floating-point exception flag reads
  `fflags`, because it accrues the flag into it.
- **No traps.** Where RISC-V would trap, the act is illegal instead: an
  instruction word that decodes to no instruction; a reserved rounding mode; a
  load or store that is misaligned, to an unmapped address, or a store to
  memory that cannot be written; a jump or taken branch to a misaligned target;
  an access to a CSR that does not exist, or a write to a read-only one.
- **Specification.** The ratified RISC-V specifications plus Dolunay's
  specification documents in [`spec/`](spec/) — custom instructions, custom
  CSRs, exemptions from the standard, and the execution model.
  `spec/ISA.md`, `spec/EXECUTION-MODEL.md`, `spec/ATOMICS.md`,
  `spec/BARRIERS.md`, `spec/MEMORY.md` and `spec/RACES.md` are approved, with
  TBD sections.
  A custom instruction or CSR they do not specify is a labelled placeholder in
  the code.
- **Repository.** The model lives here; the ISA specification is shared with the
  RTL, so the two cannot drift silently.

### Open — do not assume, do not paper over

| Question | Why it matters | Where it lands |
|---|---|---|
| Warps per machine | How many warps exist; every kernel's indices | defined in one place; no other code assumes its value |
| Synchronisation details: the instructions within a warp, and whether they may read threads outside the active path | What kernels can express | `spec/` |
| Output descriptor: format, tolerance metric for floats (ULP, absolute, relative), NaN and signed zero | What "same output" means | the kernel corpus |
| DMA: strided and two-dimensional transfers, and the layout of a handle | What kernels can move between the memories; how a warp computes another's handle | `spec/MEMORY.md` §6 |
| Signals: how many IDs and the width of a count (provisionally 32 and 16 bits), and whether a count wraps | What kernels can express | `spec/RACES.md` §6.1 |
| How the timing CSRs (`cycle`, `time`, `instret`, the HPM counters) work in this variant | What kernels can measure on the machine | `spec/` |
| The memory map, the size of main memory, and the initial PC | Where code and data live, and how much fits; where every thread starts | `spec/` |

**Rule:** every open item becomes a *named knob with a declared default*, plus a
test proving the rest of the model does not depend on it. Resolve, don't
interleave.

---

## 3. Inputs and authority order

The model may read anything in the repository. Only these are authoritative:

| Rank | Source | Gives | Status |
|---|---|---|---|
| 1 | `CONTRACT.md` | what we are building, and what is decided | **authoritative** |
| 2 | RISC-V ratified specifications + [`spec/`](spec/) | the ISA: encodings and per-instruction behaviour | **authoritative** |
| 3 | `../ss/`, `../asm-kernels/` | the previous variant's software contract and workloads, to be rewritten | **corpus, not truth** |
| 4 | anything generated from rank 2 (none yet) | derived data | **derived — regenerate, never edit** |
| 5 | `../control_unit/control_unit.csv` | the RTL's decoder input, and the source of **the model's decode patterns** | **only the decode patterns count; every other column is evidence only** |
| 6 | `../src/`, `../tb/`, `../sim/` | how the previous variant was built and driven | **read-only; confers no requirements** |

Notes that save time:

- Every encoding in the model cites the RISC-V specification or the
  [`spec/`](spec/) section it comes from. Never hand-write an opcode, funct3, or
  CSR number without that citation. A decode pattern read from the CSV cites
  the CSV.
- The model's decoder is `model/src/control_unit.rs`, maintained by hand.
  Being in the CSV does not make a pattern correct. The model and the RTL share it, so G2
  cannot catch a wrong one. A pattern that disagrees with the RISC-V specification or `spec/` is a
  finding ([`FINDINGS.md`](FINDINGS.md)).
- When a word matches more than one pattern, the pattern with the most fixed
  bits wins; two overlapping patterns with equally many fixed bits are an error
  in the CSV.
- The CSV's rows for custom instructions are the previous variant's encodings.
  Until `spec/` specifies an instruction, its row is a placeholder, and the
  model labels it as one.
- The CSV's generator is `../control_unit/generate.py` (single file);
  `../control_unit/cugen/` is empty, and the `csv_parser.py` / `model.py` /
  `sv_emitter.py` names quoted in the previous design documents do not exist. A
  row whose name starts with `'` is commented out; a row starting with `~`
  declares enum values but emits no decode case.
- `../ss/` is **stale against the previous RTL** (it says 4 warps × 8 threads;
  `../src/params_pkg.sv` says 8 × 8). Use it as a workload corpus, not as a
  source of parameters.
- When rank 1–4 and rank 5–6 disagree, the higher rank wins, and the
  disagreement is a **finding to report** (record it in
  [`FINDINGS.md`](FINDINGS.md)): the RTL has a delta to absorb, and absorbing it
  is not `golden/` work. Never resolve a disagreement by editing `../src`,
  `../tb/`, `../ss/`, `../asm-kernels/` or the CSV.

---

## 4. The model/RTL interface: the observation

This is the only contract between the two implementations, so it is worth
freezing early and versioning. **v0 draft; expected to be revised.** What must
not change are its invariants:

- deterministic ordering (sort every collection; never emit hash order),
- no timestamps, no absolute paths, no host-dependent values,
- canonical hex, little-endian byte order for memory dumps,
- every field named, so a diff is meaningful without a decoder.

### Observation

```
# dolunay-observation v0
geometry      <warps>x<threads>
termination   all-wdone | timeout | illegal
illegal       warp=<w> threads=0x<mask> pc=0x<hex> [thread=<t>] rule=<name>
with          warp=<w> threads=0x<mask> pc=0x<hex> word=0x<addr> | signal=<s>
signal <s> count=0x<hex>
thread <w>.<t> pc=0x<hex> [fflags=0x<hex>] [x<n>=0x<hex> ...] [f<n>=0x<hex> ...]
spad          0x<addr> : <16 bytes>
```

A line is words separated by spaces, however many, and its first word says what
the line is. `0x` is followed by lowercase hex without leading zeros; IDs and
register numbers are decimal. There is one `signal` line per signal and one
`thread` line per thread, in order of ID.

What was never written has no value, and none is shown. A `thread` line leaves
out `fflags` and every register the thread has not written. A `spad` line has
16 bytes, two hex digits each, or `--` for one never written; a line of nothing
but `--` is left out.

The paths of a warp need no line: after `all-wdone`, each warp is one path.

The `illegal` line appears only with `termination illegal`. A deadlock is
reported on it like any other illegal act, at the instruction that completes
it; the `thread` lines give each thread's PC, which shows where the other
warps wait. `fflags` is
per-thread state. Barrier state is in memory, so the `spad` lines show it
(`spec/BARRIERS.md`).

`threads` is every thread of the active path that executed the illegal
instruction, and `pc` its PC. `rule` is the model's name for the rule broken,
such as `store-conflict`. `thread` is the first offender: the lowest-ID
thread that breaks a rule by its own registers, its own ID or the memory it
accesses, and the line gives the rule that thread broke. For a store conflict,
it is the lowest-ID thread whose store overlaps the store of a thread with a
lower ID. `thread` is absent when no single thread is at fault: the instruction
is illegal whichever thread executes it, its operands differ between threads
where they must be the same, or the act is the path's as a whole.

When an instruction breaks more than one rule, the `illegal` line reports one
of them, and `thread`, if present, is the first offender of that rule. Which
rule is reported is not specified.

A `with` line names an earlier instruction that the illegal one breaks a rule
together with. It appears only for the two rules between warps
(`spec/RACES.md` §4), directly after the `illegal` line, which names the
instruction the model refused. Neither line says which warp is wrong.

For a **race** there is one `with` line. `word` is the address of the lowest
word on which the access of `thread` races, or the path's access if `thread` is
absent. The line names the latest access in the run to that word that races
with it. Its `threads` are the threads whose access touches the word.

For a **broken split** of signal `signal` there are two `with` lines, and
`threads` is every thread of the active path that executed the instruction. If
a `sig` is refused, they name the lowest-numbered of the first *t* `sig`s that
does not happen before it, then the `wait` that made the split: the one with
the largest target *t* below the refused `sig`'s number, and among equals the
lowest-ID warp's latest. If a `wait` is refused, they name the two `sig`s: the
lowest-numbered later one that breaks the rule, preceded by the lowest-numbered
of the first *t* that does not happen before it.

How an observation is compared depends on what it is compared with:

- **The model against the RTL (G2):** the whole architectural state must match
  **bitwise** — every line above, floats included. What the model shows no value
  for is not compared.
- **A run against the kernel's intended output (G1):** only the kernel's
  **output** is compared — `termination`, and the regions its output descriptor
  names, under the descriptor's rules. Lines the descriptor does not cover are
  diagnostics.

Memory dumps are ranges, not whole spaces. Per-thread regions, if the new
variant keeps any, are dumped per thread in thread order.

The RTL side must be able to emit the observation. Until it can, G2 is untested —
say so rather than implying agreement. Making that happen is not `golden/` work;
it is a request to the RTL owner.

---

## 5. Environment

What the work needs, independent of any machine. **Nothing here is a claim about the
machine you are on.** Paths, versions and "it works here" notes are machine-local,
change without notice, and must not be recorded in this repository — keep them
outside the checkout, like build outputs. Report the actual output of the checks
below when it matters. How to set a machine up is in `../ENVIRONMENT.md`; this
table only states what the model's work depends on.

| Need | For | Check |
|---|---|---|
| Python 3 | generators, small helpers | `python3 --version` |
| Rust, at least the version `rust-version` in `model/Cargo.toml` names | the model | `rustc --version` |
| A C compiler | the Berkeley SoftFloat the model links | `cc --version` |
| RISC-V bare-metal GCC | building kernels | `riscv32-unknown-elf-gcc --version` |
| Icarus Verilog **or** Verilator | the RTL side of G2, once an RTL exists to test | `iverilog -V` / `verilator --version` |

`../tb/tb_pipeline.sv` instantiates the full core and reads `irom.mem`, so it is a
starting point for the RTL side; whether it elaborates under Icarus is unverified.

### The toolchain name is fixed; the toolchain is not

The build scripts call `riscv32-unknown-elf-gcc` and `riscv32-unknown-elf-objcopy`,
because that name describes the target: 32-bit, bare metal. Installations rarely use
it — Fedora ships `riscv64-linux-gnu-*`, Debian/Ubuntu `riscv64-unknown-elf-*`,
xPack `riscv-none-elf-*` — so **each machine provides the two names as shims**. The
`generate.sh` headers say what else a shim must do. A host without `hexdump` (Git
Bash on Windows has none) needs a stand-in for the scripts' last step as well.

The previous variant's `-march` strings use `zicond` and `zalrsc`, so an old GCC
rejects them — GCC 14.2 already rejects `zalrsc` (`FINDINGS.md` F6); check the
compiler before concluding that a shim is wrong. The next variant's carry
neither `a` nor `zalrsc`.

Rules that follow:

- **Do not invent commands.** If a tool is absent, say it is absent and stop.
  A fabricated `cargo test` transcript is worse than no build.
- **§5 lists what the work needs, not what is installed.** Run the check and
  quote its output before claiming a tool is present.
- Keep build outputs **off** any OneDrive or space-containing path (spaces and
  sync daemons break GNU Make), and never commit them. Today the build writes
  to gitignored directories under `model/`, which is only safe while the
  checkout itself is not on such a path.
- The model is built with `cargo`, with at least the Rust version
  `model/Cargo.toml` names (`rust-version`).
- **Floating point is Berkeley SoftFloat**, pinned by commit as the git
  submodule `model/berkeley-softfloat-3` and built with its RISC-V
  specialization, which gives the canonical NaN the RISC-V specification
  requires. It is fetched (`git submodule update --init`), never copied into
  the repository.
- **One kernel builder.** Two RISC-V toolchains make two different images of one
  kernel, and so different observations. Do not add a second one (for example in
  WSL) without the maintainer's approval.

---

## 6. Vocabulary

Use these words with these meanings, and do not resurrect retired ones:

| Term | Meaning |
|---|---|
| **thread** | One unit of architectural state: its own PC and registers. |
| **warp** | A set of threads, and the unit whose instructions interleave with other warps' (§2, Scheduling). |
| **path** | The threads of one warp that are in lockstep. Split where its threads' next PCs differ; combined only by `bsync`. |
| **leader** | A path's thread with the lowest ID. Not the previous variant's leader selection. |
| **step** | One instruction of the active path, executed on each of its threads. |
| **host thread** | An operating-system thread of the process running the model. Never just "thread". |
| **agent** | A warp, whose active path executes. Warps run in any interleaving; a transfer is not an agent: it takes no turns. |
| **signal** | A count named by an ID, which `sig` adds one to and `wait` waits on until it reaches a target (`spec/RACES.md` §3.1). |
| **TBD**, **illegal** | The spec's words for a gap, and for something software must not do ([`spec/README.md`](spec/README.md#terminology)). The spec leaves nothing *unspecified* (§1). |
| **output descriptor** | What a kernel declares as its output, and how each part is compared. |
| **scratchpad** | The new memory hierarchy's on-core storage; banked, DMA-fed. |
| **barrier** | A rendezvous object for the paths of a warp: a pair of words in memory, identified by its address (`spec/BARRIERS.md`). |
| **observation** | The dump in §4: the only thing exchanged between implementations. |
| ~~lane~~ | Retired for *thread*. |
| ~~leader selection~~ | Previous variant's per-path memory coalescing. Do not implement speculatively. |
| ~~TLS~~ | Previous variant's per-thread memory region. Do not implement speculatively. |

---

## 7. Changing this contract

The contract changes only on an explicit instruction from the maintainer — not by
inference, not because the RTL does it that way, and not because an
implementation would be easier if the contract said something else.

Propose a change by writing it out — what changes, what it costs, what it
forecloses — and wait for an answer. Do not pre-empt it in code. When a change is
approved, make it in the same commit as the code that relies on it.
