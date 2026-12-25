"""Run with `python3 -m unittest` in this directory."""

import unittest

import golden


class Run(unittest.TestCase):
    def test_a_run_comes_back_parsed(self) -> None:
        program = [0x0070_0293, 0x0000_000B]  # addi x5, x0, 7; wdone (spec/ISA.md §4)
        image = b"".join(word.to_bytes(4, "little") for word in program)

        run = golden.run(image, 10, instructions=True, input=bytes([1, 2, 3, 4]))
        self.assertEqual(run["termination"], "all-wdone")
        everyone = list(range(32))
        for warp in run["instructions"]:
            self.assertEqual(warp, [
                {"pc": 0, "threads": everyone, "x5": [7] * 32},
                {"pc": 4, "threads": everyone},
            ])
        self.assertEqual(len(run["registers"]), len(run["instructions"]))
        self.assertEqual(run["registers"][0][0]["x5"], 7)
        self.assertEqual(run["main"], [{"address": 0, "bytes": [1, 2, 3, 4, *[None] * 12]}])

        self.assertEqual(golden.run(image, 1)["termination"], "timeout")

    def test_a_run_that_cannot_start_raises(self) -> None:
        with self.assertRaisesRegex(RuntimeError, "has 100000 bytes"):
            golden.run(bytes(100_000), 10)


if __name__ == "__main__":
    unittest.main()
