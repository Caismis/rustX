import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from rust_witness import run

if __name__ == "__main__":
    run(
        "reminders",
        "tests/scripted/agent/lifecycle.rs",
        "scripted_suites::agent::lifecycle::permission_mode_in_committed_history",
    )
