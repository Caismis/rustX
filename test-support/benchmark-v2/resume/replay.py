import difflib
import json
import re
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from rust_witness import digest
from verify import git, require, rows


def original_digest(revision):
    patch = HERE / "history.patch"
    paths = [line[6:] for line in patch.read_text().splitlines() if line.startswith("--- a/")]
    with tempfile.TemporaryDirectory() as tmp:
        before = {}
        for name in paths:
            path = Path(tmp) / name
            path.parent.mkdir(parents=True, exist_ok=True)
            before[name] = git("show", f"{revision}:{name}")
            path.write_bytes(before[name])
        subprocess.run(["git", "apply", patch], cwd=tmp, check=True)
        original = []
        for name in paths:
            original.extend(difflib.unified_diff(
                before[name].decode().splitlines(True), (Path(tmp) / name).read_text().splitlines(True),
                "a/" + name, "b/" + name, n=2,
            ))
    return digest("".join(original).encode())


if __name__ == "__main__":
    case = next(row for row in rows("public.tsv") if row["case"] == "resume")
    records = iter(map(json.loads, (HERE / "runs.jsonl").read_text().splitlines()))
    patch = original_digest(case["affected"])
    for side, reply in (("affected", "InvalidState"), ("reference", "AgentNotDelivered")):
        for step in range(3):
            row = next(records)
            require((row["side"], row["revision"], row["step"]) == (side, case[side], step), side)
            require(row["patch"] == patch and row["exit"] == 0, side)
            log = row["log"]
            if not step:
                require("Executable tests/subagent/main.rs" in log, side)
                continue
            require("running 1 test" in log and "test end_to_end::continuation::resume_cancel ... ok" in log, side)
            events = re.findall(r"^pid=(\d+) (.*)$", log, re.MULTILINE)
            require([event for _, event in events] == [
                "child received Delegate", "cancel committed before driver release", "child received Cancel",
            ], side)
            require(len({pid for pid, _ in events}) == 3, side)
            require(f"error: Some({reply} " in log, side)
            require("activation_state: Cancelled" in log and "model_requests: 0," in log, side)
    require(next(records, None) is None, "extra resume record")
    print("Verified four native resume observations. No delivery after cancellation.")
