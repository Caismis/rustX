"""Exact native test selections shared by the build and replay paths."""

from verify_lifecycles import CASES, PACKAGES

APPROVALS = 'scripted_suites::agent::lifecycle::parallel_batch_allows_independent_work_while_sibling_awaits_ask'
TESTS = {
    'AgentLoop': [
        'scripted_suites::agent::lifecycle::parallel_tool_results_commit_in_canonical_call_order',
        'scripted_suites::agent::retry::transient_and_overflow_recovery_share_ordinal_and_budgets',
        'scripted_suites::agent::retry::cancellation_at_retry_start_frontier_uses_normal_arbitration',
        APPROVALS,
    ],
    'FleetLanes': ['boundary_suites::fleet::fleet_workers_confirm_delivery_after_unavailable_lookup'],
    'BackgroundJob': [
        'tools::background::tests::first_publication_failure_is_retried_by_the_production_runner',
        'tools::background::tests::exhausted_publication_budget_retains_candidate_and_reports_failure',
    ],
    'GoalLifecycle': [
        'boundary_suites::durable::process_death::conformance::goal350_process_death_after_adoption_interrupt_pauses_without_refund',
    ],
    'ExecutionTransport': ['tests::' + test for test in CASES['ExecutionTransport'][1]],
}
PACKAGES_BY_ROLE = {'root': 'rustx', 'member': PACKAGES['ExecutionTransport']}


def role_for(model):
    return 'member' if model == 'ExecutionTransport' else 'root'


def histories(test):
    if test == APPROVALS:
        return [test + '::alpha_first', test + '::beta_first']
    return [test]
