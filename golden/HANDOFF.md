# Handoff: memory, DMA and races between warps

**Status: informative. Written 2026-12-13 at the maintainer's request;
delete it once its content has been acted on or moved into its owning file
([`AGENTS.md`](AGENTS.md) §0).**

## Where the work stands

Two specification drafts, **neither approved and neither committed**:

- [`spec/MEMORY.md`](spec/MEMORY.md) — the scratchpad, main memory and DMA.
  Its §7 lists every decision (D1–D13); rows marked *maintainer* are the
  maintainer's, the others are proposals still to be reviewed. Open items are
  its §6.
- [`spec/RACES.md`](spec/RACES.md) — warps run in any interleaving, and a
  race between warps is illegal. It also proposes the termination changes.
  Its §7 gives the exact wording it would put into `CONTRACT.md`,
  `spec/EXECUTION-MODEL.md` and `spec/ATOMICS.md`; none of those has been
  changed. Open items are its §6.

No approved document and no code has changed in this work.

## What the maintainer decided in the session

Recorded in the drafts, listed here so the next agent knows they are settled
(within the drafts) and need no re-asking:

- DMA: handles assigned by the hardware (issuing warp's ID + its count), any
  warp may wait for any handle, each warp's transfers complete in order, a
  wait for another warp's unissued handle blocks, for one's own is illegal.
  Kernel-chosen transfer IDs and transfers raising signals were rejected.
- Encodings: `dma.get`/`dma.put` R4-type on custom-1, funct3 `000`/`001`;
  `dma.wait` I-type on custom-0, funct3 `011`; as a rule, the opcode alone
  gives the format (custom-0: I-type or a fixed word; custom-1: R4-type).
- The whole-machine stall is unacceptable: warps run in any interleaving and
  races are illegal (`RACES.md`), rather than fixed turns or specified
  latency.
- A stuck subset of warps ends the run; `illegal` wins over `timeout`; a
  warp that provably never ends is illegal; round robin leaves the spec.
- No floating-point atomics; no barrier over warps.
- Signals between warps: `sig rs1` / `wait rs1`, IDs chosen by the kernel;
  may be tied to warps later if race analysis needs it.

## What comes next

1. **Signals.** `RACES.md` §6.1 holds a proposal (one flag per ID; raising a
   raised flag illegal; operations on one ID ordered by happens-before) that
   the maintainer did **not** yet understand or approve. Explain it with a
   concrete two-warp example first, then the rule; then ask.
2. **Which warps provably never end** (`RACES.md` §6.2): proposed, a control
   transfer to the instruction itself, such as `j .`.
3. **The third integer read port** that `dma.get`/`dma.put` need
   (`MEMORY.md` §6.8): raise with the RTL side.
4. **Review of the drafts' remaining proposals**, then approval; on approval,
   show the maintainer the final wording for `CONTRACT.md`, `ISA.md` (custom-1
   besides custom-0, `MEMORY.md` §4) and the other approved documents before
   writing it, and align `MEMORY.md` with `RACES.md` (`MEMORY.md` §6.9).
5. **Commit** only with the maintainer's approval, per commit.
