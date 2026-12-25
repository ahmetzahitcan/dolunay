"""The golden model, from Python."""

import functools
import json
import subprocess
import tempfile
from pathlib import Path
from typing import Any

MODEL = Path(__file__).resolve().parent.parent / "model"


def run(image: bytes, budget: int, instructions: bool = False, input: bytes = b"") -> dict[str, Any]:
    """Runs a flat binary on the model, for at most `budget` instructions on
    each warp, with `input` in main memory from address 0, and returns the
    observation (../CONTRACT.md §4). It shows what each instruction wrote only
    if `instructions` is true."""
    options = ["--instructions"] if instructions else []
    with tempfile.NamedTemporaryFile() as file:
        file.write(input)
        file.flush()
        command = [_command(), "/dev/stdin", str(budget), file.name, *options]
        done = subprocess.run(command, input=image, capture_output=True)
    if done.returncode not in (0, 1):  # 1 is a run that ended as illegal or timeout
        raise RuntimeError(done.stderr.decode())
    return json.loads(done.stdout)


@functools.cache
def _command() -> Path:
    """Builds the model, so that Python never runs an older one than its code."""
    target = MODEL / "target"
    options = ["--release", "--quiet", "--manifest-path", MODEL / "Cargo.toml", "--target-dir", target]
    subprocess.run(["cargo", "build", *options], check=True)
    return target / "release" / "dolunay"
