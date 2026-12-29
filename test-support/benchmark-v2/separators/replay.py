import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from rust_witness import run

if __name__ == "__main__":
    run(
        "separators",
        "src/runtime/permission/bash.rs",
        "runtime::permission::bash::separator_witness::destructive_tail",
    )
