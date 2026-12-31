"""Audit public qualification cells independently of any owner-suite score."""

import json
import subprocess
import sys
from hashlib import sha256

from rust_witness import HISTORY_ONLY
from verify import HERE, ROOT, git, require, rows


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def check_web(cases):
    web = HERE / "web"
    inputs = json.loads((web / "results/inputs.json").read_text())
    results = [json.loads(line) for line in (web / "results/runs.jsonl").read_text().splitlines()]
    for name, value in inputs["sha256"].items():
        path = next(p / name for p in (web, HERE, HERE.parent / "study/client") if (p / name).is_file())
        require(digest(path) == value, name)
    expected = {
        (f"{case}-{arm}", rep)
        for case in ("web", "feed")
        for arm in ("affected", "fixed", "fault", "clean")
        for rep in (1, 2)
    }
    for row in results:
        key = row["cell"]
        expected.remove((key, row["rep"]))
        case, arm = key.split("-")
        cell = inputs["cells"][key]
        if arm in ("affected", "fixed"):
            field = "reference" if arm == "fixed" and case == "web" else "affected"
            require(cell["revision"] == cases[case][field], key)
        else:
            require(cell["revision"] == "f6cbade13360c4171ad4bde8fdf8f3e1f8c98f3c", key)
            source = "a39376a044bb79e04c4301400dcabbe3261de1ce" if case == "feed" else cell["revision"]
            require(
                sha256(git("show", f"{source}:web-console/{cell['source']}")).hexdigest()
                == inputs["cells"][case + "-clean"]["source_sha256"],
                key,
            )
            require(cell["locks"] == inputs["cells"][case + "-clean"]["locks"], key)
        faulty = arm in ("fault", "affected")
        if case == "web":
            title = "retry C reaches the wire with 2 outstanding releases"
            controls = ["retry C reaches the wire with 1 outstanding releases"]
        else:
            title = "delivers a limit-sized frame regardless of the next frame sharing a read"
            controls = [
                "delivers ordered changes and retirement across UTF-8 partitions through the buffer limit",
                "reports lost settlement after a change followed by an oversized unfinished frame",
            ]
            if arm in ("fault", "clean"):
                controls.append("retires each operation independently across reordered, duplicate and late notifications")
        tests = dict.fromkeys(controls, "passed")
        tests[title] = "failed" if faulty else "passed"
        require(row["exit"] == int(faulty) and row["tests"] == tests, f"{key} rep {row['rep']} tests")
        require(row["status"] == ("matched_failure" if faulty else "pass"), key)
        if faulty:
            diagnostic = "Client control capacity reached" if case == "web" else "file-界"
            require(diagnostic in row["diagnostic"], key)
    require(not expected, "missing Web results")


def check_web_histories(cases, track, signatures):
    folder = HERE / f"web-{track}"
    result = folder / "results"
    inputs = json.loads((result / "inputs.json").read_text())
    for name, expected in inputs["sha256"].items():
        path = HERE / name if name in ("public.tsv", "web_cases.py") else folder / name
        require(digest(path) == expected, name)
    expected = {
        (f"{case}-{arm}", i)
        for case in signatures
        for arm in ("affected", "fixed", "clean", "fault")
        for i in (1, 2)
    }
    for line in (result / "runs.jsonl").read_text().splitlines():
        row = json.loads(line)
        key = row["cell"]
        expected.remove((key, row["rep"]))
        case, arm = key.split("-")
        cell = inputs["cells"][key]
        if arm in ("affected", "fixed"):
            rev = cases[case]["affected" if arm == "affected" else "reference"]
        else:
            rev = "4a11843daacd3a978b2859892a25a632e4cb110a"
            clean = inputs["cells"][case + "-clean"]
            require(cell["locks"] == clean["locks"] and cell["test_sha256"] == clean["test_sha256"], key)
            require((cell["source_sha256"] != clean["source_sha256"]) == (arm == "fault"), key)
        require(cell["revision"] == rev, key)
        (witness,) = folder.glob(case + ".ts*")
        require(cell["test_sha256"] == digest(witness), key)
        faulty = arm == "fault" or (arm == "affected" and case not in ("reset", "scope"))
        require(
            row["exit"] == int(faulty) and row["status"] == ("matched_failure" if faulty else "pass"), key
        )
        require(list(row["tests"].values()) == ["failed" if faulty else "passed"], key)
        if faulty:
            require(signatures[case] in row["diagnostic"], key)
    require(not expected, f"missing {track} results")


def check_tui(cases):
    tui = HERE / "tui"
    data = json.loads((tui / "evidence.json").read_text())
    require(data["meta"]["publicSHA256"] == digest(HERE / "public.tsv"), "TUI input table")
    for name, value in data["meta"]["sha256"].items():
        require(digest(tui / name) == value, name)
    for case, fault in [("draft", "receipt-on-next-send"), ("uncertain", "false-retention")]:
        cells = data["cells"][case]
        require(
            cells["affected"]["revision"] == cases[case]["affected"]
            and cells["fixed"]["revision"] == cases[case]["reference"],
            case,
        )
        ref = "f6cbade13360c4171ad4bde8fdf8f3e1f8c98f3c"
        require(cells["clean"]["revision"] == ref, case)
        for name, value in cells["clean"]["sha256"].items():
            require(sha256(git("show", f"{ref}:{name}")).hexdigest() == value, name)
        for pair in [("affected", "port"), ("fixed", "clean")]:
            selected = [r for r in data["runs"] if r["case"] == case and r["cell"] in pair]
            require(
                sorted((r["cell"], r["repeat"]) for r in selected)
                == sorted((arm, i) for arm in pair for i in (1, 2)),
                case,
            )
            faulty = pair[0] == "affected"
            for r in selected:
                require(
                    r["exit"] == int(faulty)
                    and r["fault"] == (fault if faulty else None)
                    and r["observed"] == selected[0]["observed"],
                    case,
                )


def check_checkpoint(case):
    folder = HERE / "checkpoint"
    data = json.loads((folder / "results.json").read_text())
    for key, path in {
        "manifest": HERE / "public.tsv",
        "runner": folder / "run.py",
        "witness": folder / "witness.rs",
        "fault": folder / "fault.patch",
    }.items():
        require(data[key] == digest(path), key)
    cells = data["cells"]
    require(cells["fault"]["tests"] == cells["clean"]["tests"], "checkpoint test inputs")
    index = "crates/rustx-durable/src/sqlite/observation/index.rs"
    port = "4866c45d9e26d769e00d88c6209aa8dd865e6d86"
    require(
        cells["clean"]["index"]
        == sha256(git("show", f"{port}:{index}")).hexdigest()
        != cells["fault"]["index"],
        index,
    )
    for arm in ("affected", "reference", "fault", "clean"):
        cell = cells[arm]
        revision = case.get(arm, port)
        require(cell["revision"] == revision and cell["setup"]["exit"] == 0, arm)
        require(cell["lock"] == sha256(git("show", revision + ":Cargo.lock")).hexdigest(), arm)
        faulty = arm in ("affected", "fault")
        status = "FAILED" if faulty else "ok"
        body = "unreachable body" if faulty else "renderable"
        for i, row in zip((1, 2), cell["runs"], strict=True):
            require(row["id"] == f"{arm}-{i}" and row["exit"] == (101 if faulty else 0), arm)
            require(
                row["diagnostics"][:3]
                == [
                    "renderable on reopen at 13000",
                    f"{body} on reopen at 15500",
                    f"test sqlite::tests::observation_response_tests::checkpoint_reopens_with_a_renderable_body ... {status}",
                ],
                arm,
            )


def check_watch(case):
    watch = HERE / "watch"
    data = json.loads((watch / "evidence.json").read_text())
    require(
        digest(watch / "run.py") == data["runnerSha256"]
        and digest(watch / "witness.rs") == data["witnessSha256"],
        "watch witness",
    )
    path = "crates/execution-client/src/watch/config.rs"
    for arm in ("affected", "reference", "fault", "clean"):
        faulty = arm in ("affected", "fault")
        ref = case["affected" if faulty else "reference"]
        body = git("show", f"{ref}:{path}").split(b"\n#[cfg(test)]\nmod tests {")[0]
        if not faulty:
            require((ROOT / path).read_bytes().startswith(body), "production watcher")
        require(data["runs"][arm + "-setup"]["exit"] == 0, arm)
        for i in (1, 2):
            run = data["runs"][f"{arm}-{i}"]
            text = "\n".join(run["diagnostic"])
            require(
                run["bodySha256"] == sha256(body).hexdigest() and run["exit"] == (101 if faulty else 0), arm
            )
            require("replacement before parent registration" in text, arm)
            require(("missing notification for .agents/skills/child" if faulty else "1 passed") in text, arm)


def report(cases, qualified):
    history_only = HISTORY_ONLY
    excluded = history_only | {"reset", "scope", "directory", "readiness"}
    require(not qualified & excluded, "excluded candidate credited")
    require((qualified | excluded) <= cases.keys(), "unregistered result")
    report_lines = (HERE / "qualification.md").read_text().splitlines()
    reported = []
    for line in report_lines:
        if line.startswith(("| 1 |", "| 2 |")):
            _, track, label, *_ = line.split("|")
            reported.append((track.strip(), label.strip()))
    expected = [(cases[name]["track"], f"#{cases[name]['source']} `{name}`") for name in qualified]
    require(sorted(reported) == sorted(expected), "qualification table")
    for track, cohort, minimum in [("1", "Main line", 20), ("2", "Branch fixes", 15)]:
        registered = {name for name, row in cases.items() if row["track"] == track}
        remaining = registered - qualified - excluded
        count = len(registered & qualified)
        totals = f"| {cohort} | {len(registered)} | {count} | {len(registered & excluded)} | {minimum} |"
        require(report_lines.count(totals) == 1, f"{cohort} qualification counts")
        print(
            f"Track {track} has {count} qualified candidates and {len(remaining)} untested. "
            f"With current exclusions at most {count + len(remaining)} can qualify. "
            f"The minimum is {minimum} scorable families."
        )
    paired = qualified | {"reset", "scope"}
    print(
        f"Verified {len(paired) * 8} history and port observations, 8 separate Goal recovery observations, "
        f"4 earlier resume observations and "
        f"{len(history_only) * 4} history-only observations. No owner-suite score inferred."
    )


if __name__ == "__main__":
    cases = {row["case"]: row for row in rows("public.tsv")}
    check_web(cases)
    check_tui(cases)
    check_watch(cases["watch"])
    check_checkpoint(cases["checkpoint"])
    check_web_histories(
        cases,
        "main",
        {
            "reset": "workspace editor missing after review",
            "projection": "authoritative records missing: expected []",
        },
    )
    check_web_histories(
        cases,
        "branch",
        {"deletion": '"authored": null', "gesture": "opened:move", "scope": "late user listing accepted"},
    )
    focused = {
        "scan", "bootstrap", "schema", "preflight", "failure", "promotion",
        "named-target", "recovery", "reminders", "image", "redirects", "goal", "resume",
    }
    for case in [*sorted(HISTORY_ONLY | focused), "archived"]:
        subprocess.run([sys.executable, "-B", HERE / case / "replay.py"], cwd=ROOT, check=True)
    for owner in ("provider", "launcher", "ownership"):
        subprocess.run([sys.executable, "-B", HERE / owner / "check.py"], cwd=ROOT, check=True)
    qualified = focused | {
        "web", "feed", "draft", "uncertain", "watch", "checkpoint", "projection", "deletion", "gesture",
        "mcp", "subagent", "execution", "trajectory", "plugins", "empty-calls", "overflow", "heartbeat",
        "launcher", "lock", "reconcile", "compaction",
    }
    report(cases, qualified)
