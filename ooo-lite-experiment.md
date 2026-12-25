It's going well on correctness, but it hasn't been shown to pay off. I lean towards your doubt, though the measurement that would settle it doesn't exist yet as far as I've seen.

**Going well:** all 144 random kernels in the last long run matched golden, including branches, division, floating point, loads and stores.

**Supports your doubt:**
- Halving the reorder buffer from 8 to 4 cost only about 1% more cycles on 96 random kernels, so the upper half buys almost nothing. That number is rough, because the handoff doesn't say whether finished warps were stopped.
- With 8 warps, another warp can often fill a stall, which is much of what reordering within a warp is for.
- Most of the missing instructions are about order: `wdone`, `yield`, `bsync`, `sig`, `wait`, the atomics and DMA. Each needs a rule for what must finish first, which an in-order pipeline gets mostly for free. I'd expect more footguns from here, not fewer.

**Against it:**
- I've seen no comparison with an in-order version, in cycles or resources, and no real kernel runs yet.
- Most of the problems written down so far don't come from reordering. Paths taking turns in the wrong order is the thread scheduler. Busy warps starving others is the operand-fetch picker, which the two-port register file probably needs anyway.
- One problem does come from it: with a buffer of 8, the random kernels wouldn't notice a warp with too many instructions in flight.

**My recommendation:** separate the reordering from the branch. `ooo-lite` also holds the LSU, the scratchpad, the two-port register file and the comparison with golden. If you give up on reordering, take it out there instead of going back to `develop`'s `src/`.

I'd decide before adding the ordering instructions:
1. Measure cycles at buffer sizes 8, 4 and 2, with finished warps stopped. I can't tell from here whether the code accepts 2.
2. Do it once with all warps busy, and once with only one or two, where reordering should help most.
3. Synthesise each size for the resource cost.

If the gain is small even with one or two warps, I'd drop it. If it's large, you'd still need a true in-order variant to compare against, because a small buffer also limits how many instructions overlap.

DMA in golden doesn't depend on any of this, so the decision can wait until you're back on the RTL.
