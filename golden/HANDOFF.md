# Handoff: the RTL runs the model's random kernels; next, a warp's paths

**Status: informative. Written 2026-12-24 at the maintainer's request; delete it
once its content has been acted on or moved into its owning file
([`AGENTS.md`](AGENTS.md) §0).** It covers the RTL too, which the maintainer went
back to on that day.

## Where the work stands

- **Branches.** `golden` is merged into `develop`, and `develop` into `ooo-lite`,
  where the work on the RTL happens. The maintainer is not sure about the
  `ooo-lite` experiment yet: merge `develop` into it, but never it into `develop`
  until they say so.
- **The RTL against the model.** `python3 pytb/run.py core_top`, from the
  repository's root, runs random kernels on both and compares them
  ([`../pytb/README.md`](../pytb/README.md)). On 2026-12-24 they agreed on all 144
  kernels of a longer run, with integer and floating-point instructions, division,
  jumps, branches, loads and stores. The message of `9862bbe` says what was added
  and fixed for that.
- **What the RTL lacks:** `wdone`, `yield`, `binit`, `bsync`, `jalr`, `fence`,
  `sig`, `wait`, the atomics, loads from the code region, and every CSR
  instruction except reading `xwarpid` and `xthrid` and `csrrw` of `fflags`.
  Nothing drives `ready_o` of `src/core_top.sv`, which is for the host. Threads
  that leave a path wait for good, so a random kernel ends in an endless loop.
- **The model** has everything that the spec defines except DMA
  ([`AGENTS.md`](AGENTS.md) §6). Its own random kernels
  (`model/src/random_tests.rs`) test the race checker: 25,000 of them found no
  defect on 2026-12-23. Shrinking a failing one waits until one fails.
- **A paper on the model** is planned (maintainer, 2026-12-23).
  [`paper/notes.org`](paper/notes.org) has what it could claim, what not, the
  evidence and what is missing. Add results there, with how they were measured.

## Waiting for the maintainer

The first step below needs none of these.

- **`ROB_SIZE` 4 instead of 8** (`src/params_pkg.sv:50`): half the reorder buffer,
  for about 1% more cycles on 96 random kernels. Only then do the random kernels
  notice if a warp may have too many instructions under way.
- **A fairer choice of the next warp at operand fetch**, for 3.6% more cycles:
  [`FINDINGS.md`](FINDINGS.md) F12. The agent would leave it as it is.
- **May a `dma.get` write over another warp's spent barrier?**
  [`spec/BARRIERS.md`](spec/BARRIERS.md) §2 lets another warp's stores, atomic
  accesses and `binit` do that, and says nothing about transfers that write.
  [`spec/MEMORY.md`](spec/MEMORY.md) §5.3 makes it illegal for them. The agent
  recommended allowing it, as for stores.
- **Is `illegal` too harsh for a race?** The maintainer is thinking it through;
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
- **Who rewrites a kernel in `../ss/`?** Every old one ends as `illegal` in its
  start-up code ([`FINDINGS.md`](FINDINGS.md) F8), so there is no real kernel to
  run.

## What comes next

### The RTL

This order is the agent's suggestion, and the maintainer has not decided on it.

1. **`wdone`** stops a warp. Its row in the CSV is switched off, the warp
   scheduler gets `'1` for `ready_i` (`src/core_frontend.sv:161`), and the host
   needs `ready_o`. It is legal only when the active path holds every thread
   ([`spec/EXECUTION-MODEL.md`](spec/EXECUTION-MODEL.md) §2), so on its own it
   ends only the kernels whose threads never part.
2. **`yield`**, and before it the order in which paths take turns, which is not
   the spec's: [`FINDINGS.md`](FINDINGS.md) F11.
3. **`binit` and `bsync`.** Then threads that parted can meet again, and every
   random kernel can end with `wdone`. `src/thread_scheduler.sv` has code for
   barriers that is commented out. It is from April, older than
   [`spec/BARRIERS.md`](spec/BARRIERS.md), so compare the two before using it.
4. **`jalr`** can split a path into many, and the scheduler takes one new path at
   a time.

Until the random kernels end with `wdone`, their cycles do not say which of two
versions of the RTL is faster. Warps that are done repeat `j .`, which goes first
at operand fetch and slows down the rest: one change looked 33% faster that way,
and was 3.6% slower. Stop such warps in a scratch copy before measuring.

### The model

DMA ([`spec/MEMORY.md`](spec/MEMORY.md) §3–§4), when the RTL gets near it. Each
step is a commit of its own:

| Step | What |
|---|---|
| 1 | main memory, and the run's input: `dolunay IMAGE BUDGET [INPUT]` |
| 2 | `dma.get` and `dma.put`, which copy at the moment they are issued; needs the answer on spent barriers |
| 3 | `dma.wait`, and the deadlocks it can cause |
| 4 | races with transfers, in both checkers and the random kernels |

For step 1, the maintainer approved on 2026-12-23 that the input goes to main
memory from address 0, that the command refuses one whose length is not a multiple
of 4, and two placeholders for the code: 16 MiB of main memory, and a handle with
5 bits of warp ID and 27 of count. Show them the wording for `CONTRACT.md` §4
first: main memory as a field `main`, like `spad`. The random tests copy a machine
thousands of times, so store only the input and the words that transfers wrote.

Later:

- Sanity runs in other interleavings (`spec/RACES.md` §5.2). Ask first: which, how
  many, and how a difference is reported.
- `spec/RACES.md` §6: how many signals there are and how wide a count is (item 1),
  and which warps provably never end (item 2).

## How the maintainer works

Beside [`AGENTS.md`](AGENTS.md) §5:

- Design in prose first, then small steps; no large unannounced code.
- **A question has to stand alone:** quote the lines it is about, show an example,
  and give the choices with what each costs. They do not know every document by
  heart.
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
