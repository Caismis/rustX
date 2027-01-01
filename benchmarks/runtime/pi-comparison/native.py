"""Compare one warm, unobserved native turn in two disposable Git archives."""
import argparse
from contextlib import nullcontext
from hashlib import sha256
import json
import os
from pathlib import Path
import re
from statistics import median
import subprocess
import tempfile

import wal_pages

from summarize import paired


BASE = "3a113c37c0440be6462c20708b6bb1dde6f42c93"
IMPORTS = {
    "baseline": """
use rustx_durable::{SqliteConversationStore as MeterStore, sqlite::query_work as meter_sql};
use crate::message::{types::AssistantContentBlock as MeterAnswer,content::TextBlock as MeterText};
type MeterHistory = ConversationState;
""",
    "candidate": """
use rustx_session::Session as MeterStore;
mod meter_sql {
    use rustx_session::sqlite::query_work;

    pub fn take_shared() -> std::collections::BTreeMap<&'static str, query_work::ScopeWork> {
        let work = query_work::take_shared();
        // The foreign-thread control arms capture. Only the turn has ordered rows.
        for (sql, vm) in query_work::take_order() {
            println!("ORDER {vm} {}", sql.split_whitespace().collect::<Vec<_>>().join(" "));
        }
        work
    }
}
use rustx_transcript::message::{types::AssistantContentBlock as MeterAnswer,content::TextBlock as MeterText};
type MeterHistory = WorkingSet;
""",
}


def build(args):
    root = args.dir.resolve()
    root.mkdir(parents=True)
    source = root / "source"
    source.mkdir()
    rev = BASE if args.side == "baseline" else args.rev
    tree = subprocess.check_output(["git", "rev-parse", "--verify", rev + "^{tree}"], text=True).strip()
    with subprocess.Popen(["git", "archive", tree], stdout=subprocess.PIPE) as proc:
        subprocess.run(["tar", "-xC", source], stdin=proc.stdout, check=True)
        if proc.wait():
            raise RuntimeError(f"Cannot archive {tree}")
    fixture = Path(__file__).with_suffix(".rs").read_bytes()
    route = "split" if args.side == "baseline" else args.route
    admission = (Path(__file__).parent / "native" / (route + ".rs")).read_bytes()
    with (source / "src/agent/execution/test_fixtures.rs").open("ab") as out:
        out.write(IMPORTS[args.side].encode() + admission + fixture)
    env = dict(os.environ, CARGO_TARGET_DIR=str(root / "target"),
               CARGO_PROFILE_DEV_DEBUG="0", CARGO_PROFILE_TEST_DEBUG="0")
    with (root / "build.jsonl").open("w") as out:
        subprocess.run(["cargo", "test", "--no-run", "--all-features", "--lib",
                        "--locked", "--message-format=json-render-diagnostics"],
                       env=env, cwd=source, stdout=out, check=True)
    records = map(json.loads, (root / "build.jsonl").read_text().splitlines())
    binary, = [rec["executable"] for rec in records
               if rec.get("executable") and rec["target"]["name"] == "rustx"]
    meta = dict(binary=binary, side=args.side, route=route, tree=tree,
                fixture=sha256(fixture).hexdigest(), admission=sha256(admission).hexdigest(),
                rustc=subprocess.check_output(["rustc", "-Vv"], text=True))
    (root / "build.json").write_text(json.dumps(meta, indent=2))


def parse(log, case, mode):
    raw = log.read_text()
    if raw.count("1 passed; 0 failed") != 1:
        raise ValueError(f"Expected one completed test in {log}")
    result, = re.findall(r"METER (\{.+\})", raw)
    row = json.loads(result)
    assert row["wal_bytes"] == 32 + row["frames"] * (24 + row["page_bytes"])
    assert row["changes"] >= row["commits"] > 0
    if mode == "sql":
        assert raw.count("CONTROL foreign_thread=1 vm=4 idle=0") == 1
        verb = row.pop("verbs")
        assert row["commits"] == verb["COMMIT"]
        sql = [s.split(maxsplit=4) for s in raw.splitlines() if s.startswith("SQL ")]
        assert sum(int(s[3]) for s in sql) == row["vm"] > 0
        assert sum(int(s[2]) for s in sql) == sum(verb.values())
        for _, tool, _, _, text in sql:
            assert (tool == "true") == (case == "tool")
            if text.upper().startswith("WITH "):
                assert not re.search(r"\b(?:INSERT|UPDATE|DELETE|REPLACE)\b", text, re.I)
        row["reads"] = verb["SELECT"] + verb.get("WITH", 0)
        row["dml"] = sum(verb.get(k, 0) for k in ("INSERT", "UPDATE", "REPLACE", "DELETE"))
        row["pragmas"] = verb.get("PRAGMA", 0)
    else:
        assert min(row[k] for k in ("cpu_us", "wall_us", "peak_kib")) > 0
    return row


def measure(args):
    if not __debug__ or args.pairs < 1:
        raise ValueError("Enable Python assertions and request at least one pair")
    roots = {side: getattr(args, side).resolve() for side in IMPORTS}
    meta = {side: json.loads((root / "build.json").read_text()) for side, root in roots.items()}
    assert all(meta[s]["side"] == s for s in roots)
    for field in ("rustc", "fixture"):
        assert meta["baseline"][field] == meta["candidate"][field]
    args.out.mkdir(parents=True)
    (args.out / "builds.json").write_text(json.dumps(meta, indent=2))
    summary = {}
    for case in ("text", "tool"):
        rows = {side: {} for side in roots}
        for n in range(args.pairs):
            order = tuple(roots)[::-1] if n % 2 else tuple(roots)
            for mode in ("clock", "sql"):
                for side in order:
                    log = args.out / f"{case}-{n}-{side}-{mode}.log"
                    env = dict(os.environ, METER_CASE=case, METER_PASS=mode)
                    pages = args.pages and mode == "sql"
                    env.pop("METER_PAGES", None)
                    with tempfile.TemporaryDirectory() if pages else nullcontext() as tmp:
                        if pages:
                            env["METER_PAGES"] = tmp
                        with log.open("w") as out:
                            subprocess.run([meta[side]["binary"], "native_work_meter", "--nocapture",
                                            "--test-threads=1"], cwd=roots[side] / "source", env=env,
                                           stdout=out, stderr=subprocess.STDOUT, check=True, timeout=120)
                        values = parse(log, case, mode)
                        if pages:
                            wal_pages.report(tmp, values, log.with_suffix(".pages.json"))
                    row = rows[side].setdefault(n, {})
                    for field in row.keys() & values.keys():
                        if row[field] != values[field]:
                            raise ValueError(f"{log} disagrees with the timing pass on {field}")
                    row.update(values)
        summary[case] = {
            "observations": rows,
            "medians": {s: {k: median(r[k] for r in samples.values()) for k in samples[0]}
                        for s, samples in rows.items()},
            "paired": paired(rows["baseline"], rows["candidate"]),
        }
        print(case, summary[case]["medians"])
    (args.out / "summary.json").write_text(json.dumps(summary, indent=2))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(required=True)
    prepare = commands.add_parser("build")
    prepare.add_argument("side", choices=IMPORTS)
    prepare.add_argument("dir", type=Path)
    prepare.add_argument("--rev", default="HEAD")
    prepare.add_argument("--route", choices=("direct", "split"), default="direct",
                         help="Use the candidate admission transaction or replay #782's split calls")
    prepare.set_defaults(run=build)
    run = commands.add_parser("measure")
    run.add_argument("baseline", type=Path)
    run.add_argument("candidate", type=Path)
    run.add_argument("out", type=Path)
    run.add_argument("--pages", action="store_true")
    run.add_argument("--pairs", type=int, default=10)
    run.set_defaults(run=measure)
    args = parser.parse_args()
    args.run(args)


if __name__ == "__main__":
    main()
