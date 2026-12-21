# Handoff: race checker, parts 1 and 2 of 3

**Status: informative. Written 2026-12-21 at the maintainer's request;
delete it once its content has been acted on or moved into its owning file
([`AGENTS.md`](AGENTS.md) §0).**

## Where the work stands

- The model code of steps 1–6 below is in, and so is most of step 7, the race
  checker (`model/src/races.rs`): loads, stores, barriers and atomic accesses,
  ordered by signals. **The split rule is missing** (`spec/RACES.md` §3.1).
  [`AGENTS.md`](AGENTS.md) §6 describes the code.
- On 2026-12-21 the maintainer approved, and `CONTRACT.md` §4 now has: the
  `with` line that names the other side of a race or broken split, and that
  which rule is reported is unspecified when an instruction breaks several.
- `spec/MEMORY.md` is still a **draft**.
- All 187 tests passed on 2026-12-21.

## Next: part 3, the split rule

The design below was put to the maintainer and **is not approved yet**: show it
again before coding it.

Per signal, the checker keeps every `sig` (warp, time, PC, threads), beside the
joined clocks it already has, and every split by target, with the `wait` a
report would name (`CONTRACT.md` §4).

| Instruction | Checked against | Refused when |
|---|---|---|
| `sig`, which would be number *n* | the largest split *t* below *n* | one of the first *t* `sig`s does not happen before it |
| `wait` with a target *t* not split before | every `sig` numbered above *t* | one of the first *t* `sig`s does not happen before one of them |

- A target of 0 splits nothing.
- A new `Illegal::BrokenSplit`, with no `thread`, and two `with` lines.
- `races::Earlier::word` becomes an enum, a word address or a signal ID.
- `Step` gains the thread mask of its path, for those lines.

Tests to include:

- two unordered `sig`s and a `wait` for 1, run so that the `wait` is refused
  and so that the second `sig` is; the same with a `wait` for 2 is legal;
- a barrier over warps built from signals (`spec/RACES.md` §6), two rounds;
- a later `sig` ordered after the earlier ones only through another signal;
- a target of 0 beside unordered `sig`s;
- which `wait` is named: the larger of two splits, and the lower-ID warp's of
  two equal ones;
- a refused `sig` leaves the count unchanged;
- the producer and consumers test of `machine.rs` keeps passing.

## After that

1. **Model code**, the rest of the maintainer's order (2026-12-16), each a
   small tested step:

   | Step | What | State |
   |---|---|---|
   | 1–6 | writable scratchpad; accesses listed by `Step`; atomics and `xrank`; barriers; `run`, schedules and budgets; signals | done |
   | 7 | race checker | split rule missing |
   | 8 | DMA | once `MEMORY.md` is approved |
   | 9 | observation (`CONTRACT.md` §4) and a binary that prints it | |
   | 10 | sanity runs in other interleavings (`spec/RACES.md` §5.2) | ask first: which, how many, how a difference is reported |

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
