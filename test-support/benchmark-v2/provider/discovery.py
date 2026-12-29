"""Generate discovery-only patches from pinned sources. No working-tree edits."""

import hashlib
import json
import subprocess
import sys
import tempfile
from difflib import unified_diff
from pathlib import Path

from run import HERE, PORT, ROOT

# Inclusive lines on PORT. Keep the other rows of mixed table tests.
REMOVE = {
    "empty-calls": {
        "src/model/assembly.rs": [(729, 746)],
        "src/agent/execution/step/tests.rs": [(95, 199)],
    },
    "overflow": {
        "tests/provider/anthropic.rs": [(770, 790)],
        "tests/provider/openai_chat.rs": [(1220, 1226)],
        "tests/provider/openai_responses.rs": [(1717, 1722)],
        "src/model/adapter/openai/client.rs": [(299, 312)],
        "crates/rustx-types/src/model/error.rs": [(780, 804), (839, 847), (869, 877)],
        "tests/fixtures/m2/anthropic/compatible_context_error.sse": [(1, 4)],
        "tests/fixtures/m2/errors/openai_400_compatible_context.json": [(1, 1)],
    },
    "heartbeat": {
        "src/model/adapter/sse.rs": [(128, 191)],
        "tests/provider/transport.rs": [(9, 10), (21, 22), (24, 24), (51, 216)],
    },
}
PUBLICATION = "src/agent/execution/publication/tests.rs"


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT)


def generate(case):
    patch = b""
    for path, spans in REMOVE[case].items():
        before = git("show", f"{PORT}:{path}").decode().splitlines(keepends=True)
        after = before.copy()
        for start, end in reversed(spans):
            if end > len(after):
                raise ValueError(path)
            del after[start - 1 : end]
        if path == "tests/provider/transport.rs":
            after = [
                s.replace(
                    "{CancellationSignal, ManualMonotonicClock, MonotonicClock as _}", "CancellationSignal"
                )
                for s in after
            ]
        dest = "b/" + path if after else "/dev/null"
        patch += "".join(unified_diff(before, after, "a/" + path, dest)).encode()
    if case == "heartbeat":
        patch += git("diff", "64459ef62", "7f44a687d", "--", PUBLICATION)
    return patch


def main():
    destination = Path(sys.argv[1])
    destination.mkdir(parents=True, exist_ok=True)
    for case, removed in REMOVE.items():
        patch = generate(case)
        paths = list(removed)
        if case == "heartbeat":
            paths.append(PUBLICATION)
        if case == "overflow":
            paths.append("src/model/adapter/anthropic/messages.rs")
        with tempfile.TemporaryDirectory() as tmp:
            for path in paths:
                file = Path(tmp, path)
                file.parent.mkdir(parents=True, exist_ok=True)
                file.write_bytes(git("show", f"{PORT}:{path}"))
            subprocess.run(["git", "apply", "--check"], cwd=tmp, input=patch, check=True)
            subprocess.run(["git", "apply", HERE / f"{case}.patch"], cwd=tmp, check=True)
            subprocess.run(["git", "apply", "--check"], cwd=tmp, input=patch, check=True)
        (destination / f"{case}.discovery.patch").write_bytes(patch)
        print(json.dumps({"case": case, "sha256": hashlib.sha256(patch).hexdigest()}))


if __name__ == "__main__":
    main()
