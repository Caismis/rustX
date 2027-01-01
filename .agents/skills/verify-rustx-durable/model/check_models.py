"""Check the bounded settlement and replay models and require each mutation to fail its own property."""

from pathlib import Path
import sys
import tempfile

MODEL = Path(__file__).resolve().parent
sys.path.insert(0, str(MODEL.parents[3] / "test-support"))
from formal_checks import DURABLE_MODELS, check_lean, check_tlc, check_versions

REPLAY_MUTATIONS = [
    ("ApprovalBeforeStart", r's.review \in {"none", "approved"}', 'TRUE'),
    ("ApprovalLostOnCrash", 'IF @ = "none" THEN "none" ELSE "lost"', '@'),
    ("NoApprovalReplay", '!.stop = reason, !.atStop = s.started', '!.stop = reason, !.atStop = s.started, !.review = "none"'),
    ("ApprovalProgress", 's.review = "lost" /\\ Stop("interrupted")', 'FALSE'),

    ("CommittedFrontier", "s.started < s.frontier", "TRUE"),
    ("AcknowledgedCause", "!.ack = s.seen", "!.ack = 0"),
    ("RecordedDelivery", "s.seen < s.delivery", "s.seen <= s.delivery"),
    ("ParkPending", "s.settled = s.delivery", "TRUE"),
    (
        "SingleWorker",
        's.phase = "parked" /\\ s.settled > s.delivery)',
        's.phase = "reaping")',
    ),
    ("SingleController", 'IF s.phase = "down" THEN @ + 1 ELSE @', "@ + 1"),
    ("NoLateStart", '/\\ s.stop = "none"\n', '/\\ s.stop # "deadline"\n'),
    ("NoLateStart", '/\\ s.stop = "none"\n', '/\\ s.stop # "cancel"\n'),
    (
        "NoLateWorker",
        "Live /\\ ~s.candidate\n    /\\ s.phase",
        "~s.candidate\n    /\\ s.phase",
    ),
    (
        "TerminalUnique",
        's.batch = 0\n    /\\ s\' = [s EXCEPT !.phase = "done"',
        'TRUE\n    /\\ s\' = [s EXCEPT !.phase = "done"',
    ),
    (
        "StoreOnce",
        'IF s.stop = "none" THEN @ + 1 ELSE @',
        "IF s.candidate THEN @ + 1 ELSE @",
    ),
    ("TerminalAbsorbs", 's.batch = 0 /\\ s.phase # "down"', 's.phase # "down"'),
    ("NoLostWake", 's.phase = "parked" /\\ s.settled > s.delivery)', "FALSE)"),
    ("EventualHandover", 's.candidate \\/ s.stop # "none"', "s.candidate"),
]


SETTLEMENT_MUTATIONS = [
    ("DeferredInput", 'b = "stage"         -> "stage_for_request"', 'b = "stage"         -> "attempt_completed"'),
    ("CommittedBoundaryPersists",
     'durableC, durableBoundary, durableTerminalCount,\n                   faultsLeft, retryRejected>>',
     'durableC, durableTerminalCount,\n                   faultsLeft, retryRejected>>\n    /\\ durableBoundary\' = IF durableBoundary = "steering_adopted" THEN "tools_requested" ELSE durableBoundary'),
    ("StagedOrder", "stagedP, stagedBoundary, faultsLeft, crashesLeft, retryRejected>>",
     "stagedBoundary, faultsLeft, crashesLeft, retryRejected>> /\\ stagedP' = FALSE"),
    ("AtomicVisibility", 'workflow /\\ tx = "idle"', 'TRUE /\\ tx = "idle"'),
    ("WorkflowEvidence", 'workflow /\\ durableP /\\ ~durableC /\\ tx = "idle"', 'workflow /\\ ~durableC /\\ tx = "idle"'),
    ("TimerOnly", 'tx = "idle" /\\ ~prefix', 'TRUE /\\ ~prefix'),
    ("KnownPersists", "durableP' = stagedP", "durableP' = FALSE"),
    ("BranchAgreement", "stagedBoundary' = BoundaryForBranch(branch)",
     "stagedBoundary' = \"tools_requested\""),
    ("BranchAgreement", "durableBoundary' = stagedBoundary",
     "durableBoundary' = \"tools_requested\""),
]


LEAN_MUTATIONS = {
    "FinalSettlement": [
        ("normal_atomic", "if workflow then", "if !workflow then"),
        ("workflow_requires_outcome", "workflow && !s.known", "false"),
        ("known_survives", "if workflow then {s with known := true}", "if workflow then {s with known := false}"),
        ("committed_boundary_survives", "| _, _ => s", "| _, _ => ⟨none, 0⟩"),
        ("terminal_count_matches_boundary", "b = .terminal then", "b = .tools then"),
    ],
    "CodeModeReplay": [
        ("no_approval_after_crash", "| _ => .lost", "| _ => .approved"),
        ("lost_approval_cannot_start", "s.approval = .ordinary ∨ s.approval = .approved", "s.approval = .ordinary ∨ s.approval = .lost"),
        ("dispatch_requires_checkpoint", "s.started < s.frontier", "s.started ≤ s.frontier"),
        ("no_start_after_stop", "(live : s.atStop = none) (ready", "(live : True) (ready"),
    ],
}


def verify(name, mutations, end):
    print(name)
    source = (MODEL / f"{name}.tla").read_text()
    config = (MODEL / f"{name}.cfg").read_text()
    lean = (MODEL / f"{name}.lean").read_text()
    with tempfile.TemporaryDirectory() as path:
        tmp = Path(path)
        check_tlc(tmp, name, source, config)
        check_lean(tmp, name, lean)
        for prop, original, broken in mutations:
            if source.partition(end)[0].count(original) != 1:
                sys.exit(f"Stale {prop} mutation: {original}")
            check_tlc(tmp, name, source.replace(original, broken, 1), config, prop)
        for theorem, original, broken in LEAN_MUTATIONS[name]:
            if lean.count(original) != 1:
                sys.exit(f"Stale {theorem} mutation: {original}")
            check_lean(tmp, name, lean.replace(original, broken), theorem)


if __name__ == "__main__":
    check_versions()
    cases = {
        "FinalSettlement": (SETTLEMENT_MUTATIONS, "Fairness =="),
        "CodeModeReplay": (REPLAY_MUTATIONS, "Progress =="),
    }
    for name in DURABLE_MODELS:
        verify(name, *cases[name])
