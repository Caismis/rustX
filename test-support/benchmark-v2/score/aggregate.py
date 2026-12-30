"""Download scoring runs and score them under the Benchmark v2 replay rules.

A clean cell must pass on both repetitions with a complete inventory. A fault
cell must fail on both repetitions with the same failed test IDs. Timeouts,
infrastructure errors, incomplete inventories and conflicting repetitions are
reported separately and never count as a pass or a detection.
"""

import argparse
import datetime as dt
import fnmatch
import hashlib
import json
import re
import shutil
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
RUNNING = re.compile(r"^running \d+ tests?$")
RESULT = re.compile(r"^test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;")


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


def first(root, pattern):
    return next(iter(sorted(root.glob(pattern))), None)


def member_binaries(receipt):
    """Test binaries of a member receipt, in the order member_tests.py runs them."""
    rows = [json.loads(line) for line in receipt.read_text().splitlines() if line.strip()]
    return [
        f"{','.join(row['target']['kind'])}:{HASH.sub('', Path(row['executable']).name)}"
        for row in rows
        if row.get("reason") == "compiler-artifact" and row.get("executable") and row["profile"]["test"]
    ]


def member_sections(text):
    """Split a member log into one (tests, summary) section per binary run."""
    sections, tests = [], None
    for line in text.splitlines():
        if tests is None:
            if RUNNING.match(line):
                tests = []
            continue
        match = TEST_LINE.match(line)
        if match:
            tests.append((match[1], match[2]))
        result = RESULT.match(line)
        if result:
            sections.append((tests, result))
            tests = None
    return sections


def member_logs(root):
    """Member results keyed by suite and binary, with completeness against the receipts.

    member_tests.py runs each suite's binaries directly, in receipt order, and
    stops at the first failing one, so the log carries no binary names. The
    receipts it ran from, checked against the pack manifest, supply them.

    The stop is fail-fast: the rest of that suite and the later suite steps do
    not run. Evidence complete up to a binary that reports a FAILED test, with
    nothing run after it, is a failure, and the binaries that never ran are
    returned as `stopped`. Anything else short of every binary is a problem.
    """
    results, problems, stopped = {}, [], None
    manifest = first(root, "score-members/**/members-pack/manifest.json")
    if manifest is None:
        return None, results, problems, stopped
    suites = json.loads(manifest.read_text())["suites"]
    for suite in cells.MEMBER_SUITES:
        receipt = first(root, f"score-members/**/{suite}.json")
        if receipt is None or hashlib.sha256(receipt.read_bytes()).hexdigest() != suites[suite]["receipt"]:
            problems.append(f"{suite}: receipt missing or differs from the pack manifest")
            continue
        binaries = member_binaries(receipt)
        log = first(root, f"score-members/**/{suite}.log")
        sections = member_sections(log.read_text(errors="replace")) if log else []
        if stopped is not None:
            if sections:
                problems.append(f"{suite}: ran after the member tests stopped at a failing binary")
            stopped += [f"{suite}/{binary}" for binary in binaries]
            continue
        failing = next((i for i, (_, result) in enumerate(sections) if result[1] == "FAILED"), None)
        if failing is not None and failing == len(sections) - 1 and len(sections) <= len(binaries):
            stopped = [f"{suite}/{binary}" for binary in binaries[len(sections):]]
        elif len(sections) != len(binaries):
            missing = binaries[len(sections):]
            problems.append(f"{suite}: {len(sections)} of {len(binaries)} binaries reported"
                            + (f", first missing {missing[0]}" if missing else ""))
        for binary, (tests, result) in zip(binaries, sections):
            counts = [sum(s == want for _, s in tests) for want in ("ok", "FAILED", "ignored")]
            if counts != [int(result[i]) for i in (2, 3, 4)]:
                problems.append(f"{suite}/{binary}: test lines {counts} differ from its summary")
            for name, status in tests:
                results.setdefault(f"{suite}/{binary}::{name}", []).append(status)
    return "members", results, problems, stopped


def vitest(root):
    results, problems = {}, []
    report = first(root, "score-vitest/**/vitest.json")
    if report is None:
        return None, results, problems
    data = json.loads(report.read_text())
    reported = sum(len(suite["assertionResults"]) for suite in data["testResults"])
    if not data["testResults"] or reported != data.get("numTotalTests"):
        problems.append(f"vitest: {reported} results for {data.get('numTotalTests')} tests")
    for suite in data["testResults"]:
        name = suite["name"].split("/web-console/", 1)[-1]
        if suite["status"] == "failed" and not suite["assertionResults"]:
            results.setdefault(f"vitest/{name}", []).append("FAILED")
        # Vitest allows equal names in one file; number repeats in report order.
        seen = {}
        for test in suite["assertionResults"]:
            status = {"passed": "ok", "failed": "FAILED"}.get(test["status"], "ignored")
            count = seen[test["fullName"]] = seen.get(test["fullName"], 0) + 1
            key = f"vitest/{name} > {test['fullName']}" + (f" #{count}" if count > 1 else "")
            results.setdefault(key, []).append(status)
    return "vitest", results, problems


def browser(root):
    """Browser results with completeness against the browser inventory."""
    results, problems = {}, []
    inventory = first(root, "browser-inventory/**/browser-inventory.json")
    if inventory is None:
        return None, results, problems
    data = json.loads(inventory.read_text())

    def visit(suites):
        for suite in suites:
            for spec in suite.get("specs", []):
                for test in spec["tests"]:
                    for result in test["results"]:
                        status = {"passed": "ok", "skipped": "ignored"}.get(result["status"], "FAILED")
                        results.setdefault(f"browser/{spec['id']}@{test['projectName']}", []).append(status)
            visit(suite.get("suites", []))

    shards = []
    for report in sorted(root.glob("browser-shard-*/**/shard-report/report.json")):
        identity = json.loads((report.parent / "identity.json").read_text()) if (report.parent / "identity.json").exists() else {}
        shards.append(identity.get("shard"))
        visit(json.loads(report.read_text()).get("suites", []))
    expected = list(range(1, len(data["shards"]) + 1))
    if sorted(s for s in shards if s is not None) != expected or None in shards:
        problems.append(f"browser: shard reports {shards}, expected {expected}")
    listed = {f"browser/{test['id']}" for test in data["tests"]}
    never = sorted(listed - set(results))
    if never:
        problems.append(f"browser: {len(never)} inventory tests never reported, first {never[0]}")
    extra = sorted(set(results) - listed)
    if extra:
        problems.append(f"browser: {len(extra)} unlisted tests reported, first {extra[0]}")
    return "browser", results, problems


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
    present = list(lanes)
    *members, stopped = member_logs(root)
    for name, extra, issues in (members, vitest(root), browser(root)):
        if name:
            present.append(name)
        results.update(extra)
        problems += issues
    repeated = sorted(k for k, v in results.items() if len([s for s in v if s != "ignored"]) > 1)
    if repeated:
        problems.append(f"{len(repeated)} tests executed more than once, first {repeated[0]}")
    executed = sorted(k for k, v in results.items() if any(s != "ignored" for s in v))
    failed = sorted(k for k, v in results.items() if any(s not in ("ok", "ignored") for s in v))
    return {
        "lanes": sorted(present),
        "discovered": sorted(discovered),
        "ignored": sorted(set(ignored) | {k for k, v in results.items() if set(v) == {"ignored"}}),
        "executed": executed,
        "failed": failed,
        "problems": problems,
        "stopped_after_failure": stopped or [],
    }


# Run classification ----------------------------------------------------------

# Evidence every owner needs. An owner without it is `infrastructure`.
LANE_OWNERS = {
    "root": ("contracts", "boundaries"),
    "types": ("members",),
    "execution": ("members",),
    "durable": ("members",),
    "web": ("vitest", "browser"),
}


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
    required = [lane for owner in owners for lane in LANE_OWNERS[owner]]
    absent = [lane for lane in required if lane not in found["lanes"]]
    if flags:
        return "timeout", flags
    if absent:
        failed = [j["name"] for j in jobs if j["conclusion"] not in ("success", "skipped")]
        return "infrastructure", [f"no evidence for {', '.join(absent)}; failed jobs: {failed}"]
    if found["problems"]:
        return "incomplete", found["problems"]
    # With a complete inventory, a failing coverage or witness job is a check
    # outside the tests, for example a required witness that discovery withheld.
    bad = [j["name"] for j in jobs if j["conclusion"] not in ("success", "skipped")]
    notes = [f"non-test job failed: {name}" for name in bad if not found["failed"]]
    # A fail-fast stop after a failing test leaves later binaries unrun. The
    # run is a failure with the IDs that did run, never a pass.
    stopped = found.get("stopped_after_failure") or []
    if stopped:
        notes.append(f"stopped_after_failure: {', '.join(stopped)}")
    return ("fail" if found["failed"] else "pass"), notes


def job_base(name, names):
    """Map a job display name, with matrix values expanded, back to its workflow id."""
    for job_id, display in names.items():
        parts = re.split(r"\$\{\{.*?\}\}", display)
        if re.fullmatch(".*".join(map(re.escape, parts)), name):
            return job_id
    return None


def download(run_id, work):
    """Download a completed run's evidence once. Return (directory, error).

    The directory is cached only after every matching artifact downloaded, as
    marked by `.complete`. A failed or partial download is discarded.
    """
    out = work / str(run_id)
    if (out / ".complete").exists():
        return out, None
    listed = api(f"repos/{REPO}/actions/runs/{run_id}/artifacts?per_page=100")["artifacts"]
    wanted = sorted({a["name"] for a in listed if any(fnmatch.fnmatchcase(a["name"], p) for p in EVIDENCE)})
    expired = sorted(a["name"] for a in listed if a["name"] in wanted and a.get("expired"))
    if expired:
        return None, f"expired artifacts: {expired}"
    partial = work / f"{run_id}.partial"
    shutil.rmtree(partial, ignore_errors=True)
    partial.mkdir()
    if wanted:
        # Patterns, unlike a single name, always extract into one directory per artifact.
        names = [arg for name in wanted for arg in ("-p", name)]
        proc = sp.run(["gh", "run", "download", str(run_id), "-R", REPO, "-D", str(partial), *names],
                      stderr=sp.PIPE, text=True)
        if proc.returncode:
            shutil.rmtree(partial)
            return None, "artifact download failed: " + proc.stderr.strip().replace("\n", "; ")[:300]
    (partial / ".complete").write_text("\n".join(wanted) + "\n")
    shutil.rmtree(out, ignore_errors=True)
    partial.rename(out)
    return out, None


def fetch(run_id, tree, owners, work, others=()):
    """Score one run. `others` are further runs of the same commit."""
    run = api(f"repos/{REPO}/actions/runs/{run_id}")
    jobs = api(f"repos/{REPO}/actions/runs/{run_id}/jobs?per_page=100")["jobs"]
    workflow = yaml.safe_load(sp.check_output(["git", "show", f"{tree}:{cells.WORKFLOW}"], text=True))
    names = {k: v.get("name", k) for k, v in workflow["jobs"].items()}
    limits = {k: v.get("timeout-minutes") for k, v in workflow["jobs"].items()}
    for job in jobs:
        job["base"] = job_base(job["name"], names)
    found = {k: [] for k in ("discovered", "ignored", "executed", "failed")}
    out, status, flags = None, "running", []
    if run["status"] == "completed":
        out, error = download(run_id, work)
        if error:
            status, flags = "infrastructure", [error]
        else:
            found = evidence(out)
            status, flags = classify(jobs, found, owners, limits)
        # A rerun or a second run of the same commit can replace a result, so neither counts.
        ambiguous = ([f"attempt {run['run_attempt']}"] if run["run_attempt"] > 1 else []) + (
            [f"other runs of this commit: {sorted(others)}"] if others else [])
        if ambiguous:
            status, flags = "ambiguous", [f"{status} on {'; '.join(ambiguous)}", *flags]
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
        "stopped_after_failure": found.get("stopped_after_failure", []),
        "evidence": out and str(out),
    }


def find_runs(branch, sha):
    """Every push run of the commit on its branch, oldest first."""
    runs = api(f"repos/{REPO}/actions/runs?branch={branch}&event=push&per_page=50")["workflow_runs"]
    return sorted(r["id"] for r in runs if r["head_sha"] == sha)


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


# Faults that span more than the qualified defect. Their fault-only failures
# are listed with the note so a detection from the other part stays visible.
FAULT_NOTES = {
    "watch": "the fault also reverts 17d5a2e6e (the promotion wake), which qualification did not "
             "reproduce on its own; check which part each fault-only failure exercises",
}


def score(rows):
    """Score every (case, arm, mode) from its clean and fault cells.

    Fault-only failures are the failures of any fault run that no clean run
    shares, whether or not the repetitions matched.
    """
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
        if fault and clean:
            clean_failed = {t for r in clean["runs"] if r for t in r["failed"]}
            unique = sorted({t for r in fault["runs"] if r for t in r["failed"]} - clean_failed)
        out.append({
            "case": case,
            "arm": arm,
            "mode": mode,
            "clean": clean and clean["score"],
            "fault": fault and fault["score"],
            "fault_only_failures": unique,
            "fault_note": FAULT_NOTES.get(case),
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
            found = find_runs(source["branch"], sha)
            run_id = found[-1] if found else None
            result = fetch(run_id, source["tree"], tuple(source["owners"]), args.work, found[:-1]) if run_id else None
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
            f"{s['fault'] and s['fault']['verdict']} | {len(s['fault_only_failures'] or []) or '-'} | {s['detection']} |"
        )
    listed = [s for s in report["scores"] if s["fault_only_failures"] or s["fault_note"]]
    if listed:
        lines += ["", "Fault-only failures:", ""]
    for s in listed:
        note = f" Note: {s['fault_note']}." if s["fault_note"] else ""
        ids = ", ".join(f"`{t}`" for t in s["fault_only_failures"] or []) or "none"
        lines.append(f"- {s['case']} {s['arm']} {s['mode']}: {ids}.{note}")
    return "\n".join(lines)


if __name__ == "__main__":
    main()
