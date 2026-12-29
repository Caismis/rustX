"""Check ownership after a late job binding conflict."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from rust_witness import run

if __name__ == "__main__":
    run(
        "bootstrap",
        "src/runtime/conversation_runtime/bootstrap/tests.rs",
        "runtime::conversation_runtime::bootstrap::tests::bootstrap_claims_after_job_conflict",
    )
