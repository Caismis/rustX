from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import rust_witness

rust_witness.run(
    "binding",
    "src/agent/execution/tools/tests.rs",
    "agent::execution::tools::tests::binding_witness",
)
