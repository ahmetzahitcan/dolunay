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
   execution model, atomic accesses, barriers, memory and DMA, and races
   between warps, approved with TBD sections.
4. [`FINDINGS.md`](FINDINGS.md) — problems found outside `golden/`, not fixed
   yet.

## Status

| | |
|---|---|
| Machine modelled | the **next** variant: threads in lockstep per path, the PC rule, whole-warp finishing, scratchpad + DMA, barriers in memory |
| Specification | RISC-V standard + [`spec/`](spec/): the ISA, the execution model, atomic accesses, barriers, memory and DMA, and races between warps, approved; the timing CSRs, the warp-level data instructions and the memory map are TBD |
| Design | the model executes the spec literally; a program of its own, in Rust |
| Code | **a skeleton** — the Rust package in `model/`, linked against Berkeley SoftFloat: the decoder; the RV32I and F semantics; a machine of warps stepped one instruction of the active path at a time; branches and `jalr` splitting the active path by next PC; `lw`, `flw`, `lb`, `lbu`, `lh`, `lhu`, `sb`, `sh`, `sw`, and `fsw`, atomic per instruction, with store conflicts illegal; a scratchpad at a placeholder base and size, reading an unwritten byte or fetching from it illegal; reads of unwritten registers illegal; the CSRs and the Zicsr instructions; `yield` and `wdone`; warps taking turns in order of ID, skipping a finished warp, as the model's own choice of interleaving; a run to its end, with an instruction budget per warp, under any schedule; the warp-level atomics and `xrank`; barriers (`binit`, `bsync`); signals (`sig`, `wait`), with a count per ID that does not wrap, and the deadlock of every warp waiting illegal; transfers (`dma.get`, `dma.put`), without `dma.wait` and without their races yet; read-only inspectors over a machine; the observation of a run, which the command `dolunay` prints as JSON and `python/golden.py` returns parsed; races between the accesses of different warps illegal, ordered by signals, and broken splits of signals illegal; `fence` does nothing; the timing CSRs are `todo!()`, TBD in the spec |
| Memory | a 4 KiB ROM at address 0, which holds the program's image; the scratchpad at a placeholder base and size; main memory at a placeholder size, which holds the run's input. `dma.get` and `dma.put` copy between the last two |
| Kernel build | the previous variant's kernels, to be rewritten; the build scripts call `riscv32-unknown-elf-*`, and each machine supplies shims (`CONTRACT.md` §5) |
| Geometry | 32 threads per warp (`CONTRACT.md` §2); warps per machine **undecided** — defined in one place (`model/src/geometry.rs`), assumed nowhere else; warps per machine and the initial PC are placeholders there |

## Building and running

From `model/`, with at least the Rust version that `rust-version` in
`model/Cargo.toml` names, and a C compiler for SoftFloat:

```sh
git submodule update --init   # once after cloning: fetches Berkeley SoftFloat
cargo test
cargo run --release -- kernel.bin 100000
```

The last line runs a program, a flat binary as `objcopy -O binary` makes, for at
most 100,000 instructions on each warp, and prints its observation
(`CONTRACT.md` §4). It exits with 0 if the run ended as `all-wdone`, 1 if it
ended as `illegal` or `timeout`, and 2 if it could not run. The kernels in
`../ss/` need rewriting first: each ends as `illegal` in its start-up code
([`FINDINGS.md`](FINDINGS.md) F8).

A third argument, as in `kernel.bin 100000 input.bin`, gives the run an input: a
file of whole words, which main memory holds from address 0 (`spec/MEMORY.md`
§2).

[`python/golden.py`](python/golden.py) does the same from Python, and builds the
model first if its code changed:

```python
run = golden.run(Path("kernel.bin").read_bytes(), 100_000, instructions=True)
run["termination"]            # "all-wdone"
run["registers"][3][5]["x7"]  # x7 of thread 5 of warp 3, when the run ended
run["instructions"][3][0]     # the first instruction of warp 3, and what it wrote
```

Without `instructions=True`, or `--instructions` on the command line, the
observation leaves out the instructions, which are long. `input=` takes the bytes
of the run's input. To test `golden.py`, run `python3 -m unittest` in `python/`.

The tests check that SoftFloat is linked with its RISC-V specialization and
keeps its state per host thread, the floating-point and integer semantics, that
the decoder handles a few hand-encoded words, a thread's registers and flags,
the CSRs, warp runs including `lw`/`sw`, store conflicts, `yield`, `wdone`,
atomics, barriers and transfers, running a machine to its end, the inspectors,
the observation, and the command's exit status.

## Next steps

In order; each is a small step to discuss before it is coded.

1. **Later:** SoftFloat behind an interface.

**An idea for later, not decided** (maintainer, 2026-12-23): loading ELF files
as well as flat binaries. Their symbols would give reports the names of
functions, but the model would need a parser, and what it is worth is not clear
yet.

A known shortcut, not part of the contract: when an instruction is illegal in
several ways at once, the model reports one of them, and nothing checks which.

Open questions that the steps above will run into are listed in
`CONTRACT.md` §2; memory, barrier and DMA semantics arrive as the variant
settles.

## The one thing to get right

The RTL in `../src` implements the previous variant, and **nothing in it is part
of the contract unless `CONTRACT.md` says so**. When the model and the RTL
disagree, `CONTRACT.md` §3 says which side is authoritative. A disagreement that
is not fixed at once goes in [`FINDINGS.md`](FINDINGS.md).
