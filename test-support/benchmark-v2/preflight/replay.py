"""Exercise concurrent siblings across a rejected tool slot."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from rust_witness import run

if __name__ == "__main__":
    run(
        "preflight",
        "tests/scripted/agent/tool_scheduling.rs",
        "scripted_suites::agent::tool_scheduling::rejected_call_between_siblings",
    )
