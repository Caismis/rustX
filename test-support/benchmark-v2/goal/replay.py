"""Replay interruption with and without an edit to the adopted Goal."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from rust_witness import run

if __name__ == "__main__":
    run(
        "goal",
        "tests/scripted/extensions/mod.rs",
        "scripted_suites::extensions::goal366_live_interrupt_respects_adopted_revision",
    )
