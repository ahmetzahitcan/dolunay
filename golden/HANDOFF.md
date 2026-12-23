# Handoff: testing the race checker

**Status: informative. Written 2026-12-21 at the maintainer's request, and
updated 2026-12-22 and 2026-12-23;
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
  (`model/src/naive_races.rs`) checks every verdict and report. On 2026-12-23,
  25,000 kernels, about 40% of them with loops, found no defect.
- `spec/MEMORY.md` is still a **draft**.

## Waiting for the maintainer

**Is `illegal` too harsh for a race?** The maintainer is thinking it through;
[`spec/RACES.md`](spec/RACES.md) §6, item 3, has the question and the
arguments. The agent suggested keeping the kernel illegal, an option to continue
past races with stopping as the default, and no exemption for equal stores until
a kernel needs it. The maintainer has since raised an option `--allow-races`,
recorded there with its issues and alternatives, and not adopted. Do not start
on any of it, and ask before anything that depends on it. It includes the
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

2. **Random kernels, part 3: rounds and near misses**, in
   `model/src/random_tests.rs`. The maintainer saw this plan on 2026-12-22 and
   started step 1. Each step is a commit of its own; ask before starting the
   next.

   | Step | What | State |
   |---|---|---|
   | 1 | encoders in `model/src/test_code.rs`: backward branches, `wait_register`, offsets and immediates checked | done, reviewed |
   | 2 | legal loops (`Builder::go_round`) | done |
   | 3 | loops broken in one round, and the acceptance test below | next |
   | 4 | shrinking a failing kernel, by removing pieces and rounds | only once a kernel fails |

   - **Step 3:** about a third of the loops are broken in one random round: a
     `wait` or `sig` skipped, or a target one too low. That can be harmless, so
     the test must not assume it is illegal; `naive_races.rs` decides.
   - **No polling:** a run ends at its first race, so it would add little, and
     it depends on `RACES.md` §6, item 3.
   - Step 3 changes the kernel of every seed, so the least counts of each
     ending in the regular test may have to change: show the maintainer.
   - A kernel made only of loops is guaranteed to end as `all-wdone`
     (`Kernel::guaranteed_end`). One with a broken loop must not be.

   Why: several splits on one signal are rare today. A checker that compares a
   `sig` with the smallest split instead of the largest (`next_back` to `next`
   in `RaceChecker::check_sig`) passes the regular random test, and only longer
   runs and a hand-written test catch it. **Acceptance test:** with that bug put
   in for a moment, the regular random test must fail. A loop that only counts
   is of no use, as the checker sees instructions, not loops.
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
