import json
import os
import re
import statistics
import subprocess
import sys
from collections import Counter, defaultdict
from pathlib import Path

LOOPS = [f"m{i}" for i in range(6)]
CASES = ["1000", *LOOPS, "10000", "100000"]
OUTPUT = re.compile(r"\b(selection|persistence|reopen|million|expanded|recovery) (\{.+\})")


def collect(bins, raw):
    env = dict(os.environ, RUSTX_REQUIRE_PROVIDER_EMULATOR="1")
    for trial in range(3):
        sides = ["after", "before"] if trial % 2 else ["before", "after"]
        for case in CASES:
            loop = case in LOOPS
            harness = "conformance" if loop else "rustx"
            test = "measure_million_token_window" if loop else "measure_frozen_history"
            env["RUSTX_MEASURE_MESSAGES"] = case
            for side in sides:
                log = raw / str(trial) / side / f"{case}.log"
                log.parent.mkdir(parents=True, exist_ok=True)
                print(log, flush=True)
                with log.open("x") as stream:
                    subprocess.run(
                        [bins / side / harness / "tests", "--test-threads=1",
                         "--ignored", "--nocapture", test],
                        env=env, stdout=stream, stderr=subprocess.STDOUT, check=True,
                    )
                read(log)


def read(log):
    text = log.read_text()
    assert "test result: ok. 1 passed; 0 failed" in text, log
    rows = [(name, json.loads(payload)) for name, payload in OUTPUT.findall(text)]
    assert len(rows) == (7 if log.stem in LOOPS else 32), log
    return rows


def extract(raw):
    for case in CASES:
        for name, data in read(raw / f"{case}.log"):
            if case in LOOPS:
                data["sample"] = int(case[1:])
            yield dict(kind=name, **data)


def identity(row):
    fields = ("trial", "kind", "mode", "messages", "tool", "turn", "sample")
    return tuple(row.get(key) for key in fields)


def validate(rows):
    unique = {identity(row): row for row in rows}
    assert len(unique) == len(rows)
    trials = {row["trial"] for row in rows}
    assert trials == {0, 1, 2}
    for trial in trials:
        expected = set()
        for mode in ("fork", "sparse"):
            for messages in [int(n) for n in CASES if n not in LOOPS]:
                for kind in ("selection", "reopen"):
                    expected.add((trial, kind, mode, messages, None, None, None))
                for tool in (False, True):
                    for sample in range(-1, 6):
                        expected.add((trial, "persistence", mode, messages, tool, None, sample))
        for sample in range(len(LOOPS)):
            for kind in ("million", "expanded"):
                for turn in range(3):
                    expected.add((trial, kind, None, None, None, turn, sample))
            expected.add((trial, "recovery", None, None, None, None, sample))
        assert expected == {key for key in unique if key[0] == trial}
    for row in rows:
        kind = row["kind"]
        if kind == "recovery":
            assert row["read_us"] > 0 and row["reconstruct_us"] > 0
        if kind == "reopen":
            assert row["read_us"] > 0 and row["bytes"] > 0
        if kind == "selection":
            assert row["head_us"] > 0 and row["projected_us"] > 0
            n = row["messages"]
            expected = (n + 5, 0, 0, 0) if row["mode"] == "fork" else (10, 1, n - 9, 1)
            fields = ("originals", "derived", "sources", "activation")
            assert tuple(row[k] for k in fields) == expected
        if kind == "expanded":
            turn = row["turn"]
            assert 0 < row["bytes"] <= 64 * 1024 * 1024
            assert row["provider_bytes"] > 0
            assert row["originals"] == [1027, 1029, 6][turn]
            assert row["refs"] == ([[0, 1]] if turn == 2 else [])
        if kind in {"persistence", "million"}:
            work = row["work"]
            fields = {"wall_us", "files", "live", "allocated", "input", "request", "documents"}
            assert work.keys() == fields | {"stages"}
            assert all(type(work[key]) is int for key in fields)
            assert work["wall_us"] > 0
            stages = work["stages"]
            for calls, micros in stages.values():
                assert calls > 0 and micros >= 0
            count = 1 + row.get("tool", False)
            for key in ("freeze", "commit_start", "hash_input", "encode_input", "save_request"):
                assert stages[key][0] == count
            assert stages["projected_history"][0] > 0
            assert 0 < work["input"] < work["request"] <= work["documents"]
            if kind == "million":
                assert row["compactions"] == (row["turn"] > 0)
            else:
                assert stages["load_head"][0] == count
    return unique


def values(row):
    if "work" not in row:
        return {k: v for k, v in row.items() if k.endswith("_us") or k.endswith("bytes")}
    work = row["work"]
    return {**{k: v for k, v in work.items() if k != "stages"},
            **{k + "_us": v[1] for k, v in work["stages"].items()}}


def compare(before, after):
    assert before.keys() == after.keys()
    grouped = defaultdict(list)
    totals = defaultdict(Counter)
    for key, left in before.items():
        right = after[key]
        trial, kind, mode, count, tool, turn, sample = key
        if kind in ("persistence", "million"):
            baseline = left["work"]["stages"].keys()
            assert "seal_history" not in baseline
            assert right["work"]["stages"].keys() == baseline | {"seal_history"}
        if kind in ("reopen", "expanded"):
            assert left["bytes"] == right["bytes"]
        if kind == "expanded":
            assert left["provider_bytes"] == right["provider_bytes"]
        if sample is not None and (sample < 0 or (not mode and sample == 0)):
            continue
        if mode:
            group = (mode, count) + (("tool" if tool else "text",) if tool is not None else ())
        else:
            group = ("loop", turn) if turn is not None else ("loop",)
        for side, data in [("before", left), ("after", right)]:
            metrics = values(data)
            if kind == "million":
                totals[trial, sample, side].update(metrics)
            for metric, value in metrics.items():
                grouped[*group, kind, metric, side].append(value)
    for (_, _, side), metrics in totals.items():
        for metric, value in metrics.items():
            grouped["loop", "total", "million", metric, side].append(value)
    print("case\tkind\tmetric\tside\tn\tp50\tp95\tmin\tmax")
    for key, series in grouped.items():
        *group, kind, metric, side = key
        series.sort()
        print("/".join(map(str, group)), kind, metric, side, len(series),
              statistics.median(series), series[(95 * len(series) - 1) // 100],
              series[0], series[-1], sep="\t")


def report(folder):
    def load(side):
        rows = [json.loads(line) for line in (folder / f"{side}.jsonl").read_text().splitlines()]
        return validate(rows)

    compare(load("before"), load("after"))


def export(raw, folder):
    folder.mkdir(parents=True, exist_ok=True)
    for side in ["before", "after"]:
        with (folder / f"{side}.jsonl").open("w") as stream:
            for trial in range(3):
                for row in extract(raw / str(trial) / side):
                    print(json.dumps(dict(trial=trial, **row), separators=(",", ":")), file=stream)
    report(folder)


if __name__ == "__main__":
    {"collect": collect, "export": export, "report": report}[sys.argv[1]](*map(Path, sys.argv[2:]))
