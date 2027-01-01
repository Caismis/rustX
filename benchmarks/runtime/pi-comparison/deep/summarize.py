import json
import random
import statistics
import sys
from pathlib import Path

root = Path(sys.argv[1])
rows = [json.loads(line) for line in (root / "samples.jsonl").read_text().splitlines()]
machine = json.loads((root / "machine.json").read_text())
count = machine["pairs"]
modes = ["edit", "regen", "send"]
samples = {(r["pair"], r["mode"], r["side"]): r for r in rows}
keys = {(i, m, s) for i in range(count) for m in modes for s in ("base", "new")}
if count < 1 or len(rows) != len(keys) or keys != samples.keys():
    sys.exit("Missing or duplicate samples")
failed = [key for key, r in samples.items() if "error" in r]
if failed:
    sys.exit(f"{len(failed)} failed samples, inspect samples.jsonl {failed}")


def series(mode, side):
    return [samples[i, mode, side] for i in range(count)]


for mode in modes:
    for a, b in zip(series(mode, "base"), series(mode, "new")):
        if (
            any(
                a[k] != b[k]
                for k in (
                    "body_sha256",
                    "response_bytes",
                    "user_text",
                    "messages",
                    "size",
                )
            )
            or a["size"] != machine["history"]
        ):
            sys.exit(f"Unequal work in {mode} pair {a['pair']}")

rng = random.Random(782)
print("mode metric pairs base_p50 new_p50 ratio_min ratio_max ratio_p50 ci_low ci_high")
for mode in modes:
    for metric in ["admission_ms", "http_ms", "visible_ms", "settled_ms"]:
        base, new = ([r[metric] for r in series(mode, s)] for s in ("base", "new"))
        ratios = [b / a for a, b in zip(base, new)]
        bootstrap = sorted(
            statistics.median(rng.choices(ratios, k=count)) for _ in range(10000)
        )
        print(
            mode,
            metric,
            count,
            statistics.median(base),
            statistics.median(new),
            min(ratios),
            max(ratios),
            statistics.median(ratios),
            bootstrap[249],
            bootstrap[9749],
        )
