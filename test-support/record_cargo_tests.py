"""Keep Cargo's build receipts while running the selected tests normally."""

import os
from pathlib import Path
import sys

from prepare_native_tests import prepare, run_cargo_json, write_receipt


if __name__ == "__main__":
    if sys.argv[1:4] != ["--", "cargo", "test"]:
        sys.exit("expected -- cargo test ...")
    if '--no-run' in sys.argv:
        prepare(sys.argv, include_companions=False)
    else:
        log = Path(os.environ['RUSTX_PREPARED_JSON_OUT']).with_suffix('.log')
        records = run_cargo_json(['cargo', 'test', '--message-format=json', *sys.argv[4:]],
                                 Path.cwd(), test_output=log)
        write_receipt(records)
