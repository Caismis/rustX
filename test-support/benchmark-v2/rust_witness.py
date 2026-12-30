"""Run a Rust witness in the owner module on registered revisions."""

import csv
import fcntl
import hashlib
import json
import os
import random
import re
import subprocess
import sys
import time
from pathlib import Path

from ownership.run import lean

HERE = Path(__file__).resolve().parent
HISTORY_ONLY = {"truncation", "output", "schedule-read", "transfer", "separators", "binding"}
PORT = "4866c45d9e26d769e00d88c6209aa8dd865e6d86"


def located(source, rev):
    return source[rev == PORT] if isinstance(source, tuple) else source


def digest(content):
    return hashlib.sha256(content).hexdigest()


def observe(case, side, log, status, test):
    faulty = side in ("affected", "fault") and case not in ("output", "schedule-read")
    assert "running 1 test" in log
    assert status == (101 if faulty else 0)
    assert f"test {test} ... {'FAILED' if faulty else 'ok'}" in log
    if case == "truncation":
        assert "PROMPT complete at 8188" in log
        if faulty:
            assert "byte index 8192" in log and "界" in log and "PROMPT complete at 8191" not in log
        else:
            assert "PROMPT complete at 8191" in log
    elif case == "output":
        for cancelled in ("false", "true"):
            assert f"OUTPUT late_cancel={cancelled} committed=true returned=true" in log
    elif case == "schedule-read":
        temporary = "true" if side == "affected" else "false"
        assert f"SCHEDULE read_only=true summary=true item=true temporary={temporary}" in log
    elif case == "goal":
        conversation = "conv_36600000-0000-7000-8000-000000000001"
        common = f'cancelled=AttemptId("{conversation}-attempt-0") settled=true requests=1 id=goal-1 adopted=2'
        edited = "Paused@4" if faulty else "Active@3"
        assert [line for line in log.splitlines() if line.startswith("goal366 ")] == [
            f"goal366 edit=false {common} before=2 accepted=Paused@3 settled_goal=Paused@3 rounds=1",
            f"goal366 edit=true {common} before=3 accepted={edited} settled_goal={edited} rounds=1",
        ]
        assert log.count("panicked at") == int(faulty)
        if faulty:
            def snapshot(revision, phase):
                return (
                    rf'GoalSnapshot {{ reference: GoalRef {{ id: "goal-1", revision: {revision} }}, '
                    rf'objective: "Verify the revised objective", phase: {phase}, '
                    r'(?:activation: (?:Armed|Disarmed), )?blocked_reason: None, '
                    r'autonomous_round_budget: 3, autonomous_rounds_consumed: 1, origin: RuntimeControl, '
                    rf'last_round_message_id: Some\(MessageId\("{conversation}-inbound-1"\)\) }}'
                )

            assert re.search(
                rf"^thread '{re.escape(test)}' (?:\(\d+\) )?panicked at .*tests/scripted/extensions/mod\.rs:\d+:\d+:\n"
                r"assertion `left == right` failed\n"
                rf"  left: {snapshot(4, 'Paused')}\n right: {snapshot(3, 'Active')}$",
                log,
                re.MULTILINE,
            )
    elif case == "image":
        control = "IMAGE edge=8 checkpoint=current"
        heavy = "IMAGE edge=435 checkpoint=current"
        before, after = log.split(control)
        first = re.findall(r"IMAGE reattached frontier=(\d+)", before)
        assert len(first) == 1 and re.findall(r"IMAGE reattached frontier=(\d+)", after) == first
        assert (heavy in after) == (not faulty)
        assert log.count("panicked at") == int(faulty)
        error = 'ObservationUnavailable { message: "checkpoint auxiliary audit deadline exhausted" }'
        assert (error in after) == faulty
    elif case == "bootstrap":
        bound = "true" if faulty else "false"
        assert f"BOOTSTRAP job conflict tools={bound} capability={bound}" in log
    elif case == "schema":
        assert "QUESTION accepted=true" in log
        expected = "path=false echoed=true" if faulty else "path=true echoed=false"
        assert f"QUESTION rejected=true {expected}" in log
    elif case == "transfer":
        assert "TRANSFER owner_selected=true copied=false" in log
        expected = "false" if faulty else "true"
        assert f"TRANSFER owner_selected=false copied={expected}" in log
    elif case == "named-target":
        for restricted, sibling in (("reader", "writer"), ("writer", "reader")):
            assert f"TARGET restricted={restricted} requested={restricted} decision=Deny" in log
            expected = "Deny" if faulty else "Default"
            assert f"TARGET restricted={restricted} requested={sibling} decision={expected}" in log
    elif case == "reminders":
        assert "REMINDER consumed=true system=false history=0" in log
        expected = "system=true history=0" if faulty else "system=false history=1"
        assert f"REMINDER consumed=false {expected}" in log
    elif case == "failure":
        assert "BATCH cancel=true reject=false committed=true failure=None" in log
        assert "BATCH cancel=false reject=true committed=false failure=Some(CanonicalCommit)" in log
        expected = "None" if faulty else "Some(CanonicalCommit)"
        assert f"BATCH cancel=true reject=true committed=false failure={expected}" in log
    elif case == "promotion":
        match = re.search(r"PROMOTION accepted=1 active=1 pending=(true|false) elapsed_ms=(\d+)", log)
        assert match and (match[1] == "false") == faulty
        assert (int(match[2]) >= 2000) == faulty
        assert log.count("panicked at") == int(faulty)
        assert ("preview stalled promotion" in log) == faulty
    elif case == "preflight":
        assert "SIBLING rejected=false dispatched_before_release=1 final=complete" in log
        expected = 0 if faulty else 1
        assert f"SIBLING rejected=true dispatched_before_release={expected} final=complete" in log
    elif case == "separators":
        assert 'SEPARATOR command="pwd" readonly=true' in log
        assert 'SEPARATOR command="true && rm -rf /" readonly=false' in log
        for command in (r"pwd\nrm -rf /", r"pwd\r\nrm -rf /", "pwd & rm -rf /"):
            assert f'SEPARATOR command="{command}" readonly={str(faulty).lower()}' in log
    elif case == "redirects":
        assert 'REDIRECT command="cat README.md" readonly=true' in log
        assert 'REDIRECT command="echo hi > file" readonly=false' in log
        for command in ("cat /dev/tcp/127.0.0.1/80", "head /dev/udp/127.0.0.1/53", "cat < /dev/tcp/127.0.0.1/80"):
            assert f'REDIRECT command="{command}" readonly={str(faulty).lower()}' in log
    elif case == "binding":
        assert 'BINDING swapped=false status=success outside=untouched plan="binding plan\\n"' in log
        expected = "success outside=written" if faulty else "failed outside=untouched"
        assert f"BINDING swapped=true status={expected} plan=symlink" in log
        assert ("authorized PLAN.md write reached another file" in log) == faulty
    elif case == "scan":
        assert "SCAN idle=primary" in log
        assert ("SCAN publication=backup" if faulty else "SCAN publication=primary") in log
    else:
        raise ValueError(f"No witness diagnostic for {case}")


def revisions(case):
    rng = random.Random(757)
    with (HERE / "public.tsv").open() as manifest:
        for row in csv.DictReader(manifest, delimiter="\t"):
            order = rng.sample(["clean", "fault"], 2)
            if row["case"] == case:
                arms = {side: row[side] for side in ("affected", "reference")}
                if case not in HISTORY_ONLY:
                    arms.update(dict.fromkeys(order, PORT))
                return arms
    raise ValueError(f"Unregistered case {case}")


def history_fixture(case, revision):
    if case == "image":
        return HERE / case / "fixture.patch"
    if case == "named-target":
        return HERE / case / ("port.patch" if revision == PORT else "history.patch")
    if case in ("failure", "preflight") and revision != PORT:
        return HERE / "full-access.patch"
    return None


def command_for(case, step, test):
    if case == "promotion" and not step:
        return [sys.executable, "-B", str(HERE / case / "stage.py")]
    package = "rustx-durable" if case == "schedule-read" else "rustx"
    args = ["--", "--exact", test, "--nocapture"] if step else ["--no-run"]
    return ["cargo", "test", "--locked", "-p", package, "--lib", *args]


def run(case, source, test):
    if not __debug__:
        raise SystemExit("Enable assertions for replay")
    folder = HERE / case
    witness = (folder / "witness.rs").read_bytes()
    arms = revisions(case)
    if len(sys.argv) > 1:
        folder = Path(sys.argv[1]).resolve()
        replay(folder, arms, witness, source, test, case)
    rows = [json.loads(line) for line in (folder / "runs.jsonl").read_text().splitlines()]
    for (side, step), entry in zip(((side, step) for side in arms for step in range(3)), rows, strict=True):
        rev = arms[side]
        assert (side, step, rev) == (entry["side"], entry["step"], entry["revision"])
        assert entry["witness"] == digest(witness)
        assert entry.get("patch") == (
            digest((HERE / case / "fault.patch").read_bytes()) if side == "fault" else None
        )
        for path in ("Cargo.lock", located(source, rev)):
            assert digest(subprocess.check_output(["git", "show", f"{rev}:{path}"])) == entry[path]
        fixture = history_fixture(case, rev)
        assert entry.get("fixture") == (digest(fixture.read_bytes()) if fixture else None)
        if case == "promotion":
            assert entry["client"] == digest((HERE / case / "client.patch").read_bytes())
        if case == "promotion" and not step:
            interpreter, flag, script = entry["command"]
            assert Path(interpreter).name.startswith("python3") and flag == "-B"
            assert Path(script).parts[-2:] == (case, "stage.py")
        else:
            assert entry["command"] == command_for(case, step, test)
        if not step:
            assert entry["exit"] == 0
            continue
        log = entry["log"]
        assert digest(log.encode()) == entry["output"]
        observe(case, side, log, entry["exit"], test)
    print(case, "verified", len(arms) * 2, "observations. No owner score inferred.")


def replay(out, arms, witness, source, test, case):
    out.mkdir()
    target = Path(os.environ.get("CARGO_TARGET_DIR", out / "target")).resolve()
    target.mkdir(parents=True, exist_ok=True)
    with (target / ".benchmark-v2.lock").open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise SystemExit(f"Another witness is using {target}. Set a separate CARGO_TARGET_DIR.") from None
        run_cells(out, arms, witness, source, test, case, target)


def run_cells(out, arms, witness, source, test, case, target):
    env = dict(
        os.environ,
        CARGO_TARGET_DIR=str(target),
        CARGO_PROFILE_TEST_DEBUG="0",
        CARGO_INCREMENTAL="0",
        CARGO_BUILD_JOBS="4",
    )
    env.pop("RUSTUP_TOOLCHAIN", None)
    if case == "output":
        env["RUSTUP_TOOLCHAIN"] = "1.98.1"
    elif case == "truncation":
        env["RUSTUP_TOOLCHAIN"] = "1.100.0"
    for side, rev in arms.items():
        src = out / side
        src.mkdir()
        with subprocess.Popen(["git", "archive", rev], stdout=subprocess.PIPE) as archive:
            subprocess.run(["tar", "-xm", "-C", src], stdin=archive.stdout, check=True)
            assert archive.wait() == 0
        meta = {path: digest((src / path).read_bytes()) for path in ("Cargo.lock", located(source, rev))}
        if fixture := history_fixture(case, rev):
            subprocess.run(["git", "apply", fixture], cwd=src, check=True)
            meta["fixture"] = digest(fixture.read_bytes())
        if side == "fault":
            patch = HERE / case / "fault.patch"
            subprocess.run(["git", "apply", patch], cwd=src, check=True)
            meta["patch"] = digest(patch.read_bytes())
        lean(src)
        path = src / located(source, rev)
        if case == "promotion":
            from promotion.replay import prepare

            prepare(src, source, witness, rev == PORT)
            meta["client"] = digest((HERE / case / "client.patch").read_bytes())
        elif case in ("output", "transfer"):
            code = path.read_bytes()
            assert code.endswith(b"}\n")
            path.write_bytes(code[:-2] + witness + b"}\n")
        else:
            with path.open("ab") as f:
                f.write(b"\n" + witness)
        for step in range(3):
            command = command_for(case, step, test)
            start = time.monotonic()
            result = subprocess.run(
                ["/usr/bin/time", "-q", "-o", out / "rss", "-f", "%M", "timeout", "1200", *command],
                env=env,
                cwd=src,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                check=False,
            )
            elapsed = time.monotonic() - start
            (out / f"{side}-{step}.log").write_bytes(result.stdout)
            row = {
                **meta,
                "side": side,
                "revision": rev,
                "step": step,
                "command": command,
                "witness": digest(witness),
                "exit": result.returncode,
                "seconds": round(elapsed, 3),
                "peak_kib": int((out / "rss").read_text()),
                "output": digest(result.stdout),
            }
            if step:
                row["log"] = result.stdout.decode()
            with (out / "runs.jsonl").open("a") as f:
                print(json.dumps(row), file=f)
            print(side, step, result.returncode, flush=True)
            if not step and result.returncode:
                raise SystemExit(result.returncode)
