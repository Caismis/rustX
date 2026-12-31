#!/usr/bin/env python3
"""Build-once/test-many orchestration for native libtest harnesses.

Subcommands:

- ``manifest``: capture the build-side identity (git head, runner triple,
  toolchain, Cargo.lock digest, feature/profile args) that later consumers
  must match before trusting a prepared artifact.
- ``inventory``: list every runnable/ignored test of each prepared harness
  (applying the lane's libtest filters), split the runnable set across N
  shards by duration weight, and emit ``inventory.json`` plus
  ``shard-<i>.txt`` files.
- ``run``: on a shard runner, re-verify artifact identity, execute this
  shard's tests exactly by name, and write a machine-readable report.
- ``verify``: prove every runnable inventory test executed exactly once and
  passed across all shard reports.

The tool never compiles: every test that runs is a test the built artifact
itself reported under the lane's own filters.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import re
import subprocess
import time
import sys
from pathlib import Path

TEST_LINE = re.compile(
    # `#[should_panic]` tests print `test NAME - should panic ... ok`.
    r"^test (\S+)(?: - should panic)? \.\.\. "
    r"(ok|FAILED|ignored|bench: .*)$"
)
# libtest's own warning, printed once per test that outlasts 60 s.
SLOW_LINE = re.compile(r"^test (\S+) has been running for over 60 seconds$")


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def native_identity(root: Path) -> dict:
    def output(*command):
        return subprocess.check_output(command, cwd=root, text=True).strip()

    head = output('git', 'rev-parse', 'HEAD')
    if head != os.environ.get('GITHUB_SHA', head):
        raise ValueError('checkout does not match GITHUB_SHA')
    rustc = output('rustc', '-vV')
    triple, = [line.removeprefix('host: ') for line in rustc.splitlines() if line.startswith('host: ')]
    flags = {key: value for key, value in os.environ.items()
             if key.startswith('CARGO_PROFILE_') or key.endswith('_RUSTFLAGS') or key in (
                 'RUSTFLAGS', 'CARGO_BUILD_TARGET', 'RUSTC', 'CARGO_BUILD_RUSTC', 'CARGO_INCREMENTAL',
                 'RUSTC_WRAPPER', 'RUSTC_WORKSPACE_WRAPPER')}
    return {
        'git_head': head, 'runner_os': platform.system(), 'runner_arch': platform.machine(),
        'target_triple': triple, 'rustc_version': rustc, 'cargo_version': output('cargo', '-V'),
        'cargo_lock_sha256': sha256_file(root / 'Cargo.lock'), 'flags': flags,
    }


def build_manifest(root: Path, features: str, profile: str) -> dict:
    return {**native_identity(root), 'features': features, 'profile': profile}


def check_manifest(
    manifest: dict, root: Path,
    expected_features: str, expected_profile: str,
) -> list[str]:
    expected = build_manifest(root, expected_features, expected_profile)
    labels = {'git_head': 'commit', 'runner_os': 'OS', 'cargo_lock_sha256': 'Cargo.lock changed'}
    return [f"different {labels.get(field, field)}" for field, value in expected.items()
            if manifest.get(field) != value]


def list_harness_tests(
    harness: Path, libtest_args: list[str], ignored: bool
) -> list[str]:
    command = [str(harness), *libtest_args, "--list", "--format", "terse"]
    if ignored:
        command.append("--ignored")
    result = subprocess.run(command, capture_output=True, text=True)
    if result.returncode != 0:
        raise RuntimeError(
            f"{' '.join(command)} failed ({result.returncode}): {result.stderr}"
        )
    return [
        line.split(": test", 1)[0]
        for line in result.stdout.splitlines()
        if line.endswith(": test")
    ]


def assign_shards(
    tests: list[tuple[str, float]], shard_count: int
) -> list[list[str]]:
    """Longest-processing-time assignment over (key, seconds) pairs."""
    loads = [0.0] * shard_count
    shards: list[list[str]] = [[] for _ in range(shard_count)]
    for key, seconds in sorted(tests, key=lambda item: (-item[1], item[0])):
        target = loads.index(min(loads))
        shards[target].append(key)
        loads[target] += seconds
    return shards


def load_weights(path: Path | None) -> dict[str, float]:
    if not path or not path.is_file():
        return {}
    weights = json.loads(path.read_text())
    if not isinstance(weights, dict):
        raise RuntimeError(f"weights file {path} is not a JSON object")
    return {str(key): float(value) for key, value in weights.items()}


def run_shard(
    prepared: Path,
    inventory: dict,
    shard_index: int,
    report_path: Path,
    batch_size: int = 400,
) -> int:
    shard_tests = inventory["shards"][shard_index]
    by_harness: dict[str, list[str]] = {}
    for key in shard_tests:
        harness, name = key.split("::", 1)
        by_harness.setdefault(harness, []).append(name)

    results: dict[str, str] = {}
    batches: list[tuple[float, list[str], set[str]]] = []
    failed = False
    for harness_rel, names in sorted(by_harness.items()):
        harness = prepared / harness_rel
        if not harness.is_file():
            print(f"missing harness {harness}", file=sys.stderr)
            failed = True
            continue
        expected = inventory["harnesses"][harness_rel]["sha256"]
        actual = sha256_file(harness)
        if actual != expected:
            print(f"harness {harness_rel} sha256 mismatch", file=sys.stderr)
            failed = True
            continue
        for offset in range(0, len(names), batch_size):
            batch = names[offset:offset + batch_size]
            # NOTE: --report-time is nightly-only; stable libtest has no
            # per-test timing. Only the harness subprocess is timed, so
            # verification work never inflates the weights.
            command = [
                str(harness), "--exact", *batch, "--format", "pretty",
            ]
            batch_started = time.monotonic()
            result = subprocess.run(command, capture_output=True, text=True)
            elapsed = time.monotonic() - batch_started
            sys.stdout.write(result.stdout)
            sys.stderr.write(result.stderr)
            slow = set()
            for line in result.stdout.splitlines():
                match = TEST_LINE.match(line)
                if match:
                    key = f"{harness_rel}::{match.group(1)}"
                    if key in results:
                        print(f"duplicate execution: {key}", file=sys.stderr)
                        failed = True
                    results[key] = match.group(2)
                elif match := SLOW_LINE.match(line):
                    slow.add(f"{harness_rel}::{match.group(1)}")
            if result.returncode != 0 or "FAILED" in results.values():
                failed = True
            ran = [f"{harness_rel}::{name}" for name in batch]
            ran = [key for key in ran if results.get(key) not in (None, "ignored")]
            if ran:
                batches.append((elapsed, ran, slow & set(ran)))

    expected_keys = set(shard_tests)
    ran = {key for key, status in results.items() if status != "ignored"}
    for key in sorted(expected_keys - ran):
        print(f"test did not execute: {key}", file=sys.stderr)
        failed = True
    for key, status in sorted(results.items()):
        if status == "FAILED":
            print(f"FAILED {key}", file=sys.stderr)

    report_path.parent.mkdir(parents=True, exist_ok=True)
    report_path.write_text(json.dumps({
        "shard": shard_index,
        "results": results,
        "durations": batch_durations(batches),
    }, indent=2, sort_keys=True))
    return 1 if failed else 0


def batch_durations(
    batches: list[tuple[float, list[str], set[str]]]
) -> dict[str, float]:
    """Each test's share of its shard's wall time, from (seconds, tests,
    slow tests) per batch. Stable libtest has no per-test timing, so a
    batch's time is spread evenly over its tests. libtest runs a batch in
    parallel, though, so a batch with tests it reported running over 60 s
    lasts as long as those: its other tests count at the mean share of the
    shard's batches without slow tests, and the slow tests split the rest."""
    quick = [(seconds, keys) for seconds, keys, slow in batches if not slow]
    rate = (sum(seconds for seconds, _ in quick) / sum(len(keys) for _, keys in quick)
            if quick else None)
    durations: dict[str, float] = {}
    for seconds, keys, slow in batches:
        if not slow or rate is None:
            durations.update(dict.fromkeys(keys, round(seconds / len(keys), 3)))
            continue
        rest = [key for key in keys if key not in slow]
        durations.update(dict.fromkeys(rest, round(rate, 3)))
        share = max(seconds - rate * len(rest), 0.0) / len(slow)
        durations.update(dict.fromkeys(slow, round(share, 3)))
    return durations


def collect_weights(runs_dirs: list[Path]) -> dict[str, float]:
    """Mean measured seconds per test name over completed runs, for the
    next run's LPT assignment. Each directory holds one run's shard report
    directories. Names are bare because harness paths carry Cargo hashes
    that change with every build."""
    totals: dict[str, list[float]] = {}
    for runs_dir in runs_dirs:
        run: dict[str, float] = {}
        for report_path in sorted(runs_dir.glob("*/report.json")):
            report = json.loads(report_path.read_text())
            for key, seconds in report.get("durations", {}).items():
                name = key.split("::", 1)[1]
                run[name] = max(float(seconds), run.get(name, 0.0))
        for name, seconds in run.items():
            totals.setdefault(name, []).append(seconds)
    return {name: round(sum(values) / len(values), 3)
            for name, values in totals.items()}


def verify(inventory: dict, runs_dir: Path) -> int:
    expected: dict[str, int] = {
        key: 0 for key in inventory["runnable"]
    }
    failures = []
    shard_reports = sorted(runs_dir.glob("*/report.json"))
    expected_shards = {str(i) for i in range(len(inventory["shards"]))}
    seen_shards = set()
    for report_path in shard_reports:
        report = json.loads(report_path.read_text())
        shard = str(report["shard"])
        if shard not in expected_shards or shard in seen_shards:
            failures.append(f"unexpected or duplicate report from shard {shard}")
        seen_shards.add(shard)
        for key, status in report["results"].items():
            if status == "ignored":
                continue
            if key not in expected:
                failures.append(f"shard {shard} ran unlisted test {key}")
                continue
            expected[key] += 1
            if status != "ok":
                failures.append(f"shard {shard}: {key} -> {status}")
    missing_shards = expected_shards - seen_shards
    if missing_shards:
        failures.append(f"no report from shard(s) {sorted(missing_shards)}")
    for key, count in expected.items():
        if count == 0:
            failures.append(f"test never executed: {key}")
        elif count > 1:
            failures.append(f"test executed {count} times: {key}")
    for failure in failures[:50]:
        print(failure, file=sys.stderr)
    if len(failures) > 50:
        print(f"... and {len(failures) - 50} more", file=sys.stderr)
    if failures:
        return 1
    print(
        f"coverage holds: {len(expected)} tests across "
        f"{len(shard_reports)} shard report(s), each executed exactly once"
    )
    return 0


def receipt(path: Path, head: str):
    rows = [json.loads(line) for line in path.read_text().splitlines()]
    finished, = [row for row in rows if row['reason'] == 'build-finished']
    if finished != rows[-1] or finished['success'] is not True or finished['rustx_head'] != head:
        raise ValueError('incomplete or stale Cargo build')
    harnesses = [row for row in rows if row['reason'] == 'compiler-artifact'
                 and row.get('executable') and row['profile']['test']]
    return harnesses, finished


def checked_binaries(root: Path, expected: dict[str, str]):
    checked = {}
    for rel, digest in expected.items():
        path = root / rel
        if path.is_symlink() or not path.is_file() or not os.access(path, os.X_OK):
            raise ValueError(f'missing or invalid binary {path}')
        stat = path.stat()
        key = stat.st_dev, stat.st_ino
        if key not in checked:
            checked[key] = sha256_file(path)
        if checked[key] != digest:
            raise ValueError(f'{path} sha256 mismatch')


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    p = sub.add_parser("manifest")
    p.add_argument("--root", type=Path, default=Path("."))
    p.add_argument("--features", default="")
    p.add_argument("--profile", default="test")
    p.add_argument("--out", type=Path, required=True)

    p = sub.add_parser("inventory")
    p.add_argument("--cargo-json", type=Path, required=True)
    p.add_argument("--manifest", type=Path, required=True)
    p.add_argument("--prepared", type=Path, required=True)
    p.add_argument("--spec", type=Path, required=True,
                   help="JSON: [{name, harness, libtest_args}]")
    p.add_argument("--shards", type=int, required=True)
    p.add_argument("--weights", type=Path)
    p.add_argument("--out", type=Path, required=True)

    p = sub.add_parser("run")
    p.add_argument("--manifest", type=Path, required=True)
    p.add_argument("--prepared", type=Path, required=True)
    p.add_argument("--inventory", type=Path, required=True)
    p.add_argument("--spec", type=Path, required=True,
                   help="the lane spec this run declares; the lane check "
                        "reads it to know which targets this step executes")
    p.add_argument("--features", required=True,
                   help="the features string the manifest must record")
    p.add_argument("--profile", required=True,
                   help="the build profile the manifest must record")
    p.add_argument("--root", type=Path, default=Path("."))
    p.add_argument("--shard", type=int, required=True)
    p.add_argument("--report", type=Path, required=True)

    p = sub.add_parser("weights")
    p.add_argument("--runs", type=Path, nargs="+", required=True)
    p.add_argument("--out", type=Path, required=True)

    p = sub.add_parser("verify")
    p.add_argument("--inventory", type=Path, required=True)
    p.add_argument("--runs", type=Path, required=True)

    args = parser.parse_args()

    if args.command == "manifest":
        manifest = build_manifest(args.root, args.features, args.profile)
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(manifest, indent=2, sort_keys=True))
        return 0

    if args.command == "inventory":
        spec = json.loads(args.spec.read_text())
        weights = load_weights(args.weights)
        manifest = json.loads(args.manifest.read_text())
        rows, build = receipt(args.cargo_json, manifest['git_head'])
        binaries = build['rustx_binaries']
        index = {}
        hashes = {}
        for row in rows:
            key = f"{row['target']['kind'][0]}:{row['target']['name']}"
            rel = str(Path(row['executable']).relative_to(args.prepared.resolve()))
            if key in index:
                sys.exit(f'duplicate harness for {key}')
            index[key] = rel
            hashes[rel] = row['rustx_sha256']
        files = {f'target/debug/{name}': digest for name, digest in binaries.items()}
        harnesses: dict[str, dict] = {}
        runnable: list[str] = []
        for step in spec:
            selector = step["harness"]
            if "*" in selector:
                matched = sorted(
                    rel for key, rel in index.items()
                    if key.startswith(selector[:-1])
                )
            elif selector in index:
                matched = [index[selector]]
            else:
                matched = []
            if not matched:
                print(f"spec selector {selector} matched no harness",
                      file=sys.stderr)
                return 1
            for rel in matched:
                harness = args.prepared / rel
                if not harness.is_file():
                    print(f"missing harness {harness}", file=sys.stderr)
                    return 1
                checked_binaries(args.prepared, {rel: hashes[rel]})
                for name, digest in binaries.items():
                    files[str(Path(rel).with_name(name))] = digest
                listed = list_harness_tests(
                    harness, step.get("libtest_args", []), ignored=False
                )
                ignored = list_harness_tests(
                    harness, step.get("libtest_args", []), ignored=True
                )
                # Terse --list does not mark #[ignore]d tests on stable:
                # they print identically (`name: test`), so the runnable
                # set is the full list minus the explicit ignored list.
                ignored_names = set(ignored)
                listed = [
                    name for name in listed if name not in ignored_names
                ]
                entry = harnesses.setdefault(rel, {
                    "sha256": hashes[rel],
                    "runnable": [],
                    "ignored": [],
                })
                entry["runnable"].extend(listed)
                entry["ignored"].extend(ignored)
                runnable.extend(f"{rel}::{name}" for name in listed)
        weighted = [
            (key, weights.get(key, weights.get(key.split("::", 1)[1], 1.0)))
            for key in runnable
        ]
        shards = assign_shards(weighted, args.shards)
        args.out.mkdir(parents=True, exist_ok=True)
        for index, keys in enumerate(shards):
            (args.out / f"shard-{index}.txt").write_text(
                "\n".join(sorted(keys)) + "\n"
            )
        checked_binaries(args.prepared, files)
        paths = sorted(set(files) | set(harnesses))
        (args.out / 'paths').write_text(''.join(path + '\n' for path in paths))
        inventory = {
            "binaries": files,
            "spec_sha256": sha256_file(args.spec),
            "manifest": manifest,
            "harnesses": harnesses,
            "runnable": runnable,
            "shards": shards,
        }
        (args.out / "inventory.json").write_text(
            json.dumps(inventory, indent=2, sort_keys=True)
        )
        print(
            f"inventory: {len(runnable)} runnable tests across "
            f"{len(harnesses)} harness(es) -> {args.shards} shard(s)"
        )
        return 0

    if args.command == "run":
        manifest = json.loads(args.manifest.read_text())
        problems = check_manifest(
            manifest, args.root, args.features, args.profile)
        for problem in problems:
            print(f"artifact identity mismatch: {problem}", file=sys.stderr)
        if problems:
            return 1
        if not args.spec.is_file():
            print(f"missing shard spec {args.spec}", file=sys.stderr)
            return 1
        inventory = json.loads(args.inventory.read_text())
        if inventory['manifest'] != manifest or inventory['spec_sha256'] != sha256_file(args.spec):
            sys.exit('inventory identity mismatch')
        selected = [key for shard in inventory['shards'] for key in shard]
        if sorted(selected) != sorted(inventory['runnable']) or len(set(selected)) != len(selected):
            sys.exit('shards must partition the runnable inventory')
        if args.shard < 0 or args.shard >= len(inventory["shards"]):
            print(f"shard {args.shard} out of range", file=sys.stderr)
            return 1
        checked_binaries(args.prepared, inventory["binaries"])
        return run_shard(
            args.prepared, inventory, args.shard, args.report,
        )

    if args.command == "weights":
        weights = collect_weights(args.runs)
        args.out.write_text(json.dumps(weights, indent=2, sort_keys=True) + "\n")
        return 0

    if args.command == "verify":
        inventory = json.loads(args.inventory.read_text())
        return verify(inventory, args.runs)

    return 2


if __name__ == "__main__":
    sys.exit(main())
