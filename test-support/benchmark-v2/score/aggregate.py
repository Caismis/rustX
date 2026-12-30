"""Download scoring runs and score them under the Benchmark v2 replay rules.

A clean cell must pass on both repetitions with a complete inventory. A fault
cell must fail on both repetitions with the same failed test IDs. Timeouts,
infrastructure errors, incomplete inventories and conflicting repetitions are
reported separately and never count as a pass or a detection.
"""

import argparse
import datetime as dt
import json
import re
import subprocess as sp
import sys
import tempfile
from pathlib import Path

import yaml

sys.path.insert(0, str(Path(__file__).resolve().parent))
import cells  # noqa: E402

REPO = "MiNisterPaX/rustX"
# Only per-test evidence. Prepared binaries are several GB and are never fetched.
EVIDENCE = (
    "rust-contracts-inventory",
    "rust-boundaries-inventory",
    "rust-contracts-shard-*",
    "rust-boundaries-shard-*",
    "score-*",
    "browser-inventory",
    "browser-shard-*",
)
HASH = re.compile(r"[-/][0-9a-f]{16}(?=::|$|/)")
TEST_LINE = re.compile(r"^test (\S+)(?: - should panic)? \.\.\. (ok|FAILED|ignored)")
SUITE = re.compile(r"^\s+Running .*?\(([^)]+)\)$")


def normalize(key):
    """Drop Cargo's metadata hash so the same test matches across trees."""
    harness, sep, name = key.partition("::")
    return HASH.sub("", harness) + sep + name


def gh(*args):
    return sp.run(["gh", *args], stdout=sp.PIPE, text=True, check=True).stdout


def api(path):
    return json.loads(gh("api", path))


def seconds(start, end):
    if not start or not end or end.startswith("0001"):
        return None
    parse = lambda t: dt.datetime.fromisoformat(t.replace("Z", "+00:00"))  # noqa: E731
    return (parse(end) - parse(start)).total_seconds()


# Evidence parsing ------------------------------------------------------------


def rust_lanes(root):
    """Inventory and shard results for the root contracts and boundaries lanes."""
    lanes = {}
    for lane in ("contracts", "boundaries"):
        inventory = next(iter(sorted(root.glob(f"rust-{lane}-inventory/**/inventory.json"))), None)
        if inventory is None:
            continue
        data = json.loads(inventory.read_text())
        discovered = [normalize(k) for k in data["runnable"]]
        ignored = [
            normalize(f"{harness}::{name}")
            for harness, entry in data["harnesses"].items()
            for name in entry.get("ignored", [])
        ]
        results, shards = {}, set()
        for report in sorted(root.glob(f"rust-{lane}-shard-*/**/report.json")):
            body = json.loads(report.read_text())
            shards.add(int(body["shard"]))
            for key, status in body["results"].items():
                results.setdefault(normalize(key), []).append(status)
        lanes[lane] = {
            "discovered": discovered,
            "ignored": ignored,
            "results": results,
            "shards_expected": len(data["shards"]),
            "shards_seen": sorted(shards),
        }
    return lanes


def member_logs(root):
    results = {}
    for log in sorted(root.glob("score-members/**/*.log")):
        suite, harness = log.stem, ""
        for line in log.read_text(errors="replace").splitlines():
            running = SUITE.match(line)
            if running:
                harness = HASH.sub("", Path(running[1]).name)
            match = TEST_LINE.match(line)
            if match:
                results.setdefault(f"{suite}/{harness}::{match[1]}", []).append(match[2])
    return results


def vitest(root):
    results = {}
    for report in sorted(root.glob("score-vitest/**/vitest.json")):
        data = json.loads(report.read_text())
        for suite in data["testResults"]:
            name = suite["name"].split("/web-console/", 1)[-1]
            if suite["status"] == "failed" and not suite["assertionResults"]:
                results.setdefault(f"vitest/{name}", []).append("FAILED")
            for test in suite["assertionResults"]:
                status = {"passed": "ok", "failed": "FAILED"}.get(test["status"], "ignored")
                results.setdefault(f"vitest/{name} > {test['fullName']}", []).append(status)
    return results


def browser(root):
    results = {}

    def visit(suites):
        for suite in suites:
            for spec in suite.get("specs", []):
                for test in spec["tests"]:
                    for result in test["results"]:
                        status = {"passed": "ok", "skipped": "ignored"}.get(result["status"], "FAILED")
                        results.setdefault(f"browser/{spec['id']}@{test['projectName']}", []).append(status)
            visit(suite.get("suites", []))

    for report in sorted(root.glob("browser-shard-*/**/shard-report/report.json")):
        visit(json.loads(report.read_text()).get("suites", []))
    return results


def evidence(root):
    """Flatten per-test evidence: {id: [statuses]} plus inventory checks."""
    lanes = rust_lanes(root)
    results, discovered, ignored, problems = {}, [], [], []
    for lane, data in lanes.items():
        results.update(data["results"])
        discovered += data["discovered"]
        ignored += data["ignored"]
        missing = sorted(set(range(data["shards_expected"])) - set(data["shards_seen"]))
        if missing:
            problems.append(f"{lane}: no report from shard(s) {missing}")
        never = [k for k in data["discovered"] if all(s == "ignored" for s in data["results"].get(k, ["ignored"]))]
        if never:
            problems.append(f"{lane}: {len(never)} discovered tests never executed, first {never[0]}")
        extra = sorted(set(data["results"]) - set(data["discovered"]) - set(data["ignored"]))
        if extra:
            problems.append(f"{lane}: {len(extra)} unlisted tests executed, first {extra[0]}")
    for extra in (member_logs(root), vitest(root), browser(root)):
        results.update(extra)
    repeated = sorted(k for k, v in results.items() if len([s for s in v if s != "ignored"]) > 1)
    if repeated:
        problems.append(f"{len(repeated)} tests executed more than once, first {repeated[0]}")
    executed = sorted(k for k, v in results.items() if any(s != "ignored" for s in v))
    failed = sorted(k for k, v in results.items() if any(s not in ("ok", "ignored") for s in v))
    return {
        "lanes": sorted(lanes),
        "discovered": sorted(discovered),
        "ignored": sorted(set(ignored) | {k for k, v in results.items() if set(v) == {"ignored"}}),
        "executed": executed,
        "failed": failed,
        "problems": problems,
    }


# Run classification ----------------------------------------------------------

LANE_OWNERS = {"root": ("contracts", "boundaries")}


def classify(jobs, found, owners, limits):
    """Return the run status from job conclusions and the per-test evidence."""
    flags = []
    for job in jobs:
        limit = limits.get(job["base"])
        spent = seconds(job["started_at"], job["completed_at"]) or 0
        if job["conclusion"] in ("timed_out", "cancelled") or (
            job["conclusion"] == "failure" and limit and spent >= limit * 60 - 30
        ):
            flags.append(f"timeout: {job['name']} after {round(spent)} s")
    required = [lane for owner in owners for lane in LANE_OWNERS.get(owner, ())]
    absent = [lane for lane in required if lane not in found["lanes"]]
    if flags:
        return "timeout", flags
    if absent:
        failed = [j["name"] for j in jobs if j["conclusion"] not in ("success", "skipped")]
        return "infrastructure", [f"no inventory for {', '.join(absent)}; failed jobs: {failed}"]
    if found["problems"]:
        return "incomplete", found["problems"]
    # With a complete inventory, a failing coverage or witness job is a check
    # outside the tests, for example a required witness that discovery withheld.
    bad = [j["name"] for j in jobs if j["conclusion"] not in ("success", "skipped")]
    notes = [f"non-test job failed: {name}" for name in bad if not found["failed"]]
    return ("fail" if found["failed"] else "pass"), notes


def job_base(name, names):
    """Map a job display name, with matrix values expanded, back to its workflow id."""
    for job_id, display in names.items():
        parts = re.split(r"\$\{\{.*?\}\}", display)
        if re.fullmatch(".*".join(map(re.escape, parts)), name):
            return job_id
    return None


def fetch(run_id, tree, owners, work):
    run = api(f"repos/{REPO}/actions/runs/{run_id}")
    jobs = api(f"repos/{REPO}/actions/runs/{run_id}/jobs?per_page=100")["jobs"]
    workflow = yaml.safe_load(sp.check_output(["git", "show", f"{tree}:{cells.WORKFLOW}"], text=True))
    names = {k: v.get("name", k) for k, v in workflow["jobs"].items()}
    limits = {k: v.get("timeout-minutes") for k, v in workflow["jobs"].items()}
    for job in jobs:
        job["base"] = job_base(job["name"], names)
    out = work / str(run_id)
    if not out.exists():
        patterns = [arg for name in EVIDENCE for arg in ("-p", name)]
        sp.run(["gh", "run", "download", str(run_id), "-R", REPO, "-D", str(out), *patterns], check=False)
        out.mkdir(exist_ok=True)
    found = evidence(out)
    status, flags = classify(jobs, found, owners, limits) if run["status"] == "completed" else ("running", [])
    runner = sum(seconds(j["started_at"], j["completed_at"]) or 0 for j in jobs)
    return {
        "run": run_id,
        "url": run["html_url"],
        "attempt": run["run_attempt"],
        "head_sha": run["head_sha"],
        "status": status,
        "flags": flags,
        "wall_min": round((seconds(run["run_started_at"], run["updated_at"]) or 0) / 60, 1),
        "runner_min": round(runner / 60, 1),
        "jobs": {j["name"]: j["conclusion"] for j in jobs},
        "counts": {k: len(found[k]) for k in ("discovered", "ignored", "executed", "failed")},
        "failed": found["failed"],
        "evidence": str(out),
    }


def find_run(branch, sha):
    runs = api(f"repos/{REPO}/actions/runs?branch={branch}&event=push&per_page=50")["workflow_runs"]
    matching = [r for r in runs if r["head_sha"] == sha]
    return max(matching, key=lambda r: r["id"])["id"] if matching else None


# Scoring ---------------------------------------------------------------------


def score_cell(side, reps, expected=2):
    """Combine the repetitions of one cell into a verdict."""
    done = [r for r in reps if r and r["status"] not in ("running",)]
    flags = sorted({f"rep {r['rep']}: {r['status']}" for r in done if r["status"] not in ("pass", "fail")})
    statuses = {r["status"] for r in done}
    signatures = {tuple(r["failed"]) for r in done if r["status"] == "fail"}
    if len(statuses) > 1 or len(signatures) > 1:
        flags.append("conflicting repetitions")
    if len(done) < expected:
        verdict = "pending"
    elif flags:
        verdict = "flagged"
    elif side == "clean":
        verdict = "clean passes" if statuses == {"pass"} else "clean failed"
    else:
        verdict = "matched failures" if statuses == {"fail"} else "no failure"
    return {"verdict": verdict, "flags": flags, "signature": sorted(signatures.pop()) if len(signatures) == 1 else None}


def score(rows):
    """Score every (case, arm, mode) from its clean and fault cells."""
    groups = {}
    for row in rows:
        groups.setdefault((row["case"], row["arm"], row["mode"]), {})[row["side"]] = row
    out = []
    for (case, arm, mode), sides in groups.items():
        clean, fault = sides.get("clean"), sides.get("fault")
        detected = (
            clean and fault and clean["score"]["verdict"] == "clean passes"
            and fault["score"]["verdict"] == "matched failures"
        )
        pending = any(s and s["score"]["verdict"] == "pending" for s in (clean, fault))
        unique = None
        if fault and clean and fault["score"]["signature"] is not None:
            clean_failed = {t for r in clean["runs"] if r for t in r["failed"]}
            unique = sorted(set(fault["score"]["signature"]) - clean_failed)
        out.append({
            "case": case,
            "arm": arm,
            "mode": mode,
            "clean": clean and clean["score"],
            "fault": fault and fault["score"],
            "fault_only_failures": unique,
            "detection": "detected" if detected else ("pending" if pending else "not detected"),
        })
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path)
    parser.add_argument("--work", type=Path, default=Path(tempfile.gettempdir()) / "score-evidence")
    parser.add_argument("--reps", type=int, default=2, help="repetitions required for a verdict")
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    args.work.mkdir(parents=True, exist_ok=True)
    data = json.loads(args.manifest.read_text())
    runs, cellrows = {}, {}
    planned = {row["key"]: row for row in data["cells"] if row["status"] == "planned"}
    for row in data["cells"]:
        if row["status"] == "unavailable":
            continue
        source = planned[row.get("run", row["key"])]
        if source["key"] not in runs:
            first = None
            if source["rep"] > 1:
                first = cells.rep_commit(source["tree"], source["branch"], 1)
            sha = cells.rep_commit(source["tree"], source["branch"], source["rep"], first)
            run_id = find_run(source["branch"], sha)
            result = fetch(run_id, source["tree"], tuple(source["owners"]), args.work) if run_id else None
            if result:
                result |= {"rep": source["rep"], "commit": sha, "cell": source["key"]}
            runs[source["key"]] = result
        group = cellrows.setdefault((row["case"], row["arm"], row["mode"], row["side"]), dict(row, runs=[]))
        group["runs"].append(runs[source["key"]] and dict(runs[source["key"]], reused_by=row["key"] if "run" in row else None))
    rows = list(cellrows.values())
    for row in rows:
        row["score"] = score_cell(row["side"], [r for r in row["runs"] if r], args.reps)
    report = {"runs": {k: v for k, v in runs.items()}, "scores": score(rows)}
    text = json.dumps(report, indent=2)
    if args.out:
        args.out.write_text(text + "\n")
    print(summary(report))


def summary(report):
    lines = ["| Run | Status | Wall min | Runner min | Discovered | Ignored | Executed | Failed | Flags |",
             "| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |"]
    for key, run in report["runs"].items():
        if not run:
            lines.append(f"| {key} | not started | | | | | | | |")
            continue
        c = run["counts"]
        lines.append(
            f"| [{key}]({run['url']}) | {run['status']} | {run['wall_min']} | {run['runner_min']} | "
            f"{c['discovered']} | {c['ignored']} | {c['executed']} | {c['failed']} | {'; '.join(run['flags'])} |"
        )
    lines += ["", "| Case | Arm | Mode | Clean | Fault | Fault-only failures | Detection |", "| --- | --- | --- | --- | --- | --- | --- |"]
    for s in report["scores"]:
        lines.append(
            f"| {s['case']} | {s['arm']} | {s['mode']} | {s['clean'] and s['clean']['verdict']} | "
            f"{s['fault'] and s['fault']['verdict']} | {', '.join(s['fault_only_failures'] or []) or '-'} | {s['detection']} |"
        )
    return "\n".join(lines)


if __name__ == "__main__":
    main()
