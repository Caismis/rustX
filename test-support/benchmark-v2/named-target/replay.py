import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from rust_witness import run

if __name__ == "__main__":
    run("named-target", "src/tools/native/mod.rs", "tools::native::target_specific_policy")
