"""Replay caller cancellation before the ownership append of a resumed Agent."""

import difflib
import json
import os
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from rust_witness import PORT, digest, revisions

SOURCE = "tests/subagent/continuation.rs"
ARMS = revisions("resume")
PATCH = {"affected": "affected.patch", "reference": "reference.patch", "fault": "port.patch", "clean": "port.patch"}
TEST = {
    "affected": "end_to_end::continuation::resume_cancel",
    "reference": "end_to_end::continuation::resume_cancel",
    "fault": "end_to_end::continuation::resume_cancel_415",
    "clean": "end_to_end::continuation::resume_cancel_415",
}


def show(revision, path):
    return subprocess.check_output(["git", "show", f"{revision}:{path}"])


def executed(side):
    """Digest of the patch as executed with three context lines and blank context lines intact."""
    patch = HERE / PATCH[side]
    names = [line[6:] for line in patch.read_text().splitlines() if line.startswith("--- a/")]
    with tempfile.TemporaryDirectory() as tmp:
        before = {}
        for name in names:
            path = Path(tmp) / name
            path.parent.mkdir(parents=True, exist_ok=True)
            before[name] = show(ARMS[side], name).decode()
            path.write_text(before[name])
        subprocess.run(["git", "apply", patch], cwd=tmp, check=True)
        lines = []
        for name in names:
            lines.extend(difflib.unified_diff(
                before[name].splitlines(True), (Path(tmp) / name).read_text().splitlines(True),
                "a/" + name, "b/" + name,
            ))
    return digest("".join(lines).encode())


def history(side, log):
    events = re.findall(r"^pid=(\d+) (.*)$", log, re.MULTILINE)
    starts = [(pid, event) for pid, event in events if event.startswith("start frame=")]
    assert len(starts) == 2 and starts[0][0] != starts[1][0]
    assert starts[0][1].startswith('start frame=Some(Delegate(DelegationFrame { task: "count the workspace files"')
    order = [event.split(" thread=")[0] for _, event in events]
    gate = order.index("before append caller=false child=false")
    assert order[gate:gate + 4] == [
        "before append caller=false child=false",
        "before release caller=true child=true",
        "ownership append ok=true",
        starts[1][1],
    ]
    assert order[gate - 1].startswith("resume ") and "origin=MessageTool" in order[gate - 1]
    delivered = side == "affected"
    frame = 'start frame=Some(Delegate(DelegationFrame { task: "CONTINUE-411"' if delivered else (
        "start frame=Some(Cancel { reason: Some(ParentCancelled) })"
    )
    assert starts[1][1].startswith(frame)
    assert order.count("provider received resume") == int(delivered)
    assert f"resumed requests={int(delivered)} history={str(delivered).lower()}" in log
    terminal = "Succeeded" if delivered else "Cancelled"
    assert re.search(rf"^agent=AgentId\(.*\) state=Inactive terminal={terminal}$", log, re.MULTILINE)
    assert log.count("panicked at") == int(delivered)
    if delivered:
        assert "assertion failed: frames[1].contains(\"Some(Cancel\") && requests.is_empty()" in log


def port(side, log):
    events = re.findall(r"^(\d+) (.*)$", log, re.MULTILINE)
    ready = [(pid, event) for pid, event in events if event.startswith("ready ")]
    assert len(ready) == 2 and ready[0][0] != ready[1][0]
    agent = re.search(r"^agent=(AgentId\(\S+\)) first=(SubagentId\(\S+\)) resumed=(SubagentId\(\S+\)) ", log, re.MULTILINE)
    assert agent and ready[0][1] == f"ready {agent[2]}" and ready[1][1] == f"ready {agent[3]}"
    gate = f"propagated {agent[1]} {agent[3]}"
    assert [event for _, event in events].count(gate) == 1

    def frames(pid):
        own = [event for p, event in events if p == pid]
        return own[own.index(next(e for e in own if e.startswith("ready "))) + 1:]

    assert frames(ready[0][0])[0] == "Delegate"
    delivered = side == "fault"
    first = "Delegate" if delivered else "Cancel Some(ParentCancelled)"
    assert frames(ready[1][0])[0] == first
    assert f"shutdown=exit status: 0 child_requests={1 + delivered} provider_resume={int(delivered)}" in log
    settlement = "Succeeded" if delivered else "Cancelled"
    assert f"state=Inactive settlement={settlement}" in log
    assert log.count("panicked at") == int(delivered)
    if delivered:
        assert re.search(
            r"assertion `left == right` failed: cancelled resume reached provider\n  left: 1\n right: 0", log
        )


def check(row):
    side, step = row["side"], row["step"]
    rev = ARMS[side]
    assert row["revision"] == rev
    for path in ("Cargo.lock", SOURCE):
        assert row[path] == digest(show(rev, path))
    assert row["patch"] == executed(side)
    assert row.get("fault") == (digest((HERE / "fault.patch").read_bytes()) if side == "fault" else None)
    assert row["toolchain"] == ("1.100.0" if rev == PORT else "1.98.1")
    log = row["log"]
    assert digest(log.encode()) == row["output"]
    command = row["command"]
    assert command[command.index("cargo"):][:3] == ["cargo", "test", "--offline"]
    assert "--locked" in command and command[command.index("--test") + 1] == "subagent"
    if not step:
        assert row["exit"] == 0 and "--no-run" in command
        assert re.search(r"^  Executable tests/subagent/main\.rs ", log, re.MULTILINE)
        return
    assert {TEST[side], TEST[side].rsplit("::", 1)[1]} & set(command) and "--nocapture" in command
    faulty = side in ("affected", "fault")
    assert row["exit"] == (101 if faulty else 0)
    assert "running 1 test" in log
    assert f"test {TEST[side]} ... {'FAILED' if faulty else 'ok'}" in log
    (history if rev != PORT else port)(side, log)


def replay(out, side):
    rev = ARMS[side]
    src = out / side
    src.mkdir(parents=True)
    with subprocess.Popen(["git", "archive", rev], stdout=subprocess.PIPE) as archive:
        subprocess.run(["tar", "-xm", "-C", src], stdin=archive.stdout, check=True)
        assert archive.wait() == 0
    meta = {path: digest((src / path).read_bytes()) for path in ("Cargo.lock", SOURCE)}
    patches = [PATCH[side], *(["fault.patch"] if side == "fault" else [])]
    for name in patches:
        subprocess.run(["git", "apply", HERE / name], cwd=src, check=True)
    toolchain = "1.100.0" if rev == PORT else "1.98.1"
    env = dict(os.environ, CARGO_BUILD_JOBS="4", CARGO_INCREMENTAL="0", CARGO_PROFILE_TEST_DEBUG="0",
               RUSTUP_TOOLCHAIN=toolchain)
    env["CARGO_TARGET_DIR"] = str(Path(env.get("CARGO_TARGET_DIR", out / "target")).resolve())
    trace = src / ("resume.trace" if rev == PORT else "trace")
    if rev == PORT:
        # The port parent requires the companion binaries beside the server.
        stage = ["cargo", "build", "--offline", "--locked", "-j4", "--profile", "test", "--bins",
                 "-p", "rustx-execution-client", "-p", "rustx-process-supervisor", "-p", "rustx-code-mode-worker"]
        with (out / f"{side}-stage.log").open("wb") as log:
            subprocess.run(["timeout", "1200", *stage], cwd=src, env=env, stdout=log,
                           stderr=subprocess.STDOUT, check=True)
    for step in range(3):
        command = ["cargo", "test", "--offline", "--locked", "-j4", "--test", "subagent"]
        command += ["--", "--exact", TEST[side], "--nocapture"] if step else ["--no-run"]
        rss = out / f"{side}-{step}.rss"
        start = time.monotonic()
        result = subprocess.run(["/usr/bin/time", "-q", "-o", rss, "-f", "%M", "timeout", "1200", *command],
                                cwd=src, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, check=False)
        elapsed = time.monotonic() - start
        (out / f"{side}-{step}.log").write_bytes(result.stdout)
        if trace.exists():
            trace.rename(out / f"{side}-{step}.trace")
        row = dict(meta, side=side, revision=rev, step=step, command=command, toolchain=toolchain,
                   patch=executed(side), fault=digest((HERE / "fault.patch").read_bytes()) if side == "fault" else None,
                   exit=result.returncode, seconds=round(elapsed, 3), peak_kib=int(rss.read_text()),
                   output=digest(result.stdout), log=result.stdout.decode())
        with (out / "runs.jsonl").open("a") as stream:
            print(json.dumps(row), file=stream)
        print(side, step, result.returncode, flush=True)
        if not step and result.returncode:
            raise SystemExit(result.returncode)


def earlier():
    """Audit the earlier trial, where cancellation followed the ownership append."""
    folder = HERE / "earlier"
    patch = folder / "history.patch"
    records = iter(map(json.loads, (folder / "runs.jsonl").read_text().splitlines()))
    # Both histories recorded the digest of the original patch on the affected revision.
    names = [line[6:] for line in patch.read_text().splitlines() if line.startswith("--- a/")]
    with tempfile.TemporaryDirectory() as tmp:
        before = {}
        for name in names:
            path = Path(tmp) / name
            path.parent.mkdir(parents=True, exist_ok=True)
            before[name] = show(ARMS["affected"], name).decode()
            path.write_text(before[name])
        subprocess.run(["git", "apply", patch], cwd=tmp, check=True)
        original = "".join(
            line for name in names for line in difflib.unified_diff(
                before[name].splitlines(True), (Path(tmp) / name).read_text().splitlines(True),
                "a/" + name, "b/" + name, n=2,
            )
        )
    for side, reply in (("affected", "InvalidState"), ("reference", "AgentNotDelivered")):
        rev = ARMS[side]
        for step in range(3):
            row = next(records)
            assert (row["side"], row["revision"], row["step"]) == (side, rev, step)
            assert row["patch"] == digest(original.encode()) and row["exit"] == 0
            log = row["log"]
            if not step:
                assert "Executable tests/subagent/main.rs" in log
                continue
            assert "running 1 test" in log and "test end_to_end::continuation::resume_cancel ... ok" in log
            events = re.findall(r"^pid=(\d+) (.*)$", log, re.MULTILINE)
            assert [event for _, event in events] == [
                "child received Delegate", "cancel committed before driver release", "child received Cancel",
            ]
            assert len({pid for pid, _ in events}) == 3
            assert f"error: Some({reply} " in log
            assert "activation_state: Cancelled" in log and "model_requests: 0," in log
    assert next(records, None) is None


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Enable assertions for replay")
    if len(sys.argv) > 1:
        out = Path(sys.argv[1]).resolve()
        for side in sys.argv[2:] or ARMS:
            replay(out, side)
        raise SystemExit(0)
    earlier()
    rows = [json.loads(line) for line in (HERE / "runs.jsonl").read_text().splitlines()]
    for row, pair in zip(rows, ((side, step) for side in ARMS for step in range(3)), strict=True):
        assert (row["side"], row["step"]) == pair
        check(row)
    print("Verified 4 earlier resume observations and 8 caller-cancellation observations. No owner score inferred.")
