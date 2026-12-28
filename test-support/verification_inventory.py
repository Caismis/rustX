"""Summarize the Phase 1 FULL artifacts and tracked source at their revision."""

import json
import subprocess
import sys
from collections import Counter
from pathlib import Path

BASE = "c23cfb6153eb39eb8e20c12f56977f9170661dad"


def declarations():
    counts = Counter()
    for language, pattern, files in [
        ("Rust", r"#\[(tokio::)?test(\(.*\))?\]", ["*.rs"]),
        ("JS/TS", r"(test|it)\(", ["*.ts", "*.tsx", "*.mjs"]),
        ("Python", r"(async )?def test_", ["*.py"]),
    ]:
        matches = subprocess.check_output(
            ["git", "grep", "-Ec", "^[[:space:]]*" + pattern, BASE, "--", *files],
            cwd=Path(__file__).resolve().parents[1], text=True,
        )
        for line in matches.splitlines():
            _, path, count = line.split(":")
            owner = path.split("/")[0]
            if path.startswith("web-console/test/e2e/"):
                owner = "web-console/test/e2e"
            counts[language, owner] += int(count)
    return counts


def rust(root, lane):
    folder = f"rust-{lane}-inventory"
    inventory = json.loads((root / folder / f"{lane}-inventory/inventory.json").read_text())
    if inventory["manifest"]["git_head"] != BASE:
        raise ValueError(f"wrong {lane} revision")
    ran = Counter()
    for index, assigned in enumerate(inventory["shards"]):
        report = json.loads((root / f"rust-{lane}-shard-{index}/report.json").read_text())
        results = report["results"]
        if (report["shard"] != index or Counter(results.keys()) != Counter(assigned)
                or set(results.values()) != {"ok"}):
            if len(assigned) != len(set(assigned)):
                raise ValueError(f"duplicate {lane} shard {index} assignment")
            raise ValueError(f"unexpected {lane} shard {index} results")
        ran.update(results.keys())
    expected = Counter()
    rows = {}
    for path, harness in inventory["harnesses"].items():
        expected.update(f"{path}::{name}" for name in harness["runnable"])
        owner = Path(path).name.rsplit("-", 1)[0]
        passed = len(harness["runnable"])
        ignored = len(harness["ignored"])
        if passed or ignored:
            if owner in rows:
                raise ValueError(f"duplicate {lane} harness name {owner}")
            rows[owner] = (passed + ignored, passed, ignored)
    if ran != expected or ran != Counter(inventory["runnable"]) or set(ran.values()) != {1}:
        raise ValueError(f"incomplete or duplicate {lane} execution")
    return rows


def specs(suite):
    yield from suite.get("specs", [])
    for child in suite.get("suites", []):
        yield from specs(child)


def browser(root):
    inventory = json.loads((root / "browser-inventory/browser-inventory.json").read_text())
    report = json.loads((root / "web-console-browser-report/report.json").read_text())
    expected = {case["id"]: case["file"] for case in inventory["tests"]}
    if (inventory["commit"] != BASE or inventory["selection"] != "full"
            or len(expected) != len(inventory["tests"]) or len(expected) != inventory["discovered"]):
        raise ValueError("expected unique FULL browser inventory at baseline")
    found = Counter(expected.values())
    skipped = Counter()
    for spec in specs(report):
        for test in spec["tests"]:
            key = f"{spec['id']}@{test['projectName']}"
            statuses = [result["status"] for result in test["results"]]
            if expected.pop(key, None) != spec["file"] or statuses not in (["passed"], ["skipped"]):
                raise ValueError(f"unexpected browser result {key}: {statuses}")
            if statuses == ["skipped"]:
                skipped[spec["file"]] += 1
    if expected:
        raise ValueError("missing browser results")
    return {file: (n, n - skipped[file], skipped[file]) for file, n in found.items()}


if __name__ == "__main__":
    root = Path(sys.argv[1])
    print("language\towner\tdeclaration lines")
    for (language, owner), count in sorted(declarations().items()):
        print(language, owner, count, sep="\t")
    print("suite\towner\tdiscovered\tpassed\tignored/skipped")
    for suite, rows in [("contracts", rust(root, "contracts")),
                        ("boundaries", rust(root, "boundaries")), ("browser", browser(root))]:
        for owner, counts in sorted(rows.items()):
            print(suite, owner, *counts, sep="\t")
        print(suite, "TOTAL", *map(sum, zip(*rows.values())), sep="\t")
