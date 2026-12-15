# Handoff: after approving races between warps

**Status: informative. Written 2026-12-14 at the maintainer's request;
delete it once its content has been acted on or moved into its owning file
([`AGENTS.md`](AGENTS.md) §0).**

## Where the work stands

- [`spec/RACES.md`](spec/RACES.md) is **approved** (2026-12-14), signals
  included (§3.1). Its changes to `CONTRACT.md`, `ISA.md`,
  `EXECUTION-MODEL.md` and `ATOMICS.md` are applied.
- [`spec/MEMORY.md`](spec/MEMORY.md) is still a **draft**. The parts of
  `RACES.md` about transfers rest on it (`CONTRACT.md` §2, Open, DMA row).
- No model code has changed. What the code lacks against the approved
  documents is listed in [`AGENTS.md`](AGENTS.md) §6.

## Settled in the session, not to be re-asked

- Signals: a count per ID; `wait` takes a target that the kernel keeps in a
  register, not a bookmark in the hardware (`RACES.md` §3.1, §5.7).
- No barrier over warps in the hardware; kernels build one from signals.
- Only `RACES.md` was approved; `MEMORY.md` stays a draft.
- "None is left to the implementation's choice" (`CONTRACT.md` §1) means
  what it says: every interleaving gives a valid kernel the same result.
- `deadlock` is merged into `illegal`: a stuck warp is an illegal act
  (`CONTRACT.md` §1, guarantee 2, and §4).
- "Memory order" is the interleaving one run takes; for a race-free kernel,
  loads evaluated in it give the same values as happens-before
  (`EXECUTION-MODEL.md` §3, `RACES.md` §5.1).
- The model also runs other interleavings as a sanity check
  (`RACES.md` §5.2).

## What comes next

1. **Sanity runs in other interleavings** (`RACES.md` §5.2): which
   interleavings, how many, and how a difference is reported. Ask before
   coding it.
2. **`RACES.md` §6:** the open items of signals (§6.1) and which warps
   provably never end (§6.2).
3. **`MEMORY.md`:** D1–D7 approved, D13 dropped (2026-12-15). Next: D8,
   `fence`, defined at the level of a warp; then whether serialising a bank
   conflict must keep other warps out (§6.10, to analyse with the
   maintainer); raise the third integer read port with the RTL side (§6.8),
   align it with `RACES.md` (§6.9), then approve it, with its change to
   `ISA.md` §4 (custom-1).
4. **Model code:** signals, race detection, the early report of a stuck
   warp, the sanity runs (`AGENTS.md` §6), each as a small step discussed first.
5. **Commit** only with the maintainer's approval, per commit.
