"""Check that a live child can return its committed Workflow output."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from rust_witness import run

if __name__ == "__main__":
    run("output", "src/runtime/workflow.rs", "runtime::workflow::tests::live_child_output")
