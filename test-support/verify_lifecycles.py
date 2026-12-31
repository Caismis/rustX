#!/usr/bin/env python3
"""Model-check lifecycle races, audit Lean proofs, and run the paired Rust witnesses."""

import argparse
from concurrent.futures import ProcessPoolExecutor
from contextlib import redirect_stdout
import io
import json
import multiprocessing
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory

from formal_checks import JAR, LEAN, REQUEST_MODELS, ROOT, check_lean, check_tlc, check_versions, run, theorem_lines

SKILLS = ROOT / ".agents/skills"
PACKAGES = {"GoalLifecycle": "rustx-durable", "ExecutionTransport": "rustx-execution-server"}
CASES = {
    "SettingsReset": ("settings-reset", [
        "malformed_project_skill_reserves_user_identity",
        "inherited_skill_pause_is_host_only_scoped_and_revision_fenced",
        "broken_selected_role_keeps_ordinary_chat_and_healthy_skill_available",
        "restoring_one_model_follows_the_latest_user_value_without_touching_other_workspaces",
    ]),
    "GoalLifecycle": ("goal-lifecycle", [
        "competing_goal_references_charge_only_the_winning_message",
        "goal_round_survives_process_death_at_both_commit_boundaries",
    ]),
    "ExecutionTransport": ("execution-transport", [
        "late_predecessor_close_preserves_successor_dispatch_and_confirmation",
    ]),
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
        "revocation_and_regrant_before_enqueue_refuses_old_owner",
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
        "inline_completion_is_collected_before_the_worker_returns",
        "initial_uncommitted_physical_authority_consumes_activation_identity_on_restart",
        "simultaneous_preparations_cannot_claim_the_same_sibling_name",
        "admission_receipts_publish_rollback_and_owner_state",
        "archive_wins_before_live_subagent_ownership_commit",
        "agent_resume_preserves_identity_and_wait_captures_only_one_activation",
        "reserved_commit_does_not_lock_registry_and_interrupt_captures_exact_reservation",
        "cancellation_between_ownership_and_control_publication_is_lossless",
        "gate_release_wins_the_start_cancel_arbitration_and_cancel_becomes_in_flight",
        "recovered_physical_receipt_requires_owner_release_and_durable_proof",
        "agent411_crash_reconciliation_cannot_invent_physical_resume_proof",
        "agent411_resume_reservation_recovery_requires_rollback_containment_proof",
    ]),
    "BackgroundJob": ("background-job", [
        "runtime_drain_wins_background_ownership_boundary",
        "background_ownership_boundary_wins_runtime_drain",
        "cancellation_observable_at_the_commit_boundary_rolls_back",
        "commit_wins_and_later_attempt_cancellation_cannot_reclaim",
        "cancellation_intent_preserves_an_executor_proven_success",
        "unproven_local_stop_retains_custody_and_never_issues_a_receipt",
        "first_publication_failure_is_retried_by_the_production_runner",
        "exhausted_publication_budget_retains_candidate_and_reports_failure",
        "successful_terminal_settlement_implies_durable_inbound_ownership",
        "bash_completion_wakes_follow_intent_and_reads_preserve_command_exit",
    ]),
    "BashPromotion": ("bash-promotion", [
        "cancelling_after_transfer_preserves_the_same_shell_write_and_exit",
        "cancelling_before_transfer_reaps_the_private_shell_without_a_job",
        "shell_finishing_at_the_threshold_returns_only_its_foreground_exit",
        "adopted_stage_still_starts_after_the_retired_attempt_is_cancelled",
        "promoted_bash_keeps_the_same_log_until_natural_completion",
        "bash_stays_private_when_a_goal_still_holds_the_idle_claim",
        "hard_deadline_during_promotion_stops_the_private_shell",
        "revocation_during_promotion_keeps_the_private_shell_owned",
        "script_timeout_settles_the_process_tree_without_creating_a_job",
    ]),
    "ExecutionOwnership": ("execution-ownership", [
        "activation_budget_charges_parallel_work_once_and_reserves_the_final_report",
        "earlier_ancestor_deadline_caps_the_activation",
        "activation_shutdown_stops_only_foreground_work_and_session_drain_stops_the_job",
        "inactive_job_survives_reactivation_and_only_its_owner_and_root_can_control_it",
        "missing_job_control_refuses_the_channel_before_dispatch",
        "foreground_child_rejects_job_ipc_and_settles_descendants_without_jobs",
        "script_in_background_role_cannot_request_soft_handoff_or_outlive_parent_budget",
        "workflow_agent_controls_only_its_own_job_after_reactivation",
    ]),
    "WorkflowExecution": ("workflow-execution", [
        "workflow_output_second_plain_final_is_terminal",
        "workflow_output_retry_does_not_replenish_the_correction",
        "shorter_script_deadline_limits_workflow_and_its_children",
        "human_wait_uses_outer_manual_deadline_and_never_synthesizes_business_response",
        "unanswered_review_takes_its_timeout_exit",
        "workflow_deadline_interrupts_idle_parallel_children_and_drains",
        "workflow_branches_share_one_elapsed_budget",
        "workflow_child_collects_output_before_returning_a_result",
        "workflow_job_drain_is_private_to_the_completed_node",
        "parallel_runtime_capacity_one_waits_and_releases_for_every_branch",
        "parallel_runtime_cancellation_drains_every_admitted_child",
        "cancellation_before_node_admission_starts_zero_executors",
        "workflow_output_and_cancellation_have_one_linearized_winner",
        "simultaneous_leaf_completion_outer_deadline_and_cancellation_have_one_terminal",
    ]),
    "ScheduledWorkflow": ("scheduled-workflow", [
        "scheduled_workflow_revalidates_effective_timeout_and_role",
        "scheduled_claim_retains_original_expiry",
        "scheduled_workflow_source_identity_excludes_native_credential_values",
        "workflow_admission_requires_the_resolved_target_and_retries_keep_the_original_start",
        "scheduler85_claim_is_not_reissued_after_reopen_or_cancellation",
        "scheduled_values_survive_reopen_claim_execution_and_return_recovery",
        "scheduler85_missing_native_proof_stays_blocked_until_the_actual_owner_settles",
        "scheduler85_review_unknown_completion_retains_native_capacity_and_deletion_blocker",
        "scheduler85_review_settlement_guard_expiry_retains_native_capacity_and_deletion_blocker",
    ]),
    "WorkflowComposition": ("workflow-composition", [
        "workflow_discovery_is_cold_and_admission_prepares_only_selected_sources",
        "release_check_reports_both_blockers_before_dispatch",
        "invalid_fixed_arguments_in_an_inactive_branch_block_the_first_call",
        "shared_admission_counts_agents_separately_and_rejection_commits_nothing",
        "sibling_agents_share_one_budget_across_serial_graph_waves",
        "fixed_admission_rejects_orchestration_background_and_composite_leaves",
        "nested_control_guard_failure_preserves_unknown_instead_of_outer_timeout",
        "committed_completion_is_not_overwritten_by_later_cancel_or_deadline",
        "agent_tool_branch_return_uses_committed_typed_binding",
    ]),
    "SessionLifecycle": ("session-lifecycle", [
        "issue419_creation_invalidation_tracks_visibility_even_with_durability_diagnostic",
        "archive_cut_excludes_live_writes_and_later_descendants",
        "deletion_before_visibility_preserves_every_source_and_live_authority",
        "deletion_uncertain_visibility_never_cleans_and_recovery_confirms_same_record",
        "deletion_cleanup_failure_and_final_publication_faults_remain_retryable",
        "deletion_process_death_after_commit_and_mid_cleanup_converges_without_discovery",
    ]),
    "SessionLineage": ("session-lineage", [
        "fork_seeds_before_user_and_returns_uncommitted_prompt",
        "post_response_fork_and_branch_include_the_response_and_retry_excludes_input",
        "tree_branch_is_a_distinct_linear_node_and_failed_publication_is_invisible",
        "fork_rejects_equal_length_artifact_tamper_without_catalog_or_allocation_leaks",
        "fork_binary_copies_survive_ordinary_source_session_deletion_and_cold_reopen",
        "a_branched_lineage_cuts_the_history_and_inherits_no_durable_ownership",
        "a_forked_lineage_cuts_the_history_and_inherits_no_durable_ownership",
    ]),
    "AuxiliaryLifecycle": ("auxiliary-lifecycle", [
        "readable_btw_result_does_not_release_native_drain",
        "admitted_btw_survives_detach_and_successor_cancels_without_observation",
        "btw_runs_while_the_primary_tool_is_physically_parked_without_changing_its_continuation",
        "btw_uses_frozen_input_budget_and_recovers_large_answer_by_call_id",
        "temporary_pages_reassemble_exact_utf8_and_share_original_expiry",
        "production_dispatch_grant_arbitrates_cancellation_and_parent_close",
        "waiter_loss_and_parent_close_leave_cleanup_under_the_native_owner",
        "dispatch_grant_wins_then_cancellation_exits_one_real_adapter_stream_before_settlement",
        "admission_is_bounded_and_discard_wins_late_completion",
    ]),
    "SessionRetirement": ("session-retirement", [
        "deletion_fence_before_load_prevents_allocation_acquisition",
        "deletion_retirement_failure_retains_writer_slot_and_session_fence",
        "runtime_shutdown_waits_for_workflow_child_native_quiescence",
        "abandoned_subagent_publication_cannot_hide_unproven_physical_settlement",
        "runtime_shutdown_waits_for_foreground_process_terminality",
    ]),
    "RecoveryComposition": ("recovery-composition", [
        "peer_reply_grants_and_lost_ack_survive_process_exit",
        "peer_directory_filters_before_paging_and_rechecks_inbox",
        "peer_answer_withholds_observation_after_transient_revocation",
        "peer_reply_only_hides_answers_and_spends_oldest_first",
        "peer_membership_and_archive_invalidate_addresses",
        "session_methods_allow_one_explicit_return_without_read_or_steering",
        "detached_delivery_survives_reopen_once",
        "resumed_admission_deletion_requires_exact_generation_settlement_proof",
        "cold_shared_agent_deletion_retains_unproven_terminal_evidence",
        "recovery_with_unproven_catalog_durability_retains_delete_fence",
        "deletion_duplicate_recovery_cannot_regress_terminal_or_mint_a_second_snapshot",
        "pre_reserved_allocation_blocks_destructive_deletion_until_exact_proof",
    ]),
}


MODELS = {name: skill for name, (skill, _) in CASES.items()}


def load_model(name):
    directory = SKILLS / f"verify-{MODELS[name]}" / "model"
    tla = (directory / f"{name}.tla").read_text()
    cfg = (directory / f"{name}.cfg").read_text()
    mutations = json.loads((directory / "mutations.json").read_text())
    properties = set(re.findall(r"^(?:INVARIANT|PROPERTY) (\w+)$", cfg, re.MULTILINE))
    targets = {row[0] for row in mutations}
    proof = directory / f"{name}.lean"
    declared = any(target.startswith("lean:") for target in targets)
    if declared != proof.is_file():
        sys.exit(f"{'Missing' if declared else 'Undeclared'} Lean proof for {name}")
    lean = proof.read_text() if declared else None
    theorems = {f"lean:{claim}" for claim in theorem_lines(lean)} if declared else set()
    if declared and not theorems:
        sys.exit(f"Expected a public theorem in {proof}")
    missing = (properties | theorems) - targets
    if not properties or missing:
        sys.exit(f"Missing negative controls for {name}: {sorted(missing)}")
    for target, before, after in mutations:
        source = lean if target.startswith("lean:") else tla
        if target not in properties | theorems or source.count(before) != 1 or before == after:
            sys.exit(f"Update the stale {name} mutation for {target}: {before}")
    return tla, cfg, lean, mutations


def checks(name, tla, cfg, lean, mutations):
    """One task per TLC or Lean run of a model, in the serial reporting order."""
    tasks = [("tlc", name, tla, cfg)]
    if lean is not None:
        tasks.append(("lean", name, lean))
    for target, before, after in mutations:
        if target.startswith("lean:"):
            tasks.append(("lean", name, lean.replace(before, after), target.removeprefix("lean:")))
        else:
            tasks.append(("tlc", name, tla.replace(before, after), cfg, target))
    return tasks


def run_task(task):
    """Run one task in its own directory and return its output and failure."""
    kind, name, *arguments = task
    if kind == "script":
        env = dict(os.environ, TLC_JAR=str(JAR), LEAN_BIN=shutil.which(LEAN) or LEAN)
        command = [sys.executable, str(SKILLS / name), *arguments]
        result = subprocess.run(command, cwd=ROOT, env=env, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, text=True, check=False)
        return result.stdout, ("command", result.returncode, command) if result.returncode else None
    output = io.StringIO()
    try:
        with redirect_stdout(output), TemporaryDirectory(prefix=f"{name}-") as path:
            {"tlc": check_tlc, "lean": check_lean}[kind](Path(path), name, *arguments)
    except SystemExit as error:
        return output.getvalue(), ("exit", error.code)
    return output.getvalue(), None


def report(task, result, first):
    output, failure = result
    if first:
        print(task[1], flush=True)
    print(output, end="", flush=True)
    if failure and failure[0] == "command":
        raise subprocess.CalledProcessError(failure[1], failure[2])
    if failure:
        sys.exit(failure[1])


def execute(tasks, jobs):
    """Run tasks on `jobs` processes and report them in order; the first failure in order stops the run."""
    firsts = [task[0] != "script" and (index == 0 or tasks[index - 1][1] != task[1])
              for index, task in enumerate(tasks)]
    if jobs == 1:
        for task, first in zip(tasks, firsts):
            report(task, run_task(task), first)
        return
    pool = ProcessPoolExecutor(jobs, mp_context=multiprocessing.get_context("fork"))
    try:
        for task, first, future in zip(tasks, firsts, [pool.submit(run_task, task) for task in tasks]):
            report(task, future.result(), first)
    finally:
        pool.shutdown(cancel_futures=True)


def verify(name, tla, cfg, lean, mutations):
    execute(checks(name, tla, cfg, lean, mutations), 1)


def default_jobs():
    cpus = len(os.sched_getaffinity(0)) if hasattr(os, "sched_getaffinity") else os.cpu_count()
    return max(1, min(cpus or 1, 8))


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
    witnesses(names)
    packages = {}
    for name in names:
        packages.setdefault(PACKAGES.get(name, "rustx"), []).append(name)
    for package, models in packages.items():
        tests = witnesses(models)
        cargo = ["cargo", "test", "--locked", "--all-features", "-p", package, "--lib"]
        if package == "rustx":
            subprocess.run([sys.executable, "test-support/prepare_native_tests.py", "--", *cargo, "--no-run"],
                           cwd=ROOT, check=True)
        output = run([*cargo, "--", *tests, "--test-threads=1", "--format=pretty", "--color=never"], ROOT)
        print(output.strip())
        require_witnesses(tests, re.findall(r"^test (\S+) \.\.\. ok$", output, re.MULTILINE))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("models", nargs="*", help=f"{', '.join(MODELS)}. Omit to include request input and durable models.")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--inventories", nargs=2, type=Path, help="audit both Rust shard inventories")
    mode.add_argument("--member-results", type=Path, help="audit libtest results from extracted crates")
    mode.add_argument("--formal-only", action="store_true", help="omit native integration tests")
    parser.add_argument("--jobs", type=int, default=default_jobs(),
                        help="processes for TLC and Lean runs; 1 runs them serially (default: CPUs, at most 8)")
    args = parser.parse_args(argv)
    if args.jobs < 1:
        parser.error("--jobs must be at least 1")
    names = args.models or list(MODELS)
    if set(names) - MODELS.keys():
        parser.error(f"Unknown model, choose from {list(MODELS)}")
    native = [name for name in names if name in CASES]
    if args.member_results:
        tests = witnesses(name for name in native if name in PACKAGES)
        require_witnesses(tests, re.findall(r"^test (\S+) \.\.\. ok$", args.member_results.read_text(), re.MULTILINE))
        sys.exit(0)
    if args.inventories:
        tests = witnesses(name for name in native if name not in PACKAGES)
        require_witnesses(tests, [
            path for inventory in args.inventories for path in json.loads(inventory.read_text())["runnable"]
        ])
        sys.exit(0)
    models = {name: load_model(name) for name in names}
    if not args.models or any(lean is not None for _, _, lean, _ in models.values()):
        check_versions()
    scripts = [] if args.models else [
        *(("script", "verify-request-input/verify.py", model) for model in REQUEST_MODELS),
        ("script", "verify-rustx-durable/model/check_models.py"),
    ]
    execute(scripts + [task for name, model in models.items() for task in checks(name, *model)], args.jobs)
    if not args.formal_only:
        if native:
            rust_tests(native)
        suites = {"SettingsReset": "test/settings.test.tsx", "AuxiliaryLifecycle": "test/btw-sidebar.test.tsx"}
        selected = [suite for model, suite in suites.items() if model in names]
        if selected:
            subprocess.run(["pnpm", "exec", "vitest", "run", *selected],
                           cwd=ROOT / "web-console", check=True)


if __name__ == "__main__":
    main()
