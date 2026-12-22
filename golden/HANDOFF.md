# Handoff: testing the race checker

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
- **Random kernels** (`model/src/random_tests.rs`) test the race checker: each
  runs in nine interleavings, which must agree, and a second, naive checker
  (`model/src/naive_races.rs`) checks every verdict and report. On 2026-12-22,
  25,000 kernels found no defect.
- `spec/MEMORY.md` is still a **draft**.

## Waiting for the maintainer

**Is `illegal` too harsh for a race?** The maintainer is thinking it through;
[`spec/RACES.md`](spec/RACES.md) §6, item 3, has the question and the
arguments. The agent suggested keeping the kernel illegal, an option to continue
past races with stopping as the default, and no exemption for equal stores until
a kernel needs it. Do not start on it, and ask before anything that depends on it. It includes the
maintainer's earlier idea of continuing past races and broken splits, which
could also strengthen the random tests: compare between interleavings the races
with nothing illegal before them. That these are the same in each is a guess,
not proved.

## What comes next

1. **Model code**, the rest of the maintainer's order (2026-12-16), each a
   small tested step:

   | Step | What | State |
   |---|---|---|
   | 1–7 | writable scratchpad; accesses listed by `Step`; atomics and `xrank`; barriers; `run`, schedules and budgets; signals; the race checker | done |
   | 8 | DMA | once `MEMORY.md` is approved |
   | 9 | observation (`CONTRACT.md` §4) and a binary that prints it | |
   | 10 | sanity runs in other interleavings (`spec/RACES.md` §5.2) | ask first: which, how many, how a difference is reported |

2. **Random kernels, part 3: rounds and near misses.** Put to the maintainer,
   who has not approved a plan yet:
   - loops of two legal patterns, a producer with its consumers
     (`spec/RACES.md` §3.1) and a barrier over warps (§6), for 2–6 rounds, the
     number loaded from memory that another warp wrote; all their warps enter
     them at one moment of the generator's imagined interleaving, on signals
     nothing else uses;
   - about a third of them broken in **one random round**: a `wait` or `sig`
     skipped, or a target one too low;
   - polling in a few percent, which must be illegal in every interleaving
     unless §6, item 3, changes that;
   - shrinking a failing kernel.

   Why: several splits on one signal are rare today. A checker that compares a
   `sig` with the smallest split instead of the largest (`next_back` to `next`
   in `RaceChecker::check_sig`) passes the regular random test, and only longer
   runs and a hand-written test catch it. Part 3 should. A loop that only
   counts is of no use, as the checker sees instructions, not loops.
3. **`RACES.md` §6:** the open items of signals (§6.1) and which warps
   provably never end (§6.2). Item 3 waits for the maintainer, above.
4. **`MEMORY.md`:** D1–D8 approved, D13 dropped. Next: whether serialising a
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
