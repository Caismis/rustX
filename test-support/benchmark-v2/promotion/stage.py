"""Stage the delayed Client beside the exact test executable Cargo reports."""

import json
import os
import shutil
import subprocess
from pathlib import Path

subprocess.run(["cargo", "build", "--locked", "--profile", "test", "-p", "rustx-execution-client", "-p", "rustx-process-supervisor", "--bins"], check=True)
result = subprocess.run(
    ["cargo", "test", "--locked", "-p", "rustx", "--lib", "--no-run", "--message-format=json-render-diagnostics"],
    stdout=subprocess.PIPE,
    check=True,
)
[test] = [item["executable"] for item in map(json.loads, result.stdout.splitlines()) if item.get("executable")]
for binary in ("rustx-execution-client", "bash-supervisor"):
    shutil.copy2(Path(os.environ["CARGO_TARGET_DIR"]) / "debug" / binary, Path(test).parent)
