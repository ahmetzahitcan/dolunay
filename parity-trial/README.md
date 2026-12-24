# Parity trial: the model against the RTL

Random legal kernels run on the golden model and on the RTL in Verilator, and
every instruction is compared. This is a trial of 2026-12-23, kept until
`golden/` is finished. By then it may be wrong: fix it, or write it again.

It is made for two commits, `ooo-lite` at 9715032 and `golden` at 9f23016.
`build.sh` takes both from git, whatever is checked out; its first lines name
them. The format of the trace is this trial's own, not part of
`golden/CONTRACT.md`.

## Running it

    ./build.sh /tmp/parity rtl-fixes.patch rtl-id-csrs.patch
    ./run.py /tmp/parity ajfmi 1 1000

`build.sh` needs a folder that does not exist yet, about 300 MB. Without the
patches, it builds the RTL as committed. The letters are what the RTL can do,
and only that goes into the kernels: `a` integer, `j` jal, `f` float, `d`
division and square root, `m` loads and stores, `i` xwarpid and xthrid. The two
numbers are the first and the last seed.

It needs Rust, a C compiler, Verilator, Python, and the FPU's sources in
`.bender/git/checkouts`, where `bender` puts them.

The files:

- `random_kernel.rs` makes a kernel and the model's trace. A kernel that is not
  legal is never written.
- `model.patch` is what it needs from the model: 8 warps instead of 32, and
  access to code that only tests use.
- `tb_trace.sv` runs a kernel on the core and writes a line for each commit.
- `run.py` runs the seeds and compares.
- `division.py` checks `fdiv.s` and `fsqrt.s` against exact arithmetic.
- `rtl-fixes.patch` holds the four fixes below.
- `rtl-id-csrs.patch` adds `xwarpid` and `xthrid`: two decoder rows and two
  lines of `fu_csru.sv`.

## What it found

As committed, the RTL finishes none of 200 integer kernels (`a`). With both
patches, 1,000 of 1,000 agree (`ajfmi`), 3.6 million instructions. The fixes:

- `src/core_frontend.sv:459`, `:490`: an instruction reserves its destination
  before it can issue. If it also reads that register, it waits for itself, and
  the warp hangs. All 462 hangs in those 200 kernels are of this kind.
- `src/core_frontend.sv:173`, `:252`, `:385`: a `jal` that cannot issue yet
  already moves the PC, and is lost.
- `src/immediate_decoder.sv:30`: the store offset is commented out.
- `src/fu_fpnew.sv:200`: `fclass.s` gives the FPU's packed form for vectors.

Not fixed: `fdiv.s` and `fsqrt.s` (`ajfdmi`, no kernel of 100 agrees). Of
27,344 results, exact arithmetic finds all of the model's right, and 16,077 of
the RTL's. The divider has the codes for rounding up and down swapped, cuts off
instead of rounding to nearest with ties away, sometimes cuts off when rounding
to nearest, and often misses the inexact flag.

Seen in the code but not run, because the RTL has no branches yet:

- `src/core_backend.sv:171`: `fflags` change on every thread, not only on those
  that execute the instruction.
- `src/thread_scheduler.sv`: after a split, the threads that fall through go
  on. `golden/spec/EXECUTION-MODEL.md` §2 wants the part with the lowest thread.

## What it does not cover

Branches, paths, `yield`, barriers, signals, atomics, `jalr`, the other CSRs,
loads from the code, and words that two warps share. Every thread is active all
the time. A store that goes astray is noticed only in the words that a kernel
reads back at its end, which are those it uses. The final observation of
`golden/CONTRACT.md` §4 is not compared.
