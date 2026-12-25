# Agent rules for `golden/`

These rules apply to any agent doing work under `golden/`. The golden model is
the *reference*: its job is to say what the machine should do. An agent that
quietly widens it to fit whatever code it finds has destroyed the thing it was
built for.

**Before your first edit, read [`CONTRACT.md`](CONTRACT.md).** If it
contradicts `spec/` or the code, stop and report it.

**Do not make decisions.** The maintainer makes every one, and cannot audit
choices an agent made on the way. When something is not settled, ask (§5).

---

## 0. Documents in this directory

| File | What it is | Authority |
|---|---|---|
| [`AGENTS.md`](AGENTS.md) | these working rules | binding on agents |
| [`CONTRACT.md`](CONTRACT.md) | what the model is, guarantees, decided vs. open, inputs, observation format | **authoritative** |
| [`spec/`](spec/) | Dolunay's specification documents: the ISA, the execution model, atomic accesses, barriers and races between warps, approved with TBD sections | **authoritative** once approved; a draft is not |
| [`README.md`](README.md) | orientation, status, how to build and run, what to do next | informative |
| [`FINDINGS.md`](FINDINGS.md) | disagreements and defects found outside `golden/`, to be reported | informative; append to it |
| [`paper/`](paper/) | notes for a paper on the model, in Org | informative; a claim or number there says where it comes from |

The previous variant's design documents and the redesign's working papers are
in git history only. They are not inputs: nothing in them holds unless
`CONTRACT.md` says so.

Durable facts go in the file that owns them (table above); choices are the
maintainer's (§5); machine-local facts stay out of the repository
(`CONTRACT.md` §5). The one exception is **`HANDOFF.md`**, written only when
the maintainer asks for one at the end of a session: it says where the work
stands and what comes next, and points into the files above rather than
restating them. If you find one, read it after `CONTRACT.md`, and delete it once
its content has been acted on or moved into its owning file.

## 1. Authority, in order

1. `CONTRACT.md`
2. the ratified RISC-V specifications plus [`spec/`](spec/) — the ISA
3. `../ss/`, `../asm-kernels/` — the software contract and the workloads of the
   previous variant, to be rewritten (maintainer, 2026-11-14): a corpus, not a
   source of requirements for the next variant
4. anything generated from rank 2 — derived; regenerate it, never edit it
5. `../control_unit/control_unit.csv` — the RTL's decoder input; the model's
   decoder started from its decode columns (`CONTRACT.md` §3), and every other
   column **confers no requirements**
6. `../src/`, `../tb/`, `../sim/` — the previous variant's RTL; **confers no
   requirements**

The RTL is *not* a specification, and **nothing in it becomes part of the
contract unless `CONTRACT.md` says so** — not its parameters, memory map,
instruction behaviour, start-up, or termination. Reading it is allowed where it
is unavoidable (building the software, understanding a program image), but what
you learn there is not a requirement until it is written into the contract.

## 2. The four ways this work goes wrong

- **Anchoring on the previous variant.** The RTL and the previous variant's
  documents describe a machine we are replacing. Copying them produces a
  gold-plated model of the wrong machine.
- **Inventing the machine.** Guessing geometry, encodings, or the observation
  format produces something self-consistent and useless. Each has an
  authoritative source above, or is an open question (`CONTRACT.md` §2) you must
  not silently answer.
- **Answering an open question yourself.** A default, a placeholder rule or "the
  smallest choice" is still a choice. If code or text would settle something the
  contract or `spec/` leaves open or TBD, stop and report it (§5), even when the
  choice looks harmless.
- **Reconciling with the RTL.** Adopting an RTL behaviour because it is already
  there. The reference then stops being a reference.

## 3. Outside `golden/`

- One task may change the model and the rest of the repository.
- An RTL bug, a stale `../ss/`, or a CSV row that disagrees with `spec/` is
  fixed there, not in the model. What is not fixed at once is a finding for
  [`FINDINGS.md`](FINDINGS.md).
- After editing `../control_unit/`, regenerate the RTL's outputs.
- Changing `spec/` is a specification change: ask the maintainer first (§5).

## 4. Variant discipline

The next variant is in flux. Memory is being redesigned around scratchpad + DMA;
the number of warps is undecided. Therefore:

- **Every variant-dependent behaviour goes behind a named interface or policy**,
  with a test showing the rest of the model does not depend on it. Its default
  is a choice like any other: propose it, and use it once the maintainer has
  approved it (§5). No "temporarily inline".
- **Geometry is defined in one place.** Warps × threads is read from that one
  place; no other code assumes its value.
- **No uncited encodings.** Every opcode, funct field and CSR number cites the
  RISC-V specification or the `spec/` section it comes from. Until `spec/`
  specifies a custom instruction, any in the code is a placeholder labelled as
  such.
- Do not implement leader selection or TLS speculatively. They may not exist in
  the next variant. Paths *do* exist, and `bsync` is specified in
  `spec/BARRIERS.md`.

## 5. Ask; do not decide

Only the maintainer decides, and there is no decision log: a choice an agent
makes is a choice the maintainer has to find and audit. When you find something
the contract or `spec/` does not settle, a contradiction between them, or a
disagreement between them and the model's code (`CONTRACT.md`, introduction):

1. **Stop and ask the maintainer**: what is unsettled, the options, what each
   costs and forecloses, and your recommendation if you have one.
2. **Do not implement an answer** in the meantime, not even as a default.
   Unfinished work — code that does not yet implement a settled rule — is the
   only thing that needs no question.
3. **When the maintainer answers, do what was asked and no more.** If the answer
   changes `CONTRACT.md` or `spec/`, show the maintainer the wording before
   writing it. Do not record the answer anywhere else.
4. **Never commit without asking the maintainer.** Approval is per commit.

## 6. Current state of the code

- `model/` is a Rust package, `dolunay`: a library crate, `src/lib.rs`,
  linked against Berkeley SoftFloat through `c/softfloat_shim.c`, and a command
  that uses it, `src/main.rs`. Its code:
  - `src/control_unit.rs`: the enum `Instruction`, one variant per CSV row with
    its operands, and `decode`, maintained by hand (`CONTRACT.md` §3).
  - `src/float.rs` and `src/int_utils.rs`: instruction semantics as pure
    functions; `src/softfloat.rs`: the calls into SoftFloat.
  - `src/thread.rs`, `src/path.rs`, `src/warp.rs`: a thread's registers and
    flags, each `None` until the thread writes it, since reading one before
    that is illegal; a path, the threads that execute in lockstep at one PC; and a warp,
    which steps its active path one instruction at a time. Branches and `jalr`
    split the active path by next PC; the others wait as paused paths. A step
    is `Warp::eval`, which computes a `Step` (every thread's `Effect`s, its
    accesses to memory, the stores, and the next PCs) without changing anything, then `Warp::commit`,
    which applies it; so an illegal instruction changes nothing
    (`CONTRACT.md` §1, guarantee 2). `lw`, `flw`, `sw`, `fsw` and the subword loads and stores
    are in, with two threads storing to overlapping bytes illegal. The CSR
    instructions (`Thread::eval_csr`), `yield` and `wdone` are in, and so
    are `binit` and `bsync`: a `bsync` blocks the active path or combines
    it with the paths blocked on its barrier, and a blocked path waits
    after the `bsync` that blocked it. The timing CSRs are `todo!()`,
    because the spec leaves them TBD; `fence` does nothing. The warp-level
    atomics (`wamo.<op>`) and `xrank` are in: an atomic is one access for the
    active path, listing every thread's ID. `sig` and `wait` are in: each executes
    once for the active path, and a `wait` below its target leaves the warp
    waiting after it (`Warp::is_waiting`). `dma.get` and `dma.put` are in: each
    executes once for the active path, copies its whole block at once and writes
    the transfer's handle to `rd` of every thread. After a split, the part
    holding the path's leader (its thread with the lowest ID) stays active,
    and the others join the queue of paused paths
    (`spec/EXECUTION-MODEL.md` §2).
  - `src/address_space.rs`: a 4 KiB ROM at address 0, fetched from and
    loaded, which holds the program's image; the scratchpad, whose base and size
    `src/geometry.rs` defines, loaded and stored, each byte
    unwritten until a store writes it, reading an unwritten byte and
    fetching from it illegal, as is reading or fetching past the image's end
    (`spec/MEMORY.md` §1–§2). Every other address
    is unmapped. It records which pairs hold a barrier, and whose, to
    detect the illegal acts of `spec/BARRIERS.md` §2; `read` sees barrier
    words, as an observer outside the machine does, and `load` does not.
  - `src/main_memory.rs`: `MainMemory`, the words of main memory that have a
    value: the run's input (`spec/MEMORY.md` §2), and what a `dma.put` wrote.
  - `src/transfers.rs`: `Transfers`, how many transfers each warp has issued,
    which gives the next one its handle (`spec/MEMORY.md` §3.2); and
    `check_blocks`, the rules on a transfer's addresses and length (§3.1).
  - `src/signals.rs`: `Signals`, the count of each signal ID, which `sig`
    adds one to and `wait` compares with its target (`spec/RACES.md` §3.1). A
    count does not wrap; the file's header says what changes if it must.
  - `src/machine.rs`: a `Machine` owns the warps, the address space, main memory, the
    signals, the counts of transfers and each warp's instruction budget, which
    the caller must give: there is no
    default. `Machine::run` gives turns to the warps a `Schedule` picks, among
    those that have not executed `wdone`, do not wait and have not run out of
    budget, until the run ends. A `wait` or `wdone` after which every warp
    left would wait is refused as a deadlock (`Machine::deadlocks`,
    `spec/RACES.md` §5.3). `run` returns an `Outcome` (`AllWdone`, `Timeout` or `Illegal`)
    with an `Inspector` of the final state.
  - `src/races.rs`: `RaceChecker`, which watches a run for races between warps
    and broken splits of signals, with vector clocks (`spec/RACES.md` §5.2). `Machine::turn` calls `check`
    after a step is evaluated and `record` before it commits. It is not part
    of the machine's state, so `Machine` has no `==`: tests compare states
    with `Machine::assert_same_state`, which leaves it out. It covers
    loads, stores, atomic accesses, `binit` and `bsync`, and the order that
    `sig` and `wait` give them, and the split rule (`spec/RACES.md` §3.1). It
    does not cover transfers yet: the file's header says what it does with
    their accesses.
  - `src/schedule.rs`: the `Schedule` trait, which picks the warp that takes
    the next turn, and `RoundRobin`, the reference run's: turns in order of
    ID.
  - `src/inspector.rs`: read-only views of a machine, which take it by value
    so it cannot step while inspected, and iterate in ID order.
  - `src/observation.rs`: `observe`, which executes a machine in the reference
    run and gives the observation as JSON (`CONTRACT.md` §4). A rule's name in
    it is that of its variant in `src/illegal.rs`, so renaming a variant changes
    the observation.
  - `src/main.rs`: the command `dolunay IMAGE BUDGET [INPUT] [--instructions]`,
    which prints the observation of a flat binary. `tests/command.rs` checks its
    exit status, and that INPUT reaches main memory.
  - `src/illegal.rs`: the illegal acts the model detects, which end a run as
    `illegal`, and `Violation`, one of them with its first offender, the
    culprit (`CONTRACT.md` §4). `Illegal::may_carry_culprit` and
    `must_carry_culprit` say which acts can and which must name a thread, and
    building a `Violation` asserts both. The acts that depend on the
    instruction word alone are checked once for a path, before any thread
    evaluates, by `check_instruction` in `src/thread.rs`; evaluating a thread
    never returns them. When an instruction is illegal in several ways, the
    tests do not fix which one is reported.
  - `src/naive_races.rs`, for tests only: a second opinion on races and broken
    splits, and on how they are reported, from the whole history of a run. It
    shares no code with `src/races.rs`; keep it so.
  - `src/random_tests.rs`, for tests only: random kernels, each run in several
    interleavings, which must agree as `spec/RACES.md` §5.2 says. A failure
    prints the seed, the order and the kernel. `src/naive_races.rs` checks
    every run. For a long run:
    `RANDOM_SEED=0 RANDOM_COUNT=40000 cargo test --release --lib -- --ignored --nocapture random_kernels`.
  - `src/random.rs`, for tests only: the random numbers of the random kernels,
    and why the generator is our own. A seed must keep its meaning, so a change
    there changes every kernel.
  - `src/test_code.rs`, for tests only: the instruction words that tests write
    programs with.
  - `src/geometry.rs`: the one place geometry is defined (§4): threads per
    warp (32, `CONTRACT.md` §2); warps per machine, the initial PC, the
    number of signal IDs, the width of a signal's count, the bits that a
    handle has for the warp's ID (`HANDLE_WARP_ID_BITS`), the scratchpad's
    base and size (`SCRATCHPAD_BASE`, `SCRATCHPAD_SIZE`), and main memory's
    size (`MAIN_MEMORY_SIZE`), at placeholder values.

  The previous designs' code is in git history (the Zig one up to the commit
  that replaced it, the Renode-hosted one under the tag `archive/renode`); do
  not restore it.
- `python/golden.py` runs the command from Python and returns the observation
  parsed. It builds the model first, so it never runs an old one.
- The custom instructions are `yield`, `wdone`, `binit`, `bsync`, `sig`,
  `wait` and the `wamo.<op>` atomics (`spec/ISA.md` §4), all specified
  (`spec/BARRIERS.md`, `spec/RACES.md` §3.1, `spec/ATOMICS.md` §1.1); all
  are implemented. The CSV has no rows for the
  atomics, `sig` or `wait` (`FINDINGS.md` F10). Of the DMA instructions
  (`spec/MEMORY.md` §3–§4), `dma.get` and `dma.put` are implemented, and
  `dma.wait` is not yet: its word decodes to nothing.
- Warps run in any interleaving (`spec/RACES.md`). `RoundRobin`
  is the model's own choice of interleaving, which the spec
  allows (`spec/RACES.md` §5.2). Not implemented yet:
  the deadlocks of waits for transfers (`CONTRACT.md` §1, guarantee 2), which
  arrive with `dma.wait`; races with transfers (`spec/RACES.md` §4); and
  running other interleavings as a
  sanity check (`spec/RACES.md` §5.2).
- How to build is in [`README.md`](README.md#building-and-running). The tests
  check that SoftFloat is linked with its RISC-V specialization and keeps its
  state per host thread, the F semantics, the decoder on hand-encoded words, a
  thread's registers and flags, the CSRs, warp runs including `lw`/`sw`,
  store conflicts, `yield`, `wdone`, atomics, barriers and transfers, running a
  machine to each
  `Outcome` and under several schedules, races between warps, the
  inspectors, the observation, and the command's exit status; the ones in
  `python/`, that Python gets the observation. Say how many tests
  ran and passed; do not claim a run you did not see.

## 7. Building and running — the traps

- Run `cargo test` from `model/`, with at least the Rust version that
  `rust-version` in `model/Cargo.toml` names. It moves only on purpose, with
  the code updated in the same commit.
- Run `python3 -m unittest` from `python/`: it finds the tests only there.
- SoftFloat is the git submodule `model/berkeley-softfloat-3`. After cloning,
  run `git submodule update --init`; `model/build.rs` stops with that
  instruction when the submodule is missing. Building it needs a C compiler.
- SoftFloat's file list and flags come from its own
  `build/Linux-x86_64-GCC/Makefile`, read by `model/build.rs`; the
  specialization is `RISCV`, not that Makefile's `8086-SSE`. Do not copy the
  list into the repository.
- SoftFloat keeps its rounding mode and flags in globals, built
  `_Thread_local` by `model/build.rs`. `cargo test` runs tests on several host
  threads, which would otherwise see each other's flags;
  `softfloat::tests::state_is_per_host_thread` checks it.
- Rust reaches SoftFloat only through `c/softfloat_shim.c`: Rust cannot name a
  C `_Thread_local` variable, and SoftFloat's `int_fast32_t` is 64 bits wide on
  Linux but 32 on Windows. The shim takes fixed-width integers. To use another
  SoftFloat function, add it to the shim; do not declare SoftFloat's own
  functions in Rust.

## 8. Style

- **Rust**: the edition and `rust-version` in `model/Cargo.toml`.
- **Python 3.12** for generators and tooling. Type hints, standard library
  preferred, no new dependency without a reason in the commit message.
- Comments explain *why*, or cite the spec section they encode. No comment that
  restates the code.
- Every generated file carries its generator and a "do not edit" line.
- Markdown here, except in `paper/`: one topic per file, a status line at the top of anything that
  is not authoritative, relative links, and no machine-local paths.
- Say *thread*, never *lane*, and *host thread* for an operating-system thread.

## 9. Verification, and honesty about it

- Never claim a build, test, or tool run happened unless you ran it and saw it
  pass. Quote the failing line when it fails.
- If a tool is missing (`CONTRACT.md` §5), say so plainly and leave the code
  reviewable without running it.
- **Do not invent commands or transcripts.** Run the check before claiming a
  tool exists.
- The strongest check the contract names is comparing the RTL with the model
  (`CONTRACT.md` §1, guarantee 3); it does not exist yet. If
  your change has no test, say what a test would assert.

## 10. Housekeeping

- Build outputs, caches and working directories go in gitignored directories
  (`golden/.gitignore` is the list), never on a OneDrive or space-containing
  path (`CONTRACT.md` §5).
- Never commit generated binaries, logs, fetched packages, or
  `results.xml`-style artefacts.
- Do not create a second copy of the ISA or of the kernels. If a self-contained
  snapshot is ever needed, generate it and add a drift check.
