#!/usr/bin/env python3
"""Runs random kernels on the model and on the RTL, and compares their traces.

    ./run.py [--keep] WORK GROUPS FIRST LAST

WORK is a folder made by build.sh, GROUPS the letters that random_kernel.rs
explains, FIRST and LAST the seeds. The files of a kernel that differs stay in
WORK/runs/GROUPS/SEED, about 1 MB; with --keep, those of every kernel do.
"""

from __future__ import annotations

import argparse
import shutil
import subprocess
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from itertools import zip_longest
from pathlib import Path

ALL_GROUPS = "ajfdmi"
FIELDS = ("warp", "pc", "threads", "register")
SHOWN = 3
"""How many mismatches are printed in full."""


@dataclass
class Result:
    """What the comparison of one kernel found."""

    compared: int = 0
    mismatches: list[tuple[str, str]] = field(default_factory=list)
    """For each warp that differs, its first wrong instruction and how it differs."""


def read_trace(path: Path) -> dict[int, list[list[str]]]:
    """The lines of each warp in order, split into words."""
    warps: dict[int, list[list[str]]] = defaultdict(list)
    for line in path.read_text().splitlines():
        words = line.split()
        # The RTL also says so when an instruction raises no flags.
        if "|" in words:
            end = -1 if words[-1].startswith("@") else len(words)
            if not any(int(word, 16) for word in words[words.index("|") + 1 : end]):
                words[words.index("|") : end] = []
        warps[int(words[0])].append(words)
    return warps


def difference(model: list[str] | None, rtl: list[str] | None) -> str | None:
    """How the RTL's line differs from the model's, or None if it does not."""
    if rtl is None:
        return "the RTL commits nothing more"
    *rtl, cycle = rtl
    if model is None:
        return f"the model is at its end, the RTL commits pc {rtl[1]} {cycle}"
    if model == rtl:
        return None
    n = next(n for n, (m, r) in enumerate(zip_longest(model, rtl)) if m != r)
    ours, theirs = (line[n] if n < len(line) else "nothing" for line in (model, rtl))
    if n < len(FIELDS):
        where = FIELDS[n]
    else:
        active = [t for t in range(32) if int(model[2], 16) >> t & 1]
        flags = n >= len(FIELDS) + len(active)
        where = "flags" if flags else f"thread {active[n - len(FIELDS)]}"
    return f"{where}: model {ours}, RTL {theirs} {cycle}"


def compare(folder: Path) -> Result:
    """Compares the two traces in a kernel's folder, warp by warp."""
    listing = [line.split("// ")[1] for line in (folder / "kernel.hex").read_text().splitlines()]
    model, rtl = read_trace(folder / "model"), read_trace(folder / "rtl")
    result = Result()
    for warp in sorted(model):
        for ours, theirs in zip_longest(model[warp], rtl.get(warp, [])):
            how = difference(ours, theirs)
            if how is not None:
                instruction = listing[int(ours[1], 16) // 4] if ours else "the end"
                result.mismatches.append((instruction, f"warp {warp}: {how}"))
                break
            result.compared += 1
    return result


def run(work: Path, groups: str, seed: int, keep: bool) -> Result:
    """Makes one kernel, runs it on the RTL, and compares."""
    folder = work / "runs" / groups / str(seed)
    folder.mkdir(parents=True, exist_ok=True)
    generator = work / "golden/model/target/release/random_kernel"
    subprocess.run([generator, str(seed), groups, folder], check=True)
    arguments = [f"+image={folder / 'kernel.hex'}", f"+trace={folder / 'rtl'}"]
    with (folder / "sim.log").open("w") as log:
        subprocess.run([work / "sim/sim", *arguments], stdout=log, stderr=log, timeout=120, check=False)
    result = compare(folder)
    if not result.mismatches and not keep:
        shutil.rmtree(folder)
    return result


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--keep", action="store_true")
    parser.add_argument("work", type=Path)
    parser.add_argument("groups")
    parser.add_argument("first", type=int)
    parser.add_argument("last", type=int)
    arguments = parser.parse_args()

    seeds = range(arguments.first, arguments.last + 1)
    with ThreadPoolExecutor(max_workers=8) as pool:
        work, groups = arguments.work.resolve(), arguments.groups
        results = list(pool.map(lambda seed: run(work, groups, seed, arguments.keep), seeds))

    differ = {seed: result for seed, result in zip(seeds, results) if result.mismatches}
    left_out = " ".join(g for g in ALL_GROUPS if g not in groups)
    print(f"groups {groups} (left out: {left_out or 'none'}), seeds {seeds[0]} to {seeds[-1]}")
    print(f"{len(seeds) - len(differ)} kernels agree, {len(differ)} differ")
    print(f"{sum(result.compared for result in results):,} instructions agree, counted once per warp")
    for seed in list(differ)[:SHOWN]:
        instruction, how = differ[seed].mismatches[0]
        print(f"  seed {seed}, {how}\n    {instruction}")
    names = Counter(m[0].split()[1] for result in differ.values() for m in result.mismatches)
    if names:
        print("first mismatch of each warp:", ", ".join(f"{name} {n}" for name, n in names.most_common()))


if __name__ == "__main__":
    main()
