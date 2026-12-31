"""Report one completed GitHub Actions attempt as JSON.

Use the attempt metadata and its complete jobs response. Times are seconds.
Creation delay starts at the last prerequisite or attempt creation for roots.
Queue time includes dispatch and runner setup before the recorded job start.
Spare time is measured against the last verdict prerequisite, before dispatch.
"""

import argparse
import json
import re
from collections import defaultdict
from datetime import datetime
from pathlib import Path


def seconds(start, end):
    if start and end:
        return (datetime.fromisoformat(end) - datetime.fromisoformat(start)).total_seconds()
    return None


def job_patterns(definitions, *, unexpanded=False):
    patterns = {}
    for key, spec in definitions.items():
        name = spec.get("name", key)
        parts = re.split(r"\$\{\{.*?\}\}", name)
        pattern = (".*?" if unexpanded else ".+?").join(map(re.escape, parts))
        if "matrix" in spec.get("strategy", {}) and len(parts) == 1:
            pattern += r"(?: \(.+\))?"
        patterns[key] = re.compile(pattern)
    return patterns


def build_evidence(log):
    text = re.sub(r'\x1b\[[\d;]*m', '', log)
    text = re.sub(r'^\d{4}-\S+Z ', '', text.replace('\r', ''), flags=re.M)
    crates = re.findall(r'^\s*Compiling (\S+) v', text, re.M)
    return {
        'cache': re.findall(r'^(?:No cache found\.|Restored from cache key .+|Cache hit for(?: restore-key)?: .+|'
                            r'Cache not found for input keys: .+|Cache restored from key: .+|Cache saved with key: .+)$',
                            text, re.M),
        'cargo': re.findall(r'^(?:[\d.]+s cargo .+|Cargo \S+ fresh=\w+|Reused \S+ from the client build)$', text, re.M),
        'compiling': len(crates),
        'workspace_compiles': [crate for crate in crates if crate.startswith('rustx')],
        'uploads': dict(re.findall(r'^Artifact (\S+) has been successfully uploaded! Final size is (\d+) bytes\.',
                                   text, re.M)),
    }


def analyze(run, response, workflow):
    attempt = run["run_attempt"]
    origin = run["created_at"]
    jobs = response["jobs"]
    if len(jobs) != response.get("total_count", len(jobs)):
        raise ValueError("Incomplete jobs response, fetch all pages")
    definitions = workflow["jobs"]
    patterns = job_patterns(definitions)
    skipped_patterns = job_patterns(definitions, unexpanded=True)
    groups = defaultdict(list)
    rows = {}
    for job in jobs:
        if (job["run_id"], job["run_attempt"]) != (run["id"], attempt):
            raise ValueError("Jobs and metadata must belong to the same attempt")
        name = job["name"]
        candidates = skipped_patterns if job['conclusion'] in ('skipped', 'cancelled') else patterns
        keys = [key for key, pattern in candidates.items() if pattern.fullmatch(name)]
        if len(keys) != 1:
            raise ValueError(f"Expected one workflow job for {name!r}, found {keys}")
        key = keys[0]
        groups[key].append(job["id"])
        start, end = job["started_at"], job["completed_at"]
        # Partial retries copy earlier executions with new IDs and attempt numbers.
        reused = attempt > 1 and bool(end) and end < origin
        skipped = job["conclusion"] == "skipped"
        duration = 0 if reused or skipped or not start else seconds(start, end)
        rows[job["id"]] = {
            **{field: job[field] for field in ("id", "name", "html_url", "status", "conclusion",
                                              "created_at", "started_at", "completed_at")},
            "key": key,
            "labels": job.get('labels', []),
            "reused": reused,
            "queue_s": None if reused or skipped else seconds(job["created_at"], start),
            "duration_s": duration,
            "runner_minutes": duration / 60 if duration is not None else None,
            "steps": [
                dict(step, duration_s=0 if reused else seconds(step["started_at"], step["completed_at"]))
                for step in job.get("steps", [])
            ],
        }

    for row in rows.values():
        needs = definitions[row["key"]].get("needs", [])
        if isinstance(needs, str):
            needs = [needs]
        row["needs"] = needs
        row["dependency_ids"] = [i for key in needs for i in groups.get(key, [])]
        finished = [i for i in row["dependency_ids"] if rows[i]["completed_at"]
                    and not rows[i]["reused"] and rows[i]["conclusion"] != "skipped"]
        last = max(finished, key=lambda i: rows[i]["completed_at"], default=None)
        row["last_dependency_id"] = last
        ready = rows[last]["completed_at"] if last else origin
        row["creation_delay_s"] = None if row["reused"] else seconds(ready, row["created_at"])

    verdict = rows[groups["verification"][0]] if groups.get("verification") else None
    path = []
    current = verdict
    while current and not current["reused"] and current["conclusion"] != "skipped":
        path.append(current["id"])
        current = rows.get(current["last_dependency_id"])
    last = rows.get(verdict["last_dependency_id"]) if path else None
    for row in rows.values():
        row["spare_s"] = None
        if last and row is not verdict and not row["reused"] and row["conclusion"] != "skipped":
            row["spare_s"] = seconds(row["completed_at"], last["completed_at"])

    return {
        **{field: run[field] for field in ("id", "run_attempt", "html_url", "head_sha",
                                           "created_at", "run_started_at", "status", "conclusion")},
        "attempt_url": f'{run["html_url"]}/attempts/{attempt}',
        "wall_s": seconds(origin, verdict["completed_at"]) if path else None,
        "runner_minutes": sum(row["duration_s"] or 0 for row in rows.values()) / 60,
        "last_prerequisite_id": last["id"] if last else None,
        "critical_path_ids": path[::-1],
        "missing_jobs": sorted(definitions.keys() - groups.keys()),
        "jobs": sorted(rows.values(), key=lambda row: row["created_at"]),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path)
    parser.add_argument("jobs", type=Path)
    parser.add_argument('workflow', type=Path)
    parser.add_argument('--logs', type=Path, help='GitHub job logs under JOB_ID/logs')
    args = parser.parse_args()
    try:
        import yaml
    except ImportError:
        parser.error("Install PyYAML to read workflow YAML")
    try:
        result = analyze(json.loads(args.run.read_text()), json.loads(args.jobs.read_text()),
                         yaml.safe_load(args.workflow.read_text()))
        if args.logs:
            for row in result['jobs']:
                path = args.logs / str(row['id']) / 'logs'
                if path.is_file():
                    row['evidence'] = build_evidence(path.read_text(encoding='utf-8-sig'))
    except (ValueError, KeyError, OSError, yaml.YAMLError) as error:
        parser.error(str(error))
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
