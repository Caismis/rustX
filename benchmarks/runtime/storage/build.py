import shutil
import sys
from pathlib import Path

from prepare_native_tests import prepare


def build(output):
    output.mkdir(parents=True)
    binaries, harnesses = prepare(
        [
            __file__,
            "--",
            "cargo",
            "test",
            "-p",
            "rustx",
            "--all-features",
            "--locked",
            "--no-run",
            "--lib",
            "--test",
            "conformance",
        ]
    )
    for name in ("rustx", "conformance"):
        (harness,) = [path for path in harnesses if path.name.startswith(name + "-")]
        directory = output / name
        directory.mkdir()
        shutil.copy2(harness, directory / "tests")
        for binary in binaries.values():
            shutil.copy2(binary, directory)


if __name__ == "__main__":
    build(Path(sys.argv[1]))
