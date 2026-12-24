# Findings outside `golden/`

**Status: informative.** Problems noticed while working on the model, in files
outside `golden/`, that were not fixed at once (`AGENTS.md` §3).

Append new findings at the bottom. When one is resolved, mark it
`resolved <date>: <how>` instead of deleting it. Each entry says how it was
checked, so a later reader can re-verify it.

---

## F1 — Kernel builds dirty tracked files at the repository root

Found 2026-11-06. Checked: `git ls-files`, `ss/generate.sh:22-23`,
`asm-kernels/generate.sh:22-23`.
**Resolved 2026-11-07:** `fa81930` stopped tracking both files, and the root
`.gitignore` lists them.

`irom.mem` and `irom.coe` are tracked, and both `generate.sh` scripts overwrite
them in the repository root, so every kernel build shows up as a change.
`irom.mem` is a hex text file of 1951 words (7804 bytes).

## F2 — Thread-scheduler testbench disagrees with the parameters package

Found 2026-11-06. Checked: `tb/tb_thread_scheduler.sv:7`,
`src/params_pkg.sv:26`.

The testbench sets `N_THREADS = 32`; `params_pkg.sv` sets `N_THREADS = 8`.
**Resolved on `ooo-lite`:** `2af895a` (2026-09-23) deleted the testbench.
`develop` still has it.

## F3 — Software headers assume a different geometry from the RTL

Found 2026-11-06. Checked: `ss/hdr/simt.h:10-11`, `src/params_pkg.sv:25-26`.

`simt.h` says 4 warps × 8 threads; the RTL says 8 × 8. (Geometry for the model is
undecided either way — `CONTRACT.md` §2.)
**Updated 2026-12-24:** the RTL on `ooo-lite` has 8 warps × 32 threads, and so
has the model. `simt.h` still says 4 × 8.

## F4 — `nearn` resets its result without synchronisation

Found 2026-11-06. Checked: `ss/kernels/nearn.c:22`, `ss/kernels/nearn.c:46-55`.
Status: **kept on purpose** — the maintainer left it, with a comment, as a test
the model's determinacy check must catch (`CONTRACT.md` §1). Do not fix it.
**Superseded 2026-12-05:** the spec is now deterministic (`CONTRACT.md` §1), so
there is no determinacy check for it to test; under the new rules `nearn` ends
as `illegal` at this store anyway (F8).

Every thread executes `*result_dist = 0xFFFFFFFF;` at the start, with no barrier
between that store and the final update under `mutex`. If one warp finishes and
publishes its best result before a thread of another warp has executed the reset,
the reset discards it, and the final result depends on the schedule.
`*result_idx` is not reset at all.

## F5 — `spmc` initialises its handoff flag without synchronisation

Found 2026-11-06. Checked: `ss/kernels/spmc.c:51`, `ss/kernels/spmc.c:17-24`,
`ss/kernels/spmc.c:31-33`.
Status: **kept on purpose** — like F4, a test the model's determinacy check must
catch. Do not fix it.
**Superseded 2026-12-05:** the spec is now deterministic, and a warp starting
late is no longer a valid schedule: warps take turns in order of ID
(`CONTRACT.md` §2, Scheduling). Under the new rules `spmc` ends as `illegal` at
this store anyway (F8).
**Updated 2026-12-14:** warps run in any interleaving again
(`spec/RACES.md`), and the unsynchronised store races with the producer's
publication; a race is illegal, so `spmc` still ends as `illegal`.

Every thread executes `data_idx = -1;` before calling `producer()` or
`consumer()`, with no barrier. If a thread executes that store after the producer
has published an item, it erases the publication: consumers that have not read
it yet, including that thread, spin on `data_idx < i` forever, and the producer
spins on `read_cnt` waiting for them. The run never ends, and since the threads
spin with `yield` it ends as `timeout`, not as `illegal`. The previous variant
probably never exposed this, because all warps start together; under the new
spec, a schedule that starts one warp late is valid (`CONTRACT.md` §1).

## F6 — `ENVIRONMENT.md` understates the GCC version the kernels need

Found 2026-11-07. Checked: `ENVIRONMENT.md` ("GCC older than 14 rejects
them"), `ss/generate.sh:20`; `riscv64-unknown-elf-gcc` 14.2.0 (Ubuntu 26.04
package `gcc-riscv64-unknown-elf` 14.2.0+19), compiling an empty file.

`ENVIRONMENT.md` asks for RISC-V GCC 14+ and says only older versions reject
the `-march` strings. GCC 14.2.0 accepts `zicond` but rejects `zalrsc` (and
`zaamo`): `extension 'zalrsc' starts with 'z' but is unsupported standard
extension`. So both `generate.sh` scripts fail on it. The minimum version that
accepts `zalrsc` has not been checked here.

Ubuntu 26.04's other option, `gcc-riscv64-linux-gnu` 15.2.0, accepts the
`-march` strings but cannot build `ss/` kernels: any `-flto` link whose
`-march` lacks `M` fails with `<built-in>: sorry, unimplemented: Currently the
'V' implementation requires the 'M' extension`. That compiler's configured
default arch is RVA23 (it includes `V`), and the LTO step evidently checks it
against the kernel's arch. Reproduced with a two-line program; the same build
passes without `-flto`, or with `M` added. Fedora's default (`rv64gc`) has no
`V`, which is presumably why the Fedora row of `ENVIRONMENT.md` works.
`ss/generate.sh` uses `-flto` and an arch without `M`, so on Ubuntu 26.04
neither distribution package builds the kernels.

What works on Ubuntu 26.04: the xPack bare-metal GCC 15.2.0
(`riscv-none-elf-gcc`, release `v15.2.0-1`, default arch `rv32imac`) behind
the usual shims. Checked 2026-11-07 on a scratch copy of `ss/` and
`asm-kernels/`: `nearn`, `spmc`, `ping_pong` and `gemm` build with
`ss/generate.sh`, and `shared_mem_test.s` with `asm-kernels/generate.sh`.

Suggested correction for `ENVIRONMENT.md`: require GCC 15, and point the
Debian/Ubuntu row at xPack, or note that the distribution compilers fail as
above.

## F7 — `FSGNJ_S` and `FCMP_S` accept funct3 = 011

Found 2026-11-19. Checked: `control_unit/control_unit.csv` rows `FSGNJ_S` and
`FCMP_S`, against the RISC-V unprivileged ISA, "F", "Single-Precision
Floating-Point Conversion and Move Instructions" and "Single-Precision
Floating-Point Compare Instructions".

Both patterns fix only funct3[2] (`0??`), so they also match funct3 = 011,
which RISC-V assigns to neither FSGNJ\[N|X\].S (000/001/010) nor
FEQ/FLT/FLE.S (010/001/000). The RTL decodes such a word as one of those
instructions. The model's decoder does not decode it.

## F8 — The previous corpus breaks the new variant's rules

Found 2026-12-05. Checked: `ss/crt0.s`, `ss/kernels/nearn.c`,
`ss/kernels/spmc.c`, `ss/kernels/ping_pong.c`, `ss/src/mutex.c`,
`ss/src/hpm.c` and `ss/generate.sh:20`, against `CONTRACT.md` §2 as amended
2026-12-05; and `nearn` built with the flags of `ss/generate.sh` into a scratch
directory, with `main` disassembled.

`ss/` is to be rewritten (`AGENTS.md` §1), so this lists what the rewrite has
to change. Under the current rules every `ss/` kernel ends as `illegal` in
`crt0.s`, before it reaches `main`.
**Run on the model 2026-12-23:** all seven kernels, built the same way, end as
`illegal` at PC `0x68`, the store of `crt0.s:44` that clears `.bss`, because
`link.ld` puts `.bss` where the model maps nothing. At a mapped address the same
store would still be illegal, as the store conflict described next.

- **Whole-warp store conflicts.** `crt0.s:32` and `crt0.s:44` copy `.data` and
  clear `.bss` with an address that depends only on the warp ID
  (`crt0.s:25-27`, `crt0.s:40`), so every thread of a warp stores to the same
  word in one lockstep instruction; `crt0.s:56` and `crt0.s:67` do the same for
  the thread-local sections. Two threads of one lockstep instruction storing to
  overlapping bytes is illegal (`CONTRACT.md` §2). The same pattern opens
  `nearn.c:22` (`sw s2,-2028(a5)` at `main+0x20` in the build), `spmc.c:51`, and
  the loop at `ping_pong.c:29`.
- **One stack for every thread.** `crt0.s:21` gives every thread the same `sp`,
  which relied on the previous variant's per-thread memory; the new variant does
  not assume it (`CONTRACT.md` §2, Memory). Threads of a warp share one stack,
  so a lockstep store to it is a store conflict.
- **Registers read before they are written.** Before `jal main`
  (`crt0.s:76`), `crt0.s` writes only `gp`, `tp`, `sp`, `s0`, `s1` and
  `t0`–`t3`. In the build, `main`'s prologue saves `s2`, `s3`, `s7` and `s9`
  (`sw s2,64(sp)` at `main+0x4` onwards), which nothing has written. Reading a
  register before writing it is illegal (`CONTRACT.md` §2, Initial state), so
  start-up code has to write every register a callee may save.
- **LR/SC.** `src/mutex.c:10-12` builds the mutex that `nearn` and `spmc` use
  from `lr.w` and `sc.w.aq`; the new variant has neither A nor Zalrsc
  (`CONTRACT.md` §2, Synchronisation). The `-march` string at `generate.sh:20`
  still names `zalrsc`.
- **Timing CSRs.** `src/hpm.c` reads `cycle`, `instret`, `hpmcounter3` and
  `hpmcounter4` (lines 7-35), and `crt0.s` calls `log_hpms` after `main`. How
  the timing CSRs work in this variant is TBD (`CONTRACT.md` §2, Open).

## F9 — Every unlisted SYSTEM-opcode word reads as zero

Found 2026-12-08. Checked: `control_unit/control_unit.csv` rows `CSR_MHARTID`
to `CSR_OTHER` (lines 68-82), `src/alu.sv:83`, against `CONTRACT.md` §2 (No
traps) and `spec/ISA.md` §3.

`CSR_OTHER` fixes only the opcode (`???????_?????_?????_???_?????_11100`), so
it matches every SYSTEM word that no other row claims, and writes zero to `rd`
(`ALU_FUNCT_ZERO`). No row writes a CSR. So, in the RTL:

- an access to a CSR that does not exist reads as zero, and a write to a CSR
  is ignored, where `CONTRACT.md` §2 makes both illegal;
- `fflags`, `frm` and `fcsr` (`0x001`–`0x003`), and `xthrcnt` and `xwarpcnt`
  (`0xCC3`, `0xCC4`), which `spec/ISA.md` §3 specifies, have no row, so they
  read as zero and `fflags` cannot be written;
- funct3 = 000 and 100, which are not CSR instructions (`ecall`, `ebreak`, and
  a reserved funct3), decode as `CSR_OTHER` instead of being rejected.

**Updated 2026-12-24:** on `ooo-lite`, `CSR_OTHER` is switched off, and so is
every other CSR row except `xwarpid`, `xthrid` and `csrrw` of `fflags`. The
decoder has no row for these words any more: it warns in simulation, and the
hardware may do anything.

## F10 — The CSV has no rows for the atomics, `sig`, `wait` and `xrank`

Found 2026-12-16. Checked: `control_unit/control_unit.csv` has no row on
custom-2 (`10110` in its opcode column) and none on custom-0 with funct3 =
101 (its custom-0 rows are `BINIT`, `BSYNC_0`, `YIELD` and `WDONE`, lines 62-92),
and no row names `0xCC5`; against `spec/ISA.md` §3-§4.

`spec/ISA.md` §4 specifies `wamo.add`, `wamo.and`, `wamo.or`, `wamo.xor`,
`wamo.min`, `wamo.max`, `wamo.minu` and `wamo.maxu` (custom-2, funct3 = 000),
`wait` (custom-2, funct3 = 001) and `sig` (custom-0, funct3 = 101), and §3
the read-only CSR `xrank` (`0xCC5`). The model decodes them from the spec, as
`CONTRACT.md` §3 ranks it above the CSV; the RTL's decoder has no rows for
them.

**Updated 2026-12-24:** on `ooo-lite`, the rows `BINIT`, `BSYNC_0`, `YIELD`,
`WDONE`, `JALR` and `FENCE` are switched off as well.

## F11 — The RTL's paths take turns in another order than the spec's

Found 2026-12-24. Checked: `src/thread_scheduler.sv` on `ooo-lite` alone in
Verilator, and the same splits and yields on the model, against
`spec/EXECUTION-MODEL.md` §2.

The spec has a queue: `yield` makes the path at its front active, and a path that
yields, or that a split makes, joins at its back. The RTL goes through its slots
by number, and a split takes the lowest free one. For example:

1. Path A splits, and B leaves it. A yields to B.
2. B splits, and C leaves it. B yields.

Now it is A's turn in the spec, because it has waited longer than C. The RTL goes
on with C, whose slot comes after B's. The order of the paths is part of the
warp program order, so the RTL has to follow the queue.

No kernel shows it yet, because nothing drives `yield_i`
(`src/core_frontend.sv:239`).

## F12 — Busy warps can shut out the others

Found 2026-12-24, in a code review. Checked: a kernel on the core of `ooo-lite`,
in which seven warps repeat three `add` and a jump, and warp 0 executes 60
`addi` before it loops as well. After cycle 2,150 of 60,000, warps 0 to 3
committed nothing.

The operand-fetch stage picks the next warp by its function unit, then by whether
its queue is full (`src/core_middleend.sv:136`). How long a warp has waited does
not count.

That costs time, but cannot hang a legal kernel that would end otherwise: no warp
is busy because it waits for another, since polling is a race (`spec/RACES.md`
§2, §4), and a warp in a `wait` executes nothing (§3.1). So `wait` must not be
built as an instruction that is tried again and again, or the waiting warps could
shut out the one that they wait for.

Tried, and not adopted: the warp whose last turn is the longest ago goes first.
That takes 3 bits for each warp, and then every warp kept running. On 48 random
kernels it took 3.6% more cycles, with finished warps stopped.

## F13 — Two tests in `pytb/` check less than they say

Found 2026-12-24, in a code review. Checked on `ooo-lite`, as each entry says.

- **`test_port_a_write_gating`**
  (`pytb/core_middleend/test_core_middleend.py:579`) cannot fail. It looks right
  after the push, before the operation could have been dispatched. With
  `!rfa_write_en_i` taken out of `src/core_middleend.sv:305`, all five tests of
  the middle end still pass. `core_top` does notice: none of 48 kernels passes.
  The docstring is out of date too, because port B reads the operands while port
  A is busy.
- **The load/store testbench** checks that a result stays the same while it is
  stalled (`pytb/fu_lsu/test_fu_lsu.py:308`), but compares only its mask,
  instruction and loaded values, and not its warp, `seq` or PC. The immediate is 0
  in all of its tests (read, not run).
