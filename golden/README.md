# `golden/` — the reference model of the Dolunay machine

This directory is the **reference** for the machine's architectural behaviour.
The RTL follows it, not the other way round. Agents start at
[`AGENTS.md`](AGENTS.md).

New here? Read in this order:

1. [`CONTRACT.md`](CONTRACT.md) — what the model is, what it must guarantee,
   what is decided and what is open, the inputs it may trust, the observation
   format, and the environment. **Authoritative.**
2. [`AGENTS.md`](AGENTS.md) — working rules and a map of every document here.
3. [`spec/`](spec/) — Dolunay's specification documents; only a draft of the
   execution model exists.
4. [`FINDINGS.md`](FINDINGS.md) — problems found outside `golden/`, waiting to
   be reported.

## Status

| | |
|---|---|
| Machine modelled | the **next** variant: threads in lockstep per path, the PC rule, whole-warp finishing, scratchpad + DMA, barrier logic under revision |
| Specification | RISC-V standard + [`spec/`](spec/); only a draft of the execution model. ISA restrictions decided: F with static rounding, no A or Zalrsc, 32-bit instructions only |
| Design | the model executes the spec literally; a program of its own, in Rust |
| Code | **a skeleton** — the Rust package in `model/`, linked against Berkeley SoftFloat: the decoder; the RV32I and F semantics; a machine of warps stepped one instruction of the active path at a time; branches and `jalr` splitting the active path by next PC; `lw`, `flw`, `lb`, `lbu`, `lh`, `lhu`, `sw`, and `fsw`, atomic per instruction, with store conflicts illegal; read-only inspectors over a machine. No subword stores (`sb`, `sh`), barriers, `yield`, `wdone`, `fence` or CSRs yet |
| Memory | a 4 KiB ROM at address 0 and a temporary debug region that prints its accesses (labelled in the code as not part of the spec, to be removed); no scratchpad or DMA yet. **While it exists, the debug region contradicts `CONTRACT.md` §2**: no memory-mapped I/O, no access with a side effect beyond the read or write |
| Kernel build | the previous variant's kernels, to be rewritten; the build scripts call `riscv32-unknown-elf-*`, and each machine supplies shims (`CONTRACT.md` §5) |
| Geometry | **undecided** — defined in one place (`model/src/geometry.rs`), assumed nowhere else; threads per warp and warps per machine are placeholders there, next to the initial PC |

## Building and running

From `model/`, with at least the Rust version that `rust-version` in
`model/Cargo.toml` names, and a C compiler for SoftFloat:

```sh
git submodule update --init   # once after cloning: fetches Berkeley SoftFloat
cargo test
```

There is nothing to run yet. The tests check that SoftFloat is linked with its
RISC-V specialization and keeps its state per host thread, the floating-point
and integer semantics, that the decoder handles a few hand-encoded words, a
thread's registers and flags, warp runs including `lw`/`sw` and store conflicts,
stepping the machine, and the inspectors.

## Next steps

In order; each is a small step to discuss before it is coded.

1. **Finish the step of one path**: splitting by next PC is in; the PC rule
   checked at `bsync` is not. Its open rule, `bsync`'s release, stays a knob
   whose default the maintainer approves. Three choices the code currently
   makes inline (marked `TODO`) need the same treatment — a knob with an
   approved default, or a decision in `spec/`:
   - which path stays active after a branch diverges (`warp.rs`);
   - which path stays active after `jalr` diverges (`warp.rs`);
   - which thread leads a path (`path.rs`).
2. **The remaining memory instructions**: the subword stores (`sb`, `sh`), which
   are `todo!()` in `warp.rs`.
3. **The first ISA document in [`spec/`](spec/)**, with the maintainer: `yield`,
   `wdone`, the warp-id and thread-id CSRs, and the decided restrictions: F with static
   rounding, no A or Zalrsc, 32-bit instructions only. Barriers, `yield`,
   `wdone` and the CSR instructions stay `todo!()` until it is approved.
4. **Later, in any order:** the observation writer (`CONTRACT.md` §4);
   exploration (PCT, partial-order reduction); SoftFloat behind an
   interface; the output descriptor and replay log formats, and the
   request to the RTL owner.

Open questions that the steps above will run into are listed in
`CONTRACT.md` §2; memory, barrier and DMA semantics arrive as the variant
settles.

## The one thing to get right

The RTL in `../src` implements the previous variant, and **nothing in it is part
of the contract unless `CONTRACT.md` says so**. When the model and the RTL
disagree, `CONTRACT.md` §3 says which side is authoritative; the disagreement
goes in [`FINDINGS.md`](FINDINGS.md), and the RTL is read-only from here.
