#!/usr/bin/env python3
import os
import subprocess
from pathlib import Path

cases = (
    "client_replays_257_durable_fragments_and_continues_to_complete_coverage",
    "proactive_status_persists_257_fragments_and_rejects_unearned_progress",
)
result = subprocess.run(
    ["cargo", "test", "--locked", "--all-features", "-p", "rustx", "--lib", "--",
     *cases, "--test-threads=1", "--format=pretty", "--color=never"],
    cwd=Path(__file__).resolve().parents[3], env={**os.environ, "CARGO_BUILD_JOBS": "1"},
    stdout=subprocess.PIPE, text=True, check=False,
)
print(result.stdout, end="")
result.check_returncode()
for case in cases:
    if not any(line.endswith(f"::{case} ... ok") for line in result.stdout.splitlines()):
        raise SystemExit(f"Missing passing regression: {case}")
