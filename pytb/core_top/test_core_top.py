"""cocotb testbench for the whole core, against the golden model.

Every test runs one random kernel on the golden model and on the core, and
compares the two as golden/CONTRACT.md §1 says:

- what each instruction of a warp writes to registers and fflags, in the order
  the warp executes them,
- the state when the kernel is over: the registers, fflags and PC of each
  thread, and the scratchpad.

How many cycles that takes, and which warp goes on when, is up to the core.

The golden model says what the core should do, and the harness shows what it
did. This file only compares.
"""

from __future__ import annotations

import os
import random
import sys
from pathlib import Path
from struct import unpack

import cocotb
from cocotb.clock import Clock
from cocotb.triggers import ClockCycles, FallingEdge, Timer
from random_kernel import SPAD_BASE, Kind, random_kernel

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "golden" / "python"))
import golden  # noqa: E402

CLK_PERIOD_NS = 10

# How many instructions the golden model executes on each warp. A kernel has to
# reach its end before that.
BUDGET = 1000

# How many cycles the core may take until a warp that has something left to do
# commits its next instruction. More than that, and it hangs.
PATIENCE = 2000

# What the core finds after the end of the kernel: a jump to itself.
ENDLESS_LOOP = 0x0000_006F

# The options are declared in testbench.toml, and the runner hands them over in
# the environment: DOLUNAY_<TESTBENCH>_<OPTION>.
TESTBENCH = os.environ.get("DOLUNAY_TESTBENCH", "core_top")


def option(name: str, default: str = "") -> str:
    """The value of one of this testbench's options."""
    return os.environ.get(f"DOLUNAY_{TESTBENCH.upper()}_{name.upper()}", default)


KINDS = {Kind(name) for name in option("kinds", "integer").split(",")}
KERNELS = int(option("kernels", "1"))
SEED = int(option("seed") or random.randrange(1 << 32))


# -----------------------------------------------------------------------------
# The core
# -----------------------------------------------------------------------------


class Core:
    """The core under test, as its harness shows it."""

    def __init__(self, dut) -> None:
        self.dut = dut
        self.warps = int(dut.param_n_warps_o.value)
        self.threads = int(dut.param_n_threads_o.value)
        self.spad_size = int(dut.param_spad_size_o.value)

    async def load(self, kernel: bytes) -> None:
        """Put the core into reset, and a kernel into its instruction memory."""
        self.dut.rst_n.value = 0
        words = unpack(f"<{len(kernel) // 4}I", kernel)
        for i in range(len(self.dut.irom_r)):
            self.dut.irom_r[i].value = words[i] if i < len(words) else ENDLESS_LOOP
        await ClockCycles(self.dut.clk, 5)

    async def start(self) -> None:
        """Let the core run."""
        await FallingEdge(self.dut.clk)
        self.dut.rst_n.value = 1

    def lanes(self, signal, bits: int = 32) -> list[int]:
        """What a signal holds for each thread."""
        data, mask = int(signal.value), (1 << bits) - 1
        return [data >> bits * thread & mask for thread in range(self.threads)]

    def commit(self) -> tuple[int, dict] | None:
        """The warp that committed an instruction in the last cycle, if one did,
        and the instruction as golden shows it (golden/CONTRACT.md §4)."""
        dut = self.dut
        if not dut.commit_valid_o.value:
            return None
        mask = int(dut.commit_mask_o.value)
        threads = [thread for thread in range(self.threads) if mask >> thread & 1]
        instruction: dict = {"pc": int(dut.commit_pc_o.value), "threads": threads}
        if dut.commit_writes_reg_o.value:
            regfile, reg = int(dut.commit_regfile_o.value), int(dut.commit_reg_o.value)
            values = self.lanes(dut.commit_data_o)
            instruction[f"{'xf'[regfile]}{reg}"] = [values[t] for t in threads]
        if dut.commit_writes_fflags_o.value:
            values = self.lanes(dut.commit_fflags_o, 8)
            instruction["fflags"] = [values[t] for t in threads]
        return int(dut.commit_warp_o.value), instruction

    def disassembly(self) -> str:
        """The instruction that was committed in the last cycle, as text."""
        text = self.dut.commit_disasm_o.value.to_bytes(byteorder="big").decode()
        return text.partition(":")[2].strip()  # without the PC, which counts words

    async def peek(self) -> None:
        """Have the harness take the state that the peek_* inputs ask for."""
        for level in 1, 0:
            self.dut.peek_i.value = level
            await Timer(1, unit="ns")

    async def register(self, warp: int, name: str) -> list[int]:
        """A register, such as x5 or fflags, on every thread of a warp."""
        dut = self.dut
        dut.peek_warp_i.value = warp
        if name != "fflags":
            dut.peek_regfile_i.value = "xf".index(name[0])
            dut.peek_reg_i.value = int(name[1:])
        await self.peek()
        if name == "fflags":
            return self.lanes(dut.peek_fflags_o, 8)
        return self.lanes(dut.peek_reg_o)

    async def waiting(self, warp: int) -> dict[int, int]:
        """The threads of a warp that are not in its active path, and their PCs."""
        self.dut.peek_warp_i.value = warp
        await self.peek()
        active = int(self.dut.peek_active_o.value)
        pcs = self.lanes(self.dut.peek_pc_o)
        return {t: pc for t, pc in enumerate(pcs) if not active >> t & 1}

    async def scratchpad(self) -> bytes:
        """The whole scratchpad."""
        row = len(self.dut.peek_spad_o.value) // 8  # bytes
        rows = []
        for address in range(SPAD_BASE, SPAD_BASE + self.spad_size, row):
            self.dut.peek_spad_addr_i.value = address
            await self.peek()
            rows.append(int(self.dut.peek_spad_o.value).to_bytes(row, "little"))
        return b"".join(rows)


# -----------------------------------------------------------------------------
# The comparison
# -----------------------------------------------------------------------------


def until_endless_loop(instructions: list[dict]) -> list[dict]:
    """What a warp executes until it only repeats its last instruction."""
    end = len(instructions)
    while end > 1 and instructions[end - 1] == instructions[end - 2]:
        end -= 1
    assert end < len(instructions), "BUDGET is too small for this kernel"
    return instructions[:end]


def difference(right: dict, wrong: dict) -> str:
    """The first difference between golden's instruction and the core's."""
    if wrong["pc"] != right["pc"]:
        return f"the instruction at {right['pc']:#x} should be here"
    if wrong["threads"] != right["threads"]:
        return f"threads {wrong['threads']} execute it, and {right['threads']} should"
    for name in right | wrong:
        if name not in wrong:
            return f"it does not write {name}"
        if name not in right:
            return f"it writes {name}, and should not"
        if name != "pc":
            for thread, r, w in zip(right["threads"], right[name], wrong[name]):
                if r != w:
                    return f"{name} of thread {thread} is {w:#x}, and should be {r:#x}"
    raise ValueError("the instructions are the same")


async def compare_instructions(core: Core, warps: list[list[dict]]) -> None:
    """Compare what each warp commits with what it executes on golden."""
    done = [0] * core.warps  # how many instructions of each warp are compared
    left = {warp for warp in range(core.warps) if warps[warp]}
    quiet = 0
    while left:
        await FallingEdge(core.dut.clk)
        quiet += 1
        if quiet > PATIENCE:
            pcs = [f"warp {w} before {warps[w][done[w]]['pc']:#x}" for w in left]
            raise AssertionError(f"the core hangs: {', '.join(pcs)}")

        committed = core.commit()
        if committed is None or committed[0] not in left:
            continue
        quiet = 0
        warp, wrong = committed
        right = warps[warp][done[warp]]
        assert wrong == right, (
            f"warp {warp}, instruction {done[warp]}, {wrong['pc']:#x} "
            f"{core.disassembly()}: {difference(right, wrong)}"
        )
        done[warp] += 1
        if done[warp] == len(warps[warp]):
            left.remove(warp)


async def compare_state(core: Core, run: dict, spad_before: bytes) -> None:
    """Compare the state the kernel leaves with golden's."""
    for warp, threads in enumerate(run["registers"]):
        for name in {name: None for thread in threads for name in thread}:
            if name == "pc":
                actual = await core.waiting(warp)
            else:
                actual = dict(enumerate(await core.register(warp, name)))
            for thread, value in actual.items():
                expected = threads[thread].get(name, value)
                assert value == expected, (
                    f"{name} of thread {thread} of warp {warp} ends as {value:#x}, "
                    f"and should as {expected:#x}"
                )

    # A byte the kernel does not write keeps what it had.
    expected = bytearray(spad_before)
    for entry in run["spad"]:
        for address, byte in enumerate(entry["bytes"], entry["address"] - SPAD_BASE):
            if byte is not None:
                expected[address] = byte
    actual = await core.scratchpad()
    for address, (value, right) in enumerate(zip(actual, expected, strict=True)):
        assert value == right, (
            f"the scratchpad's byte at {SPAD_BASE + address:#x} ends as {value:#x}, "
            f"and should as {right:#x}"
        )


@cocotb.test(timeout_time=1, timeout_unit="ms")
@cocotb.parametrize(seed=range(SEED, SEED + KERNELS))
async def test_random_kernel(dut, seed: int) -> None:
    """The core does with a random kernel what the golden model does."""
    kernel = random_kernel(seed, KINDS)
    Path("kernel.bin").write_bytes(kernel)  # for looking at one that fails
    run = golden.run(kernel, BUDGET, instructions=True)
    assert run["termination"] == "timeout", f"not a legal kernel: {run['illegal']}"

    core = Core(dut)
    shape = len(run["registers"]), len(run["registers"][0])
    assert (core.warps, core.threads) == shape, f"golden has {shape} warps and threads"

    Clock(dut.clk, CLK_PERIOD_NS, unit="ns").start()
    await core.load(kernel)
    spad_before = await core.scratchpad()
    await core.start()
    await compare_instructions(
        core, [until_endless_loop(w) for w in run["instructions"]]
    )
    await compare_state(core, run, spad_before)
