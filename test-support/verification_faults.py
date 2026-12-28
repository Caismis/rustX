"""Replay the public #757 calibration faults in an isolated copy of a suite revision."""

import argparse
import os
import re
import subprocess
import tempfile
from dataclasses import dataclass
from pathlib import Path


@dataclass(frozen=True)
class Fault:
    name: str
    package: str
    source: str
    before: str
    after: str
    tests: str
    failure: str
    refactored: tuple[str, str] | None = None


BASELINE = "c23cfb6153eb39eb8e20c12f56977f9170661dad"
HEADER_TESTS = "crates/rustx-durable/src/sqlite/observation_checkpoint_tests.rs"
BUDGET = "crates/rustx-types/src/model/adapter/response_budget.rs"
GOAL = "crates/rustx-types/src/goal_lifecycle.rs"
FAULTS = (
    Fault("header", "rustx-durable", "crates/rustx-durable/src/sqlite/observation/index.rs",
          "if captured.inline && captured.bytes.is_none()", "if captured.inline && false",
          "assistant_message_size_boundary_keeps_body_renderable", "boundary failures:"),
    Fault("frontier", "rustx-durable", "crates/rustx-durable/src/sqlite/observation/index.rs",
          "total: header.block_count,\n        loaded: 0,", "total: header.block_count,\n        loaded: 1,",
          "dropped_inline_blocks_advertise_an_unloaded_blocks_frontier", r"left: 1\s+right: 0"),
    Fault("timeout", "rustx", "crates/rustx-types/src/model/deadline.rs",
          "DEFAULT_RESPONSE_START_TIMEOUT: Duration = Duration::from_secs(300)",
          "DEFAULT_RESPONSE_START_TIMEOUT: Duration = Duration::from_secs(30)",
          "minimal_configuration_parses", r"left: 30s\s+right: 300s"),
    Fault("heartbeat", "rustx", "src/model/adapter/sse.rs", "return Some(SseFrame::Comment);",
          "return None;", "comments_do_not_dispatch_or_change_pending_event_data", "right: Comment"),
    Fault("eof", "rustx-process-supervisor", "crates/process-supervisor/src/output_text.rs",
          "self.decode(pending, true)", "String::new()", "output_text::tests::", r"right: .*�"),
    Fault("equality", "rustx-types", BUDGET, "bytes.len() <= limit.saturating_sub(*used)",
          "bytes.len() < limit.saturating_sub(*used)", "response_budget::tests::",
          r"left: false\s+right: true", ("bytes <= limit - used", "bytes < limit - used")),
    Fault("cumulative", "rustx-types", BUDGET, "*used += bytes.len();", "*used = bytes.len();",
          "response_budget::tests::", r"called `Result::unwrap_err\(\)` on an `Ok` value",
          ("*used = total;", "*used = bytes.len();")),
    Fault("budget", "rustx-types", GOAL, "rounds >= goal.autonomous_rounds_consumed",
          "rounds > goal.autonomous_rounds_consumed", "goal_lifecycle::tests::",
          "Invalid Goal transition or value", ("limit >= consumed", "limit > consumed")),
    Fault("stale", "rustx-types", GOAL, "if &goal.reference != expected {",
          "if goal.reference.id != expected.id {", "goal_lifecycle::tests::", "stale revision"),
)


def run(root, fault, output):
    command = ["cargo", "test", "--locked", "--lib", "-p", fault.package]
    if fault.package == "rustx-types":
        command.append("--all-features")
    env = dict(os.environ, CARGO_TARGET_DIR=str(output.parent.resolve() / "target"))
    with output.open("w") as stream:
        result = subprocess.run([*command, fault.tests], cwd=root, env=env, stdout=stream,
                                stderr=subprocess.STDOUT, timeout=1200)
    log = output.read_text()
    if result.returncode == 0 and re.search(r"test result: ok\. [1-9]\d* passed", log):
        return "pass"
    if result.returncode == 101 and "test result: FAILED" in log and re.search(fault.failure, log):
        return "expected failure"
    raise RuntimeError(f"Unscored run. Inspect {output}")


def replay(root, fault, out):
    path = root / fault.source
    original = path.read_text()
    sites = [(fault.before, fault.after)]
    if fault.refactored:
        sites.append(fault.refactored)
    matches = [(before, after) for before, after in sites if before in original]
    if len(matches) != 1 or original.count(matches[0][0]) != 1:
        raise ValueError(f"{fault.name} requires one matching production site")
    before, after = matches[0]
    if run(root, fault, out / f"{fault.name}.clean.log") != "pass":
        raise RuntimeError(f"{fault.name} failed its clean control")
    try:
        path.write_text(original.replace(before, after))
        return run(root, fault, out / f"{fault.name}.fault.log")
    finally:
        path.write_text(original)


def install_baseline_tests(root):
    for path in [HEADER_TESTS, GOAL, BUDGET, "crates/process-supervisor/src/output_text.rs"]:
        original = subprocess.check_output(["git", "show", f"{BASELINE}:{path}"], text=True)
        target = root / path
        if path == HEADER_TESTS:
            target.write_text(original)
            continue
        marker = "#[cfg(test)]\nmod tests {"
        current = target.read_text()
        if original.count(marker) != 1 or current.count(marker) != 1:
            raise ValueError(f"Expected a single owner test module in {path}")
        target.write_text(current.split(marker)[0] + marker + original.split(marker)[1])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("revision")
    parser.add_argument("out", type=Path)
    parser.add_argument("--case", choices=[fault.name for fault in FAULTS], action="append")
    parser.add_argument("--baseline-tests", action="store_true",
                        help="use the original owner assertions on the selected production revision")
    parser.add_argument("--domain-decoder", action="store_true",
                        help="also evaluate the old boundary assertion with its wire decoder repaired")
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    commit = subprocess.check_output(["git", "rev-parse", "--verify", f"{args.revision}^{{commit}}"],
                                     text=True).strip()
    print(commit, flush=True)
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        with subprocess.Popen(["git", "archive", commit], stdout=subprocess.PIPE) as archive:
            subprocess.run(["tar", "-xm", "-C", root], stdin=archive.stdout, check=True)
            if archive.wait():
                raise RuntimeError("Could not export revision")
        if args.baseline_tests:
            install_baseline_tests(root)
        if args.domain_decoder:
            test = root / HEADER_TESTS
            source = test.read_text()
            old = 'serde_json::from_value(value.clone()).unwrap()'
            if source.count(old) != 1:
                raise ValueError('Expected the historical descriptor decoder')
            test.write_text(source.replace(old, 'crate::observation::bounded::decode_domain_value(value.clone()).unwrap()'))
        unscored = []
        for fault in FAULTS:
            if not args.case or fault.name in args.case:
                try:
                    result = replay(root, fault, args.out)
                except (RuntimeError, ValueError, subprocess.TimeoutExpired) as error:
                    unscored.append(fault.name)
                    print(fault.name, error, flush=True)
                    continue
                print(fault.name, "detected" if result == "expected failure" else "missed", flush=True)
        if unscored:
            raise SystemExit(f"Unscored cases: {', '.join(unscored)}")


if __name__ == "__main__":
    main()
