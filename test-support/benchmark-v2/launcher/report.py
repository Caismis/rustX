"""Deduplicate repeated inventories and retain every outcome, including timeouts."""

import collections
import hashlib
import json
import lzma


def summarize(work, here, parse_dev, case, head, base):
    out = work / "report"
    catalogs = {}
    rows = []
    inputs = (work / "r/inputs.sha256").read_text()
    assert inputs == (work / "v/inputs.sha256").read_text()
    paths = [
        work / suite / suffix
        for suite in ("dev", "web", *(f"shard{i}" for i in range(1, 7)))
        for suffix in ("runs.jsonl", "retry/runs.jsonl")
    ]
    for path in paths:
        suite = path.relative_to(work).parts[0]
        if not path.exists():
            continue
        for line in path.read_text().splitlines():
            row = json.loads(line)
            key = row["key"]
            log = path.parent / (key + ".log")
            assert hashlib.sha256(log.read_bytes()).hexdigest() == row["log_sha256"]
            row["suite"] = suite
            if path.parent.name == "retry":
                row["retry"] = True
            if suite.startswith("shard"):
                row["inventory"] = (
                    "browser-" + key.split("-")[0] + "-" + key.split("-")[-1]
                )
                events = path.parent / (key + ".json.events")
                if not log.with_suffix(".json").exists() and events.exists():
                    for event in map(json.loads, events.read_text().splitlines()):
                        name = event["id"] + "@"
                        row["missing"].remove(name)
                        if event["status"] == "skipped":
                            row["ignored"].append(name)
                        elif event["status"] != "passed":
                            row["failed"].append(name)
                            row["diagnostics"][name] = event.get(
                                "error", event["status"]
                            )
                if "awk: cannot open" in log.read_text():
                    row["startup_error"] = "server log absent before awk"
                if (
                    row["missing"]
                    and not row["failed"]
                    and not row["ignored"]
                    and not events.exists()
                    and not log.with_suffix(".json").exists()
                ):
                    row["missing"] = "all results unavailable"
            if key.count("-") == 1:
                row["suite"] = "qualification"
            elif suite in ("dev", "web"):
                if suite == "dev":
                    parse_dev(row, log.read_text())
                ids = row.pop("ids")
                mode, _, _, arm = key.split("-")
                name = "dev-" + mode if suite == "dev" else "vitest-" + arm
                if catalogs.setdefault(name, ids) != ids:
                    name += "-" + key
                    catalogs[name] = ids
                    row["inventory_drift"] = True
                row["inventory"] = name
                for field in ["failed", "ignored"]:
                    row[field] = sorted(ids.index(i) for i in row[field])
                if suite == "web" and log.with_suffix(".json").exists():
                    data = json.loads(log.with_suffix(".json").read_text())
                    failures = [
                        a
                        for s in data["testResults"]
                        for a in s["assertionResults"]
                        if a["status"] == "failed"
                    ]
                    row.pop("diagnostics", None)
                    row["diagnostics"] = dict(
                        collections.Counter(
                            a["failureMessages"][0].splitlines()[0][:140]
                            for a in failures
                        )
                    )
            rows.append(row)
    for path in sorted((work / "browser").glob("*.json")):
        data = json.loads(path.read_text())
        tests = data["tests"]
        assert len({t["id"] for t in tests}) == len(tests)
        assert len(data["shards"]) == 6
        assert sorted({t["file"] for t in tests}) == sorted(
            name for shard in data["shards"] for name in shard
        )
        catalogs["browser-" + path.stem] = {t["id"]: t["title"] for t in tests}
        catalogs["shards-" + path.stem] = data["shards"]
    catalog = lzma.compress(
        json.dumps(catalogs, ensure_ascii=False, sort_keys=True).encode()
    )
    (out / "inventory.json.xz").write_bytes(catalog)
    paths = [
        here.parent / "public.tsv",
        *sorted(here.glob("*.patch")),
        *sorted(here.glob("*.mjs")),
    ]
    hashes = {p.name: hashlib.sha256(p.read_bytes()).hexdigest() for p in paths}
    hashes["inventory.json.xz"] = hashlib.sha256(catalog).hexdigest()
    logs = {
        r["key"]: (work / "dev" / (r["key"] + ".log")).read_text()
        for r in rows
        if r["suite"] in ("qualification", "dev")
    }
    bundle = lzma.compress(json.dumps(logs, ensure_ascii=False).encode())
    (out / "dev-logs.json.xz").write_bytes(bundle)
    hashes["dev-logs.json.xz"] = hashlib.sha256(bundle).hexdigest()
    evidence = {
        "case": case,
        "production": head,
        "baseline_checks": base,
        "seed": 757,
        "scale": 2,
        "sha256": hashes,
        "native_and_locks": inputs.splitlines(),
        "setup_s": {
            p.name: int((p / "setup.seconds").read_text())
            for p in [work / "r", work / "v", *sorted(work.glob("s[1-6]"))]
            if (p / "setup.seconds").exists()
        },
        "runs": rows,
    }
    with (out / "evidence.json").open("w") as f:
        print(
            json.dumps(evidence, ensure_ascii=False, separators=(",", ":")).replace(
                '},{"key":', '},\n{"key":'
            ),
            file=f,
        )
    print(collections.Counter((r["suite"], r["status"]) for r in rows))
