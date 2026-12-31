"""Audit the published inventories and counts without re-running the owners."""

import collections
import hashlib
import json
import lzma
from pathlib import Path

here = Path(__file__).resolve().parent
record = json.loads((here / "evidence.json").read_text())
for name, digest in record["sha256"].items():
    path = (here.parent if name == "public.tsv" else here) / name
    assert hashlib.sha256(path.read_bytes()).hexdigest() == digest, name
inventory = json.loads(lzma.decompress((here / "inventory.json.xz").read_bytes()))
rows = record["runs"]
logs = json.loads(lzma.decompress((here / "dev-logs.json.xz").read_bytes()))
assert record["production"].startswith("4866c45d9") and record[
    "baseline_checks"
].startswith("6f193671d")
assert len(logs) == 32
for row in rows:
    if row["suite"] not in ("qualification", "dev"):
        continue
    log = logs[row["key"]]
    assert hashlib.sha256(log.encode()).hexdigest() == row["log_sha256"]
    if row["suite"] == "qualification":
        side = row["key"].split("-")[0]
        assert row["revision"] == record["case"].get(side, record["production"])
        omitted = side in ("affected", "fault")
        assert row["exit"] == (10 if omitted else 0)
        assert (
            "workspace omitted" if omitted else "canonical workspace admitted"
        ) in log.splitlines()
    elif row["status"] == "matched_failure":
        assert "-   initialWorkspaces:" in log and row["exit"] == 1
    elif row["status"] == "test_timeout":
        assert "test timed out after" in log
    else:
        assert row["exit"] == 0 and row["status"] == "pass"
qualification = [r for r in rows if r["suite"] == "qualification"]
assert len(qualification) == 8
for side in ["affected", "reference", "clean", "fault"]:
    pair = [r for r in qualification if r["key"].startswith(side + "-")]
    assert {r["key"] for r in pair} == {side + "-1", side + "-2"}
    assert len({r["source_sha256"] for r in pair}) == 1
    assert all(
        r["status"] == ("matched_failure" if side in ["affected", "fault"] else "pass")
        for r in pair
    )
assert set(inventory["dev-retention"]) - set(inventory["dev-discovery"]) == {
    "an explicit Web execution binding controls its own Workspace scope",
    "missing rustx-execution-client prevents launch before any child starts",
}
for mode in ["retention", "discovery"]:
    a, c, o = [
        inventory[f"browser-{mode}-{arm}"] for arm in ["base", "combined", "omit"]
    ]
    assert a == o and a.items() <= c.items()
    assert len(c) - len(o) == 3 and all(
        "client-properties.spec.ts" in c[k] for k in c.keys() - o.keys()
    )
for arm in ["base", "combined", "omit"]:
    before, after = [
        inventory[f"browser-{mode}-{arm}"] for mode in ["retention", "discovery"]
    ]
    assert after.items() <= before.items() and len(before) - len(after) == 3
    assert all(
        before[k].startswith(("dev-launcher.spec.ts", "plaintext-lan.spec.ts"))
        for k in before.keys() - after.keys()
    )
a, c, o = [
    collections.Counter(inventory["vitest-" + arm])
    for arm in ["base", "combined", "omit"]
]
assert a <= o <= c and (o - a).total() == 2 and (c - o).total() == 4
assert {t.split(" > ")[-1] for t in c - o} == {
    "reconstructs native read cuts and transcript order across mixed full and delta deliveries",
    "shows the reread value and offers review after uncertain workspace resets",
    "delivers ordered changes and retirement across UTF-8 partitions through the buffer limit",
    "retires each operation independently across reordered, duplicate and late notifications",
}
expected = {
    f"{mode}-{rep}-{side}-{arm}"
    for mode in ["retention", "discovery"]
    for rep in (1, 2)
    for side in ["clean", "fault"]
    for arm in ["base", "combined", "omit"]
}
for suite in ["dev", "web", *(f"shard{i}" for i in range(1, 7))]:
    trials = [r for r in rows if r["suite"] == suite]
    counts = collections.Counter(r["status"] for r in trials)
    keys = {r["key"] for r in trials}
    assert keys <= expected
    print(suite, dict(counts), "missing cells", len(expected - keys))
    if suite == "dev":
        assert len(trials) == len(expected) == len(keys)
        for r in trials:
            assert len(inventory[r["inventory"]]) == (
                62 if r["key"].startswith("retention") else 60
            )
            if r["key"].startswith("retention"):
                assert r["status"] == (
                    "matched_failure" if "-fault-" in r["key"] else "pass"
                )
            if r["status"] == "matched_failure":
                assert len(r["failed"]) == 1 and inventory[r["inventory"]][
                    r["failed"][0]
                ].startswith("Web creates one token/config")
