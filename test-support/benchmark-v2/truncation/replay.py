"""Replay the pre-redesign UTF-8 cutoff. No compatible current fault port exists."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from rust_witness import run

if __name__ == "__main__":
    run(
        "truncation",
        "src/runtime/permission/review.rs",
        "runtime::permission::review::review_multibyte_boundary",
    )
