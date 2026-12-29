"""Read a disk-backed schedule through the historical read-only API."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from rust_witness import run

if __name__ == "__main__":
    run(
        "schedule-read",
        "crates/rustx-durable/src/sqlite/schedule/tests.rs",
        "sqlite::schedule::tests::reopen_schedule_read_only",
    )
