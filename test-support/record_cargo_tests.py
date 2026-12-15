"""Keep Cargo's build receipts while running the selected tests normally."""

from pathlib import Path
import sys

from prepare_native_tests import run_cargo_json, write_receipt


if __name__ == "__main__":
    if sys.argv[1:4] != ["--", "cargo", "test"]:
        sys.exit("expected -- cargo test ...")
    records = run_cargo_json(["cargo", "test", "--message-format=json", *sys.argv[4:]],
                             Path.cwd(), running_tests=True)
    write_receipt(records)
