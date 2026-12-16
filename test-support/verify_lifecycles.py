#!/usr/bin/env python3
"""Model-check lifecycle races, audit Lean proofs, and run the paired Rust witnesses."""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory

from formal_checks import JAR, LEAN, ROOT, check_lean, check_tlc, check_versions, run, theorem_lines

SKILLS = ROOT / ".agents/skills"
CASES = {
    "AgentLoop": ("agent-loop", [
        "cancellation_before_arbitration_never_commits",
        "committed_start_wins_over_concurrent_cancellation",
        "multiple_ordered_tool_calls_continue_once",
        "cancellation_interrupts_later_tool_call",
        "transient_and_overflow_recovery_share_ordinal_and_budgets",
        "cancellation_at_retry_start_frontier_uses_normal_arbitration",
        "three_consecutive_malformed_batches_terminate_with_the_limit",
    ]),
    "McpLifecycle": ("mcp-lifecycle", [
        "dropped_mcp_preparation_still_owes_physical_settlement",
        "full_stdio_generation_rotates_without_revoking_admitted_leases",
        "one_failed_mcp_close_never_abandons_a_sibling_runtime",
        "a_closed_runtime_refuses_admission_and_close_waits_for_an_admitted_one",
        "invalidation_after_validation_before_enqueue_refuses_tools_call",
        "replacement_transport_revalidates_schema_and_coalesces_concurrent_fetches",
        "drain_closes_every_connection_generation_and_refuses_reconnection",
        "a_failed_capability_refresh_keeps_the_last_known_good_generation",
        "tool_admission_never_observes_a_candidate_under_construction",
        "failed_retirement_blocks_replacement_and_survives_drain",
        "cancelled_reconnect_keeps_the_retiring_generation_for_drain",
    ]),
    "McpRequest": ("mcp-request", [
        "cancellation_before_dispatch_settles_only_when_the_seam_refuses",
        "a_streamable_http_request_cancelled_before_dispatch_never_reaches_the_server",
        "a_terminal_tool_call_never_dispatches_from_its_stale_outbound_send",
        "a_streamable_http_response_that_won_arbitration_survives_a_later_cancellation",
        "cancellation_without_a_remote_response_is_exactly_one_outcome_unknown",
        "the_release_proof_resolves_only_after_every_local_owner_is_dropped",
        "transport_loss_after_dispatch_is_unknown_and_reconnect_never_replays_it",
        "mcp_progress_refreshes_idle_liveness_and_never_extends_the_hard_deadline",
    ]),
    "SubagentLifecycle": ("subagent-lifecycle", [
        "agent_resume_preserves_identity_and_wait_captures_only_one_activation",
        "reserved_commit_does_not_lock_registry_and_interrupt_captures_exact_reservation",
        "cancellation_between_ownership_and_control_publication_is_lossless",
        "gate_release_wins_the_start_cancel_arbitration_and_cancel_becomes_in_flight",
        "recovered_physical_receipt_requires_owner_release_and_durable_proof",
        "agent411_crash_reconciliation_cannot_invent_physical_resume_proof",
        "agent411_resume_reservation_recovery_requires_rollback_containment_proof",
    ]),
}


MODELS = {name: skill for name, (skill, _) in CASES.items()} | {"SettingsReset": "settings-reset"}


def load_model(name):
    directory = SKILLS / f"verify-{MODELS[name]}" / "model"
    tla = (directory / f"{name}.tla").read_text()
    cfg = (directory / f"{name}.cfg").read_text()
    lean = (directory / f"{name}.lean").read_text()
    mutations = json.loads((directory / "mutations.json").read_text())
    properties = set(re.findall(r"^(?:INVARIANT|PROPERTY) (\w+)$", cfg, re.MULTILINE))
    targets = {row[0] for row in mutations}
    if not properties or properties - targets or not any(t.startswith("lean:") for t in targets):
        sys.exit(f"Missing negative controls for {name}: {properties - targets}")
    theorems = {f"lean:{claim}" for claim in theorem_lines(lean)}
    for target, before, after in mutations:
        source = lean if target.startswith("lean:") else tla
        if target not in properties | theorems or source.count(before) != 1 or before == after:
            sys.exit(f"Update the stale {name} mutation for {target}: {before}")
    return tla, cfg, lean, mutations


def verify(name):
    tla, cfg, lean, mutations = load_model(name)
    with TemporaryDirectory(prefix=f"{name}-") as path:
        tmp = Path(path)
        print(name, flush=True)
        check_tlc(tmp, name, tla, cfg)
        check_lean(tmp, name, lean)
        for target, before, after in mutations:
            is_lean = target.startswith("lean:")
            source = lean if is_lean else tla
            broken = source.replace(before, after)
            if is_lean:
                check_lean(tmp, name, broken, target.removeprefix("lean:"))
            else:
                check_tlc(tmp, name, broken, cfg, target)


def witnesses(names):
    tests = []
    for name in names:
        cases = CASES[name][1]
        if not cases:
            sys.exit(f"Missing Rust witnesses for {name}")
        tests.extend(cases)
    if not tests or len(set(tests)) != len(tests):
        sys.exit("Expected distinct Rust witnesses")
    return tests


def require_witnesses(tests, paths):
    for case in tests:
        matches = [path for path in paths if path.endswith(f"::{case}")]
        if len(matches) != 1:
            sys.exit(f"Expected exactly one runnable Rust witness for {case}, got {matches}")
    print(f"Verified {len(tests)} Rust witnesses")


def rust_tests(names):
    tests = witnesses(names)
    cargo = ["cargo", "test", "--locked", "--all-features", "-p", "rustx", "--lib"]
    subprocess.run([sys.executable, "test-support/prepare_native_tests.py", "--", *cargo, "--no-run"],
                   cwd=ROOT, check=True)
    output = run([*cargo, "--", *tests, "--test-threads=1", "--format=pretty", "--color=never"], ROOT)
    print(output.strip())
    require_witnesses(tests, re.findall(r"^test (\S+) \.\.\. ok$", output, re.MULTILINE))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("models", nargs="*", help=f"{', '.join(MODELS)}. Omit to include request input and durable models.")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--inventories", nargs=2, type=Path, help="audit both Rust shard inventories")
    mode.add_argument("--formal-only", action="store_true", help="omit native integration tests")
    args = parser.parse_args()
    names = args.models or list(MODELS)
    if set(names) - MODELS.keys():
        parser.error(f"Unknown model, choose from {list(MODELS)}")
    native = [name for name in names if name in CASES]
    if args.inventories:
        require_witnesses(witnesses(native), [
            path for inventory in args.inventories for path in json.loads(inventory.read_text())["runnable"]
        ])
        sys.exit(0)
    check_versions()
    if not args.models:
        env = dict(os.environ, TLC_JAR=str(JAR), LEAN_BIN=shutil.which(LEAN) or LEAN)
        for script in ("verify-request-input/verify.py", "verify-rustx-durable/model/check_models.py"):
            subprocess.run([sys.executable, SKILLS / script], cwd=ROOT, env=env, check=True)
    for name in names:
        verify(name)
    if not args.formal_only:
        if native:
            rust_tests(native)
        if "SettingsReset" in names:
            subprocess.run(["pnpm", "exec", "vitest", "run", "test/settings.test.tsx"],
                           cwd=ROOT / "web-console", check=True)
