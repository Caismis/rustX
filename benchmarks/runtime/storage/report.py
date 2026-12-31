import csv
import itertools
import json
import math
import re
import statistics
import sys
from collections import Counter, defaultdict
from pathlib import Path

from envelopes import CASES


def read(log, passed=1):
    contents = log.read_text()
    assert f"test result: ok. {passed} passed; 0 failed" in contents, log
    result = defaultdict(list)
    for kind, obj in re.findall(
        r"\b(history|index|stages|recall|write|write_sql|recall_wire) (\{[^\n]+\})", contents
    ):
        result[kind].append(json.loads(obj))
    return result


def group(rows, *keys):
    groups = defaultdict(list)
    for row in rows:
        groups[tuple(row[key] for key in keys)].append(row)
    return sorted(groups.items())


def spread(values, scale=1):
    data = sorted(x / scale for x in values)
    if not data:
        return "NA"
    p95 = data[math.ceil(len(data) * 0.95) - 1]
    return "/".join(f"{v:.3f}" for v in (statistics.median(data), p95, data[0], data[-1]))


def times(rows):
    return {
        name.removesuffix("ns") + "us": spread((row[name] for row in rows), 1000)
        for name in ("wall_ns", "cpu_ns")
    }


def disk_calls(trace):
    for line in trace.read_text().splitlines():
        match = re.search(r"(\d+)\.(\d{6}) (f(?:data)?sync)\((\d+)\)\s+= (\S+)", line)
        if match:
            secs, micros, op, fd, status = match.groups()
            assert status == "0", line
            yield int(secs) * 10**9 + int(micros) * 1000, op, int(fd)
        else:
            assert "sync(" not in line and "sync resumed" not in line, line


def sync_calls(root, count):
    calls = []
    for line in (root / f"{count}-sync.calls").read_text().splitlines():
        stamp, op, fd, result = line.split()
        assert op in ("fsync", "fdatasync") and result == "0", line
        calls.append((int(stamp), op, int(fd)))
    assert calls
    if count == 1000:
        traced = list(disk_calls(root / f"{count}-sync.trace"))
        assert len(traced) == len(calls)
        for expected, actual in zip(sorted(traced), sorted(calls), strict=True):
            assert expected[1:] == actual[1:] and abs(expected[0] - actual[0]) < 100_000_000
    return calls


def corpus(root, count, tables):
    base = {"side": root.name, "messages": count}
    operations = set(
        itertools.product(
            ("plain", "compacted", "fork", "reopen", "writer"),
            ("scope", "ordinals", "items", "neighbors", "range", "tail"),
        )
    )
    operations.update(
        itertools.product(
            ("warm", "reopen", "writer"),
            ("strict", "relaxed", "frequent", "continuation", "df", "candidate", "cjk"),
        )
    )
    automatic = set(itertools.product(("warm", "reopen", "writer"), ("rare", "common", "absent")))
    data = defaultdict(list)
    for i in (1, 2, 3):
        run = read(root / f"{count}-{i}.log")
        assert all(r["count"] == count for batch in run.values() for r in batch)
        assert Counter((r["mode"], r["op"]) for r in run["history"]) == Counter(operations)
        assert len(run["index"]) == 1
        assert run["index"][0]["docs"] == count + 5
        assert run["index"][0]["initial_entries"] <= 256
        assert sorted(r["kind"] for r in run["write_sql"]) == ["text", "tool"]
        for name, keys, expected in [
            ("stages", (), {()}),
            ("recall", ("mode", "probe"), automatic),
            ("write", ("kind",), {("text",), ("tool",)}),
        ]:
            batches = group(run[name], *keys)
            assert {k for k, _ in batches} == expected
            for _, batch in batches:
                assert sorted(row["sample"] for row in batch) == list(range(-1, 5))
        for kind, batch in run.items():
            data[kind].extend(r for r in batch if r.get("sample", 0) >= 0)
    for (mode, op), batch in group(data["history"], "mode", "op"):
        assert all(len(b["ns"]) == 5 for b in batch)
        samples = [sample for r in batch for sample in r["ns"]]
        tables["operations"].append(
            dict(
                **base,
                mode=mode,
                op=op,
                n=len(samples),
                wall_us=spread((s[1] for s in samples), 1000),
                cpu_us=spread((s[0] for s in samples), 1000),
                **{
                    k: statistics.median(r[k] for r in batch)
                    for k in ("queries", "rows", "steps", "prepares")
                },
                rss_kib=statistics.median(r["rss_kib"][0] for r in batch),
                peak_kib=max(r["rss_kib"][1] for r in batch),
            )
        )
    for (mode, probe), batch in group(data["recall"], "mode", "probe"):
        skipped = Counter(r["skip"] for r in batch)
        good = [r for r in batch if r["skip"] in (None, "NoQualifiedPointers")]
        assert all(r["query"] for r in batch)
        assert all(r["hits"] == int(probe == "rare") for r in good)
        assert all(bool(r["bytes"]) == bool(r["hits"]) for r in batch)
        tables["recall"].append(
            dict(
                **base,
                mode=mode,
                probe=probe,
                n=len(batch),
                queries=sum(r["query"] for r in batch),
                hits=sum(r["hits"] for r in batch),
                lookup_failed=skipped["LookupFailed"],
                skipped=len(batch) - len(good) - skipped["LookupFailed"],
                no_hit=sum(r["hits"] == 0 for r in good),
                over_50ms=sum(r["wall_ns"] > 50_000_000 for r in batch),
                completed_us=spread((r["wall_ns"] for r in good), 1000),
                **times(batch),
            )
        )
    indexes = data["index"]
    exhausted = sum(r["initial_coverage"] == "BudgetExhausted" for r in indexes)
    timed_out = sum(r["initial_coverage"] == "TimedOut" for r in indexes)
    assert exhausted + timed_out == len(indexes)
    tables["setup"].append(
        dict(
            **base,
            indexed=statistics.median(r["docs"] for r in indexes),
            initial_entries=statistics.median(r["initial_entries"] for r in indexes),
            budget_exhausted=exhausted,
            timed_out=timed_out,
            initial_over_50ms=sum(r["initial_ns"] > 50_000_000 for r in indexes),
            initial_ms=spread((r["initial_ns"] for r in indexes), 1e6),
            backfill_ms=spread((r["setup_ns"] for r in indexes), 1e6),
            **{
                op + "_us": spread((r[op + "_ns"] for r in data["stages"]), 1000)
                for op in ("open", "extract", "rank", "render")
            },
        )
    )
    events = sync_calls(root, count)
    log = root / f"{count}-sync.log"
    traced = read(log)["write_sql"]
    assert [(r["count"], r["kind"]) for r in traced] == [(count, "text"), (count, "tool")], log
    text, tool = traced
    assert (
        min(events)[0]
        <= text["begin_ns"]
        < text["end_ns"]
        < tool["begin_ns"]
        < tool["end_ns"]
        <= max(events)[0]
    ), log
    for (kind,), batch in group(data["write"], "kind"):
        (record,) = [r for r in traced if r["kind"] == kind]
        for r in data["write_sql"]:
            if r["kind"] == kind:
                assert r["sizes"] == record["sizes"]
                assert (r["begins"], r["commits"]) == (record["begins"], record["commits"])
        syncs = Counter(op for ts, op, _ in events if record["begin_ns"] <= ts <= record["end_ns"])
        tables["writes"].append(
            dict(
                **base,
                kind=kind,
                n=len(batch),
                **times(batch),
                begins=record["begins"],
                commits=record["commits"],
                fsync=syncs["fsync"],
                fdatasync=syncs["fdatasync"],
                appended_messages=record["sizes"]["messages"],
                **{k: v for k, v in record["sizes"].items() if k != "messages"},
            )
        )
        for stage, (calls, prepares, rows, steps) in record["phases"].items():
            tables["sql"].append(
                dict(
                    **base,
                    kind=kind,
                    stage=stage,
                    calls=calls,
                    prepares=prepares,
                    rows=rows,
                    steps=steps,
                )
            )


def envelopes(root, tables):
    rows = []
    for i in (1, 2, 3):
        trial = (root / f"envelopes-{i}.jsonl").read_text().splitlines()
        batch = [json.loads(line) for line in trial]
        assert Counter((r["case"], r["sample"]) for r in batch) == Counter(
            itertools.product(CASES, range(-1, 5))
        )
        rows.extend(r for r in batch if r["sample"] >= 0)
    for (case,), batch in group(rows, "case"):
        tables["envelopes"].append(dict(side=root.name, case=case, n=len(batch), **times(batch)))


def provider(root, tables):
    scenarios = {
        "conversation_recall_" + case for case in ("with_pointers", "cue_fallback", "missing_index")
    }
    rows = []
    for i, j in itertools.product(range(1, 4), range(6)):
        batch = read(root / f"wire-{i}-{j}.log", 3)["recall_wire"]
        assert Counter(r["scenario"] for r in batch) == Counter(scenarios)
        if j:
            rows.extend(batch)
    for (scenario,), batch in group(rows, "scenario"):
        assert all(r["requests"] == 3 and r["scopes"] == 1 for r in batch)
        assert all(r["lookups"] == int(not scenario.endswith("cue_fallback")) for r in batch)
        assert all((r["pointer_tokens"] > 0) == scenario.endswith("with_pointers") for r in batch)
        tables["provider"].append(
            {
                "side": root.name,
                "scenario": scenario,
                "n": len(batch),
                "requests": batch[0]["requests"],
                **{
                    label: spread(r[label] for r in batch)
                    for label in ("histories", "scopes", "lookups")
                },
                "pointer_tokens": statistics.median(r["pointer_tokens"] for r in batch),
                "wall_ms": spread((r["wall_ns"] for r in batch), 1e6),
            }
        )


def plans(log):
    text = log.read_text()
    assert "test result: ok. 1 passed; 0 failed" in text, log
    header = text.index("postings\tvisible\t")
    rows = list(
        csv.DictReader(
            (line for line in text[header:].splitlines() if "\t" in line), delimiter="\t"
        )
    )
    cases = [
        (postings, visible, role, 1 if role == "assistant" else visible)
        for postings, visible, role in itertools.product(
            (2048, 3048, 12048, 102048),
            (5, 12, 16, 32, 64, 128, 256, 512, 1024, 2048),
            ("all", "assistant"),
        )
    ]
    for total, label, hits in itertools.product(
        (16384, 65536),
        ("single", "sparse", "conjunction", "disjunction", "fragments"),
        (*range(1, 11), 12, 16),
    ):
        stride = 5 if label == "sparse" else 1
        parts = 3 if label == "fragments" else 1
        cases.append((total // stride * parts, hits * stride, label, hits))
    assert Counter(
        (int(r["postings"]), int(r["visible"]), r["filter"], int(r["hits"])) for r in rows
    ) == Counter(cases)
    for row in rows:
        eligible = 1 if row["filter"] == "assistant" else int(row["visible"])
        by_posting = eligible > 1 and int(row["postings"]) <= 64 * eligible
        count = "fts" if by_posting else "ordinal"
        page = "fts" if int(row["hits"]) >= 6 else count
        assert (row["count_plan"], row["page_plan"]) == (count, page), row
        for key, value in row.items():
            if key.endswith("_us"):
                median, p95, low, high = map(int, value.split("/"))
                assert 0 <= low <= median <= p95 <= high
    return rows


def report(raw, out):
    tables = defaultdict(list)
    tables["plans"] = plans(raw / "after" / "plans.log")
    for side in ("before", "after"):
        for n in (1000, 10000, 100000):
            corpus(raw / side, n, tables)
        envelopes(raw / side, tables)
        provider(raw / side, tables)
    for _, pair in group(tables["writes"], "messages", "kind"):
        before, after = pair
        for key in (
            "begins",
            "commits",
            "entries",
            "appended_messages",
            "frozen_requests",
            "input_bytes",
        ):
            assert before[key] == after[key], (key, before, after)
    out.mkdir(parents=True, exist_ok=True)
    for table, batch in tables.items():
        with (out / f"{table}.tsv").open("w") as f:
            writer = csv.DictWriter(f, list(batch[0]), delimiter="\t", lineterminator="\n")
            writer.writeheader()
            writer.writerows(batch)


if __name__ == "__main__":
    report(*map(Path, sys.argv[1:]))
