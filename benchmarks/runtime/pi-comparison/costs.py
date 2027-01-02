"""Account for warm text and probe turns in native.py and pi-work.py logs."""
import argparse
from collections import Counter, defaultdict
import csv
import json
from pathlib import Path
import re
import runpy

import native

HERE = Path(__file__).resolve().parent
PI = runpy.run_path(str(HERE / "pi-work.py"))
KINDS = dict(SELECT="reads", WITH="reads", INSERT="dml", DELETE="dml", UPDATE="dml",
             REPLACE="dml", PRAGMA="pragmas", BEGIN="controls", COMMIT="controls", ROLLBACK="controls")


def pi_rule(sql):
    if sql in ("BEGIN IMMEDIATE", "COMMIT"):
        return "durability", "transaction", "A crash can publish a task without its state changes."
    table = re.search(r'(?:FROM|UPDATE|INTO) "?([\w.:]+)', sql)[1].split(":")[-1]
    key = table.removeprefix("chord_").removeprefix("durable_")
    family = {"document_revisions": "revisions", "meta": "metadata"}.get(key, key)
    feature, loss = {
        "metadata": ("journal", "Record IDs or commit sequences can collide."),
        "record_ids": ("identity", "The same global ID can represent conflicting record types."),
        "documents": ("documents", "A stale revision can replace newer state."),
        "revisions": ("documents", "Obsolete revisions accumulate." if sql.startswith("DELETE")
                      else "Committed content disappears."),
        "tasks": ("execution", "Generation or tool work can be lost or repeated on restart."),
        "entries": ("transcript", "Visible history and model input lose a message."),
        "submissions": ("inbox", "A submission can repeat or its waiter can remain unresolved."),
    }[family]
    return feature, family, loss


def rust(path, case):
    totals = native.parse(path, case, "sql")
    calls, steps = Counter(), Counter()
    events = []
    for line in path.read_text().splitlines():
        if line.startswith("SQL "):
            _, _, n, vm, sql = line.split(" ", 4)
            calls[sql] += int(n)
            steps[sql] += int(vm)
        elif line.startswith("ORDER "):
            _, vm, sql = line.split(" ", 2)
            events.append(dict(sql=sql, steps=int(vm)))
            calls[sql] -= 1
            steps[sql] -= int(vm)
    assert events and not any(calls.values()) and not any(steps.values()), path
    return events, totals


def account(path, engine, mode, events, totals, rules, statements, transactions):
    run = dict(engine=engine, mode=mode, file=path.name)
    tx = None
    number = commits = 0
    counts = Counter()
    for i, event in enumerate(events, 1):
        sql = event["sql"]
        verb = sql.split()[0]
        kind = KINDS[verb]
        if verb == "BEGIN":
            assert tx is None, path
            number += 1
        if tx is None:
            tx = dict(**run, transaction=number if verb == "BEGIN" else "outside",
                      first=i, last=i, end="", reads=0, dml=0, pragmas=0, controls=0, tasks="")
            transactions.append(tx)
        tx["last"] = i
        tx[kind] += 1
        counts[kind] += 1
        if event.get("tasks"):
            tx["tasks"] = " ".join([tx["tasks"], *event["tasks"]]).strip()
        rule = rules[sql] if engine == "rustX" else pi_rule(sql)
        statements.append(dict(**run, event=i, transaction=tx["transaction"], kind=kind,
                               vm=event.get("steps", ""), feature=rule[0], pi_family=rule[1],
                               loss=rule[2], sql=sql))
        if tx["transaction"] == "outside":
            assert kind in ("reads", "pragmas"), (path, sql)
            tx = None
        elif verb in ("COMMIT", "ROLLBACK"):
            tx["end"] = verb
            commits += verb == "COMMIT"
            tx = None
    assert tx is None and commits == totals["commits"], path
    assert all(counts[k] == totals[k] for k in ("reads", "dml")), path
    return dict(**run, **{k: counts[k] for k in ("reads", "dml", "pragmas", "controls")},
                **{k: totals[k] for k in ("commits", "changes", "frames", "wal_bytes")})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("logs", "pi", "out"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--catalog", type=Path, default=HERE / "costs.json")
    args = parser.parse_args()
    if not __debug__:
        parser.error("Enable assertions")
    args.out.mkdir(parents=True)
    rules = json.loads(args.catalog.read_text())
    samples = []
    used = {}
    for mode, case in (("text", "text"), ("probe", "tool")):
        paths = sorted(args.logs.glob(f"{case}-*-candidate-sql.log"))
        assert paths, case
        for path in paths:
            events, totals = rust(path, case)
            samples.append((path, "rustX", mode, events, totals))
            for event in events:
                sql = event["sql"]
                used[sql] = rules.get(sql, ["", "", ""])
    catalog = args.out / "costs.json"
    catalog.write_text(json.dumps(used, indent=2, sort_keys=True) + "\n")
    missing = [sql for sql, fields in used.items() if len(fields) != 3 or not all(fields)]
    if missing:
        raise SystemExit(f"{len(missing)} unmapped statements. Fill blank fields in {catalog}:\n" +
                         "\n".join(missing))

    identity = json.loads((args.pi / "identity.json").read_text())
    assert identity["pi"] == PI["PI"] and identity["runs"] > 0
    for engine in ("durable", "roam"):
        for mode in ("text", "probe"):
            for n in range(identity["runs"]):
                path = args.pi / f"{engine}-{mode}-{n}.json"
                row = json.loads(path.read_text())
                assert (row["side"], row["mode"]) == (engine, mode)
                totals = PI["classify"](row)["totals"]
                assert not totals["prepares"], path
                samples.append((path, engine, mode, row["events"], totals))

    statements, transactions = [], []
    totals = [account(*sample, used, statements, transactions) for sample in samples]
    by_family = defaultdict(Counter)
    for row in statements:
        key = (row["engine"], row["mode"], row["file"], row["pi_family"], row["feature"])
        by_family[key][row["kind"]] += 1
    families = [dict(engine=engine, mode=mode, file=file, pi_family=family, feature=feature,
                     reads=c["reads"], dml=c["dml"], pragmas=c["pragmas"], controls=c["controls"])
                for (engine, mode, file, family, feature), c in sorted(by_family.items())]
    for name, rows in (("statements", statements), ("transactions", transactions),
                       ("families", families), ("totals", totals)):
        with (args.out / f"{name}.csv").open("w", newline="") as out:
            writer = csv.DictWriter(out, fieldnames=rows[0])
            writer.writeheader()
            writer.writerows(rows)


if __name__ == "__main__":
    main()
