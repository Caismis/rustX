import csv
import itertools
import json
import math
import statistics
import sys
from collections import defaultdict
from pathlib import Path


def read(path):
    return [json.loads(line) for line in path.read_text().splitlines()]


def write(out, name, rows):
    with (out / f"{name}.tsv").open("w") as stream:
        writer = csv.DictWriter(stream, list(rows[0]), delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)


def distribution(values, scale=1):
    values = sorted(value / scale for value in values)
    p95 = values[math.ceil(len(values) * 0.95) - 1]
    return "/".join(f"{v:.3f}" for v in (statistics.median(values), p95, min(values), max(values)))


def measurements(root, label, key, stable, fields=()):
    groups = defaultdict(list)
    for sample in read(root / f"{label}.jsonl"):
        if sample["sample"] >= 0:
            groups[tuple(sample[k] for k in key)].append(sample)
    result = []
    invariants = {}
    for identity, rows in sorted(groups.items()):
        assert sorted(row["sample"] for row in rows) == sorted(list(range(5)) * 3), identity
        values = {k: rows[0][k] for k in stable}
        assert all(all(row[k] == v for k, v in values.items()) for row in rows), identity
        invariants[identity] = values
        times = {
            k.replace("_ns", "_us"): distribution([row[k] for row in rows], 1000)
            for k in ("cpu_ns", "wall_ns", *fields)
        }
        counters = {
            k: v
            for k, v in rows[0].items()
            if k not in (*key, "sample", "contract") and not k.endswith("_ns")
        }
        assert all(all(row[k] == v for k, v in counters.items()) for row in rows), identity
        result.append(
            dict(
                side=root.name,
                **dict(zip(key, identity, strict=True)),
                n=len(rows),
                **times,
                **counters,
            )
        )
    return result, invariants


def workspace(root, size):
    groups = defaultdict(list)
    for iteration in range(1, 6):
        run = read(root / f"resources-{size}-{iteration}.jsonl")
        assert len(run) == 17 and run[0]["phase"] == "open"
        for prev, row in itertools.pairwise(run):
            assert row.get("fresh", True) and row.get("visible", size) == size
            groups[row["phase"]].append(
                dict(
                    row,
                    interval_us=(row["time_ns"] - prev["time_ns"]) / 1000,
                    server_ticks=row["server"]["cpu_ticks"] - prev["server"]["cpu_ticks"],
                )
            )
    for phase, rows in groups.items():
        assert len(rows) == (25 if phase == "warm" else 5)
        yield {
            "side": root.name,
            "skills": size,
            "tools": rows[0]["tools"],
            "phase": phase,
            "n": len(rows),
            "turn_ms": distribution([r["elapsed_us"] for r in rows], 1000)
            if "elapsed_us" in rows[0]
            else "",
            "refresh_ms": distribution([r["refresh_us"] for r in rows], 1000)
            if rows[0].get("refresh_us")
            else "",
            "interval_ms": distribution([r["interval_us"] for r in rows], 1000),
            "server_cpu_ticks": distribution([r["server_ticks"] for r in rows]),
            "rss_mib": distribution([r["server"]["rss_kib"] for r in rows], 1024),
            "peak_mib": distribution([r["server"]["peak_kib"] for r in rows], 1024),
            "list_pages": max(r["list_pages"] for r in rows),
            "list_bytes": max(r["mcp_bytes"] for r in rows),
        }


def trace(root, size):
    phases = defaultdict(list)
    for row in read(root / f"trace{size}.jsonl"):
        phases[row["phase"]].append(row)
    assert len(phases["warm"]) == 5 and phases["close"][-1]["live"] == 0
    for phase, rows in phases.items():
        totals = {
            k: sum(r.get(k, 0) for r in rows)
            for k in (
                "requests",
                "check-resource-revisions",
                "resolve-resource-entry",
                "read-resource-directory",
                "read-range",
                "request_bytes",
                "reply_bytes",
                "range_reply_bytes",
                "marker_opens",
                "marker_read_bytes",
                "matched",
                "unconfirmed",
                "watch_adds",
                "watch_removals",
            )
        }
        yield dict(
            side=root.name, skills=size, phase=phase, n=len(rows), **totals, live=rows[-1]["live"]
        )


def stress(root, style):
    rows = read(root / f"{style}.jsonl")
    turns = [r for r in rows if "elapsed_us" in r]
    assert len(turns) == 54 and all(r["fresh"] and r["visible"] == 100 for r in turns)
    for index, row in enumerate(turns, 1):
        yield dict(
            side=root.name,
            style=style,
            turn=index,
            phase=row["phase"],
            **row["server"],
            tree_rss_kib=row["tree_rss_kib"],
            list_pages=row["list_pages"],
            request_bytes=row["request_bytes"],
            elapsed_us=row["elapsed_us"],
            refresh_us=row["refresh_us"] if row["refresh_us"] is not None else "NA",
        )


def report(raw, out):
    out.mkdir(parents=True, exist_ok=True)
    roots = [raw / name for name in ("before", "after")]
    for label, key, stable, times in [
        (
            "input",
            ("protocol", "history_tokens", "scenario"),
            ("tokens", "items", "wire_bytes"),
            ("select_ns", "freeze_hash_ns", "budget_ns", "adapter_ns"),
        ),
        ("catalog", ("tools", "phase"), ("contract",), ()),
        ("clone", ("tools", "phase"), (), ()),
    ]:
        (before, left), (after, right) = [
            measurements(root, label, key, stable, times) for root in roots
        ]
        assert left == right and len(left) == {"input": 75, "catalog": 12, "clone": 3}[label]
        write(out, label, before + after)
    for name, rows in [("workspace", workspace), ("trace", trace)]:
        write(out, name, [row for root in roots for n in (10, 100, 500) for row in rows(root, n)])
    write(
        out,
        "stress",
        [row for root in roots for style in ("fixed", "changing") for row in stress(root, style)],
    )
    before, after = [read(root / "wire.jsonl") for root in roots]
    protocols = ("openai_chat_completions", "openai_responses", "anthropic_messages")
    expected = set(itertools.product(protocols, (40_000, 200_000, 400_000)))
    assert before == after and len(before) == len(expected)
    assert {(row["protocol"], row["prompt_bytes"]) for row in before} == expected
    assert all(len(row["requests"]) == 3 for row in before)
    write(
        out,
        "wire",
        [
            {
                "protocol": r["protocol"],
                "prompt_bytes": r["prompt_bytes"],
                "request": i,
                "wire_bytes": b,
                "tools": t,
                "normalized_sha256": digest,
            }
            for r in before
            for i, (b, t, digest) in enumerate(r["requests"], 1)
        ],
    )


if __name__ == "__main__":
    report(Path(sys.argv[1]), Path(sys.argv[2]))
