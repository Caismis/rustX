"""Keep Cargo's build receipts while running the selected tests normally."""

import json
import os
from pathlib import Path
import re
import sys

from prepare_native_tests import run_cargo_json, write_receipt


def successful_tests(output: str) -> list[str]:
    return re.findall(r"^test (\S+) \.\.\. ok$", output, re.MULTILINE)


if __name__ == "__main__":
    if sys.argv[1:4] != ["--", "cargo", "test"]:
        sys.exit("expected -- cargo test ...")
    output = []
    records = run_cargo_json(["cargo", "test", "--message-format=json", *sys.argv[4:]],
                             Path.cwd(), test_output=output)
    write_receipt(records)
    if path := os.getenv("RUSTX_TEST_INVENTORY_OUT"):
        passed = successful_tests("\n".join(output))
        if not passed:
            sys.exit("No passed tests found in the workspace member run")
        Path(path).write_text(json.dumps({"runnable": passed}))
