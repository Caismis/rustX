import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from rust_witness import run

if __name__ == "__main__":
    run(
        "redirects",
        ("src/runtime/permission/bash.rs", "src/runtime/permission/bash/mod.rs"),
        "runtime::permission::bash::redirect_witness::socket_paths",
    )
