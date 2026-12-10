#!/usr/bin/env python3
"""Time production list-directory RPCs over an authenticated Unix pair."""

import argparse
import json
import os
from pathlib import Path
import subprocess


REPO = Path(__file__).resolve().parents[2]
MARKER = "rustx-browse-benchmark "


def measure(path, name_filter, samples):
    environment = os.environ.copy()
    environment.update(RUSTX_BROWSE_BENCH_PATH=str(path), RUSTX_BROWSE_BENCH_SAMPLES=str(samples))
    environment.pop("RUSTX_BROWSE_BENCH_FILTER", None)
    if name_filter is not None:
        environment["RUSTX_BROWSE_BENCH_FILTER"] = name_filter
    run = subprocess.run(
        ["cargo", "test", "-p", "rustx-execution-client", "--all-features", "--locked",
         "--test", "bootstrap", "machine_contract::measure_machine_directory_rpc", "--",
         "--exact", "--ignored", "--nocapture"],
        check=True, cwd=REPO, env=environment, stdout=subprocess.PIPE, text=True,
    )
    for line in run.stdout.splitlines():
        _, marker, sample = line.partition(MARKER)
        if marker:
            return json.loads(sample)
    raise RuntimeError(f"benchmark did not return a sample for {path}\n{run.stdout}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("paths", type=Path, nargs="+", help="directories to browse")
    parser.add_argument("--filter", help="case-insensitive name substring")
    parser.add_argument("--samples", type=int, default=120)
    parser.add_argument("--out", type=Path, help="write JSON samples to this file")
    args = parser.parse_args()
    if args.samples < 1:
        parser.error("--samples must be positive")
    revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=REPO, text=True).strip()
    output = json.dumps({
        "revision": revision,
        "transport": "paired Unix execution protocol",
        "cases": [measure(path.absolute(), args.filter, args.samples) for path in args.paths],
    }, indent=2)
    if args.out:
        args.out.write_text(output + "\n", encoding="utf-8")
    else:
        print(output)


if __name__ == "__main__":
    main()
