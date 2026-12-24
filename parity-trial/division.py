#!/usr/bin/env python3
"""Checks every fdiv.s and fsqrt.s of a run against exact arithmetic.

    ./division.py WORK/runs/GROUPS

The right answer is computed here with integers and fractions, so neither the
model nor the RTL is trusted. The run must have used --keep, or only kernels
that differ would count, and GROUPS must have d, and i: then every value that
an operand can have is in the trace. Of each warp, everything up to its first
mismatch counts. Special operands are left out: zeros, infinities, NaNs, and
the roots of negative numbers. So are results too large for a float.
"""

from __future__ import annotations

import sys
from collections import Counter
from fractions import Fraction
from math import isqrt
from pathlib import Path

from run import read_trace

FDIV, FSQRT = 0x0C, 0x2C
NEAREST, DOWN, UP, NEAREST_AWAY = "nearest", "toward zero", "away from zero", "nearest, ties away"


def value_of(bits: int) -> Fraction | None:
    """The value of a float, or None for zeros, infinities and NaNs."""
    exponent, mantissa = bits >> 23 & 255, bits & 0x7FFFFF
    if exponent == 255 or (exponent == 0 and mantissa == 0):
        return None
    mantissa |= 0x800000 if exponent else 0
    value = mantissa * Fraction(2) ** (max(exponent, 1) - 150)
    return -value if bits >> 31 else value


def rounded(square: Fraction, rounding: str) -> tuple[int, bool]:
    """The float nearest to the root of `square`, without its sign, and whether it is inexact.

    A quotient comes in squared as well, so that one function does both.
    """
    # The exponent for which the mantissa has 24 bits, or that of a subnormal.
    size = (square.numerator.bit_length() - square.denominator.bit_length()) // 2
    exponent = max(size - 25, -149)
    while square >= Fraction(4) ** (exponent + 24):
        exponent += 1
    scaled = square / Fraction(4) ** exponent
    mantissa = isqrt(scaled.numerator // scaled.denominator)
    inexact = mantissa * mantissa != scaled
    half = (mantissa + Fraction(1, 2)) ** 2
    up = {
        DOWN: False,
        UP: inexact,
        NEAREST: scaled > half or (scaled == half and mantissa % 2 == 1),
        NEAREST_AWAY: scaled >= half,
    }[rounding]
    mantissa += up
    if mantissa == 1 << 24:
        mantissa, exponent = mantissa >> 1, exponent + 1
    return (mantissa if mantissa < 1 << 23 else (exponent + 150 << 23) + (mantissa - (1 << 23))), inexact


def main() -> None:
    right, wrong = Counter(), Counter()
    for folder in Path(sys.argv[1]).iterdir():
        words = [int(line.split()[0], 16) for line in (folder / "kernel.hex").read_text().splitlines()]
        model, rtl = read_trace(folder / "model"), read_trace(folder / "rtl")
        for warp, lines in model.items():
            registers: dict[str, list[int]] = {}
            for ours, theirs in zip(lines, rtl.get(warp, [])):
                word = words[int(ours[1], 16) // 4]
                if word & 0x7F == 0x53 and word >> 25 in (FDIV, FSQRT):
                    first = registers[f"f{word >> 15 & 31}"]
                    second = registers[f"f{word >> 20 & 31}"] if word >> 25 == FDIV else [0x3F800000] * 32
                    check(word, first, second, ours, theirs, right, wrong)
                if ours != theirs[:-1]:
                    break
                if ours[3].startswith("f"):
                    registers[ours[3]] = [int(value, 16) for value in ours[4:36]]
    for what, n in right.items():
        print(f"{n:8,} {what}")
    print("where the RTL's value is wrong:")
    for what, n in wrong.most_common():
        print(f"{n:8,} {what}")


def check(
    word: int, first: list[int], second: list[int], ours: list[str], theirs: list[str], right: Counter, wrong: Counter
) -> None:
    """Judges one instruction, thread by thread."""
    root = word >> 25 == FSQRT
    for thread in range(32):
        a, b = value_of(first[thread]), value_of(second[thread])
        if a is None or b is None or (root and a < 0):
            continue
        negative = not root and (a < 0) != (b < 0)
        square = a if root else (a / b) ** 2
        if square >= Fraction(4) ** 128:
            continue  # too large for a float
        asked = {
            0: NEAREST, 1: DOWN, 2: UP if negative else DOWN, 3: DOWN if negative else UP, 4: NEAREST_AWAY, 7: NEAREST
        }[word >> 12 & 7]  # fmt: skip
        bits, inexact = rounded(square, asked)
        bits |= negative << 31
        right["results checked"] += 1
        for name, line in (("the model", ours), ("the RTL", theirs)):
            flags = int(line[37 + thread], 16) if "|" in line else 0
            right[f"values right in {name}"] += int(line[4 + thread], 16) == bits
            right[f"inexact flags right in {name}"] += (flags & 1) == inexact
        got = int(theirs[4 + thread], 16)
        if got != bits:
            others = [r for r in (DOWN, UP) if rounded(square, r)[0] | negative << 31 == got]
            wrong[f"asked to round {asked}, rounded {others[0] if others else 'like nothing known'}"] += 1


if __name__ == "__main__":
    main()
