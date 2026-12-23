# Handoff: the race checker is tested; what to build next

**Status: informative. Written 2026-12-23 at the maintainer's request; delete it
once its content has been acted on or moved into its owning file
([`AGENTS.md`](AGENTS.md) §0).**

## Where the work stands

- The model code of steps 1–7 below is in.
  [`AGENTS.md`](AGENTS.md) §6 describes the code.
- **Random kernels** test the race checker: each runs in nine interleavings,
  which must agree, and a second, naive checker (`model/src/naive_races.rs`)
  checks every verdict and report. The top of `model/src/random_tests.rs` says
  how a kernel is made. On 2026-12-23, 25,000 kernels, about 40% of them with
  loops, found no defect. The plan of 2026-12-22 for them is done, except for
  shrinking a failing kernel, which waits until one fails.
- **A paper on the model** is planned (maintainer, 2026-12-23).
  [`paper/notes.org`](paper/notes.org) has what it could claim, what not, the
  evidence and what is missing. Add results there, with how they were measured.
- `spec/MEMORY.md` is still a **draft**.

## Waiting for the maintainer

**Which comes first: step 9 or `MEMORY.md`?** Asked on 2026-12-23, not answered.
The agent recommended step 9, although step 8 is before it in the maintainer's
order: nothing blocks it, and without it no real kernel runs, which is what the
paper lacks most. `MEMORY.md` is design work with the maintainer first.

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
   | 9 | observation (`CONTRACT.md` §4) and a binary that prints it | ask first: the questions below |
   | 10 | sanity runs in other interleavings (`spec/RACES.md` §5.2) | ask first: which, how many, how a difference is reported |

   Step 9 needs answers from the maintainer before a plan. `CONTRACT.md` §4:
   - has no line for the counts of the signals (`spec/RACES.md` §6.1);
   - gives each thread's `pc` and `fflags`, but not its registers, although the
     model and the RTL must agree on "the whole architectural state";
   - does not say how to show what was never written: bytes of the scratchpad
     (`spec/MEMORY.md` §5.6), registers, `fflags`;
   - has a sha256 of the program, and the model has no dependency in Rust: write
     the hash, or take a crate?

   And the binary needs to know what file it loads. The ROM is 4 KiB, a
   placeholder, and so is the initial PC.
2. **`RACES.md` §6:** the open items of signals (§6.1) and which warps
   provably never end (§6.2). Item 3 waits for the maintainer, above.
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
- **Few tests, each worth having:** add one only if you can name a bug that it
  catches and no other test does. Too many hide the useful ones.
- **Random tests stay random:** do not aim the generator at the bugs you know,
  nor guarantee the rest correct. Only a kernel of nothing but loops without
  faults has a known end (`Kernel::guaranteed_end`).
- **Names that explain themselves**, and documentation that shows what the code
  makes: they found `go_round` and `BLOCK` too hard to review.
