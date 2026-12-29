"""Record a build-only receipt for the root or extracted workspace tests."""

from pathlib import Path
import sys

from prepare_native_tests import prepare, run_cargo_json, write_receipt


if __name__ == '__main__':
    command = sys.argv[2:]
    if sys.argv[1:4] != ['--', 'cargo', 'test'] or '--no-run' not in command:
        sys.exit('expected -- cargo test ... --no-run')
    if '--workspace' in command:
        records = run_cargo_json([*command, '--message-format=json'], Path.cwd())
        write_receipt(records, command)
    else:
        prepare(sys.argv, include_companions=False)
