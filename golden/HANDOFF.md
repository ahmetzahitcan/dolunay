# Handoff: after the race checker

**Status: informative. Written 2026-12-21 at the maintainer's request, and
updated 2026-12-22;
delete it once its content has been acted on or moved into its owning file
([`AGENTS.md`](AGENTS.md) §0).**

## Where the work stands

- The model code of steps 1–7 below is in.
  [`AGENTS.md`](AGENTS.md) §6 describes the code.
- On 2026-12-21 the maintainer approved, and `CONTRACT.md` §4 now has: the
  `with` line that names the other side of a race or broken split, and that
  which rule is reported is unspecified when an instruction breaks several.
- `spec/MEMORY.md` is still a **draft**.

## What comes next

1. **Model code**, the rest of the maintainer's order (2026-12-16), each a
   small tested step:

   | Step | What | State |
   |---|---|---|
   | 1–7 | writable scratchpad; accesses listed by `Step`; atomics and `xrank`; barriers; `run`, schedules and budgets; signals; the race checker | done |
   | 8 | DMA | once `MEMORY.md` is approved |
   | 9 | observation (`CONTRACT.md` §4) and a binary that prints it | |
   | 10 | sanity runs in other interleavings (`spec/RACES.md` §5.2) | ask first: which, how many, how a difference is reported |

   Beside these, **random kernels** (`model/src/random_tests.rs`): part 1, the
   interleaving changes nothing, is in. Next, as put to the maintainer:
   - part 2: a second, naive checker for tests, which builds happens-before
     straight from `RACES.md` §3 out of a run's whole trace, to find
     violations the model invents. **An idea of the maintainer's to reanalyse
     then:** continue past races and broken splits, and compare between
     interleavings the races with nothing illegal before them;
   - part 3: legal kernels with one `sig` or `wait` broken, and shrinking a
     failing kernel.
2. **`RACES.md` §6:** the open items of signals (§6.1) and which warps
   provably never end (§6.2).
3. **`MEMORY.md`:** D1–D8 approved, D13 dropped. Next: whether serialising a
   bank conflict must keep other warps out (§6.10, to analyse with the
   maintainer); raise the third integer read port with the RTL side (§6.8),
   align it with `RACES.md` (§6.9), then approve it, with its change to
   `ISA.md` §4 (the DMA rows).

## How the maintainer works

Beside [`AGENTS.md`](AGENTS.md) §5:

- Design in prose first, then small steps; no large unannounced code.
- They refactor the code themselves between sessions and in them: pull, and
  look at what changed, before building on it.
- They edit in Emacs: a `.#<file>` link beside a file means unsaved changes, so
  do not write to it.
