#!/usr/bin/env python3
"""Run only the synchronization models in the dedicated Loom test build."""

import os
from pathlib import Path
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[1]
MODELS = (
    "signal::loom_parent_cancel_and_child_grant_share_one_gate",
    "runtime::workflow::tests::loom_workflow_output_preserves_the_first_terminal_result",
    "runtime::subagent::registry::agents::loom_resume_activity_stays_visible_until_the_last_guard_drops",
)


def main():
    env = os.environ.copy()
    if flags := env.get("CARGO_ENCODED_RUSTFLAGS"):
        env["CARGO_ENCODED_RUSTFLAGS"] = flags + "\x1f--cfg\x1frustx_loom"
    else:
        env.pop("CARGO_ENCODED_RUSTFLAGS", None)
        env["RUSTFLAGS"] = f"{env.get('RUSTFLAGS', '')} --cfg rustx_loom".strip()
    result = subprocess.run(
        ["cargo", "test", "--locked", "-p", "rustx-process-supervisor", "-p", "rustx",
         "--lib", "--", "--exact", "--format=pretty", "--color=never", *MODELS],
        cwd=ROOT, env=env, stdout=subprocess.PIPE, text=True,
    )
    sys.stdout.write(result.stdout)
    if result.returncode:
        raise SystemExit(result.returncode)
    # Cargo accepts a filter that matched no tests.
    for model in MODELS:
        if f"test {model} ... ok" not in result.stdout.splitlines():
            raise SystemExit(f"Missing passing Loom model: {model}")


if __name__ == "__main__":
    main()
