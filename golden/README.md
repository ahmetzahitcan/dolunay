# `golden/` — the reference model of the Dolunay machine

This directory is the **reference** for the machine's architectural behaviour.
The RTL follows it, not the other way round. Agents start at
[`AGENTS.md`](AGENTS.md).

New here? Read in this order:

1. [`CONTRACT.md`](CONTRACT.md) — what the model is, what it must guarantee,
   what is decided and what is open, the inputs it may trust, the observation
   format, and the environment. **Authoritative.**
2. [`AGENTS.md`](AGENTS.md) — working rules and a map of every document here.
3. [`spec/`](spec/) — Dolunay's specification documents: the ISA, the
   execution model, atomic accesses, barriers and races between warps,
   approved with TBD sections; memory and DMA, a draft.
4. [`FINDINGS.md`](FINDINGS.md) — problems found outside `golden/`, waiting to
   be reported.

## Status

| | |
|---|---|
| Machine modelled | the **next** variant: threads in lockstep per path, the PC rule, whole-warp finishing, scratchpad + DMA, barriers in memory |
| Specification | RISC-V standard + [`spec/`](spec/): the ISA, the execution model, atomic accesses, barriers and races between warps, approved; memory and DMA a draft; the timing CSRs, the warp-level data instructions and the memory map are TBD |
| Design | the model executes the spec literally; a program of its own, in Rust |
| Code | **a skeleton** — the Rust package in `model/`, linked against Berkeley SoftFloat: the decoder; the RV32I and F semantics; a machine of warps stepped one instruction of the active path at a time; branches and `jalr` splitting the active path by next PC; `lw`, `flw`, `lb`, `lbu`, `lh`, `lhu`, `sb`, `sh`, `sw`, and `fsw`, atomic per instruction, with store conflicts illegal; a scratchpad at a placeholder base and size, reading an unwritten byte or fetching from it illegal; reads of unwritten registers illegal; the CSRs and the Zicsr instructions; `yield` and `wdone`; warps taking turns in order of ID, skipping a finished warp, as the model's own choice of interleaving; read-only inspectors over a machine. Barriers are `todo!()`, not written yet; signals, the warp-level atomics, `xrank`, and the detection of races between warps, are not in yet; `fence` does nothing; the timing CSRs are `todo!()`, TBD in the spec |
| Memory | a 4 KiB ROM at address 0 and a temporary debug region that prints its accesses (labelled in the code as not part of the spec, to be removed); no scratchpad or DMA yet. **While it exists, the debug region contradicts `CONTRACT.md` §2**: no memory-mapped I/O, no access with a side effect beyond the read or write |
| Kernel build | the previous variant's kernels, to be rewritten; the build scripts call `riscv32-unknown-elf-*`, and each machine supplies shims (`CONTRACT.md` §5) |
| Geometry | 32 threads per warp (`CONTRACT.md` §2); warps per machine **undecided** — defined in one place (`model/src/geometry.rs`), assumed nowhere else; warps per machine and the initial PC are placeholders there |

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
thread's registers and flags, the CSRs, warp runs including `lw`/`sw`, store
conflicts, `yield` and `wdone`, stepping the machine, and the inspectors.

## Next steps

In order; each is a small step to discuss before it is coded.

1. **Finish the step of one path**: splitting by next PC is in, with the part
   holding the path's leader staying active and the others queued; `bsync`
   (`spec/BARRIERS.md`) is not, and needs writable memory first.
2. **Later, in any order:** the observation writer (`CONTRACT.md` §4);
   SoftFloat behind an interface; the output descriptor format, and the
   request to the RTL owner.

Open questions that the steps above will run into are listed in
`CONTRACT.md` §2; memory, barrier and DMA semantics arrive as the variant
settles.

## The one thing to get right

The RTL in `../src` implements the previous variant, and **nothing in it is part
of the contract unless `CONTRACT.md` says so**. When the model and the RTL
disagree, `CONTRACT.md` §3 says which side is authoritative; the disagreement
goes in [`FINDINGS.md`](FINDINGS.md), and the RTL is read-only from here.
