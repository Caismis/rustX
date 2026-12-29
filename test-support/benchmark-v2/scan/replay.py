"""Check which worker accepts a read submitted during publication."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from rust_witness import run

if __name__ == "__main__":
    run(
        "scan",
        "src/local_runtime/session_runtime_manager/schedule.rs",
        "local_runtime::session_runtime_manager::schedule::scan_capacity_at_publication",
    )
