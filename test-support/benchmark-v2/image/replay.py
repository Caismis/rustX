from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import rust_witness

rust_witness.run(
    "image",
    "src/runtime_client/trace/tests.rs",
    "runtime_client::trace::tests::image_reconnect::reconnect",
)
