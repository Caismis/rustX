---- MODULE FinalSettlement ----
EXTENDS Naturals

VARIABLES workflow, prefix,
    tx,
    branch,
    durableP,
    durableC,
    durableBoundary,
    durableTerminalCount,
    stagedP,
    stagedC,
    stagedBoundary,
    faultsLeft,
    crashesLeft,
    retryRejected

base == <<
    tx, branch,
    durableP, durableC, durableBoundary, durableTerminalCount,
    stagedP, stagedC, stagedBoundary,
    faultsLeft, crashesLeft, retryRejected
>>

vars == <<workflow, prefix, base>>

Branches == {"terminal", "adopted", "stage", "pending_hooks", "tools"}
Boundaries == {"none", "attempt_completed", "steering_adopted", "stage_for_request", "pending_hooks", "tools_requested", "workflow_message"}
TxStates == {"declined", "idle", "in_provider", "in_canonical_c", "in_boundary", "ready_commit", "committed", "rolled_back"}

BoundaryForBranch(b) ==
    CASE b = "workflow"      -> "workflow_message"
      [] b = "terminal"      -> "attempt_completed"
      [] b = "adopted"       -> "steering_adopted"
      [] b = "stage"         -> "stage_for_request"
      [] b = "pending_hooks" -> "pending_hooks"
      [] b = "tools"         -> "tools_requested"

Init ==
    /\ workflow \in BOOLEAN /\ prefix = FALSE
    /\ tx = "idle"
    /\ branch = "none"
    /\ durableP = FALSE
    /\ durableC = FALSE
    /\ durableBoundary = "none"
    /\ durableTerminalCount = 0
    /\ stagedP = FALSE
    /\ stagedC = FALSE
    /\ stagedBoundary = "none"
    /\ faultsLeft = 1
    /\ crashesLeft = 1
    /\ retryRejected = FALSE

BeginSettlement(b) ==
    /\ UNCHANGED <<workflow, prefix>>
    /\ tx \in {"idle", "rolled_back"}
    /\ durableP = workflow /\ ~durableC
    /\ workflow = (b = "workflow")
    /\ tx' = IF workflow THEN "in_canonical_c" ELSE "in_provider"
    /\ stagedP' = durableP
    /\ branch' = b
    /\ UNCHANGED <<durableP, durableC, durableBoundary, durableTerminalCount,
                   stagedC, stagedBoundary, faultsLeft, crashesLeft, retryRejected>>

WriteProviderP ==
    /\ UNCHANGED <<workflow, prefix>>
    /\ tx = "in_provider"
    /\ stagedP' = TRUE
    /\ tx' = "in_canonical_c"
    /\ UNCHANGED <<branch, durableP, durableC, durableBoundary, durableTerminalCount,
                   stagedC, stagedBoundary, faultsLeft, crashesLeft, retryRejected>>

WriteCanonicalC ==
    /\ UNCHANGED <<workflow, prefix>>
    /\ tx = "in_canonical_c"
    /\ stagedP
    /\ stagedC' = TRUE
    /\ tx' = "in_boundary"
    /\ UNCHANGED <<branch, durableP, durableC, durableBoundary, durableTerminalCount,
                   stagedP, stagedBoundary, faultsLeft, crashesLeft, retryRejected>>

WriteBoundary ==
    /\ UNCHANGED <<workflow, prefix>>
    /\ tx = "in_boundary"
    /\ stagedP /\ stagedC
    /\ stagedBoundary' = BoundaryForBranch(branch)
    /\ tx' = "ready_commit"
    /\ UNCHANGED <<branch, durableP, durableC, durableBoundary, durableTerminalCount,
                   stagedP, stagedC, faultsLeft, crashesLeft, retryRejected>>

FaultRollback ==
    /\ UNCHANGED <<workflow, prefix>>
    /\ tx \in {"in_canonical_c", "in_boundary"}
    /\ faultsLeft > 0
    /\ faultsLeft' = faultsLeft - 1
    /\ tx' = "rolled_back"
    /\ branch' = "none"
    /\ stagedP' = FALSE
    /\ stagedC' = FALSE
    /\ stagedBoundary' = "none"
    /\ UNCHANGED <<durableP, durableC, durableBoundary, durableTerminalCount,
                   crashesLeft, retryRejected>>

CommitTx ==
    /\ UNCHANGED <<workflow, prefix>>
    /\ tx = "ready_commit"
    /\ durableP' = stagedP
    /\ durableC' = stagedC
    /\ durableBoundary' = stagedBoundary
    /\ durableTerminalCount' =
        IF stagedBoundary = "attempt_completed"
        THEN durableTerminalCount + 1
        ELSE durableTerminalCount
    /\ stagedP' = FALSE
    /\ stagedC' = FALSE
    /\ stagedBoundary' = "none"
    /\ tx' = "committed"
    /\ faultsLeft' = 0 \* No more fault sites after commit.
    /\ UNCHANGED <<branch, crashesLeft, retryRejected>>

CrashAndReopen ==
    /\ UNCHANGED <<workflow, prefix>>
    /\ tx \in {"in_provider", "in_canonical_c", "in_boundary", "ready_commit", "committed"}
    /\ crashesLeft > 0
    /\ crashesLeft' = crashesLeft - 1
    /\ tx' = "idle"
    /\ branch' = "none"
    /\ stagedP' = FALSE
    /\ stagedC' = FALSE
    /\ stagedBoundary' = "none"
    /\ UNCHANGED <<durableP, durableC, durableBoundary, durableTerminalCount,
                   faultsLeft, retryRejected>>

RejectDuplicateRetry ==
    /\ UNCHANGED <<workflow, prefix>>
    /\ tx \in {"committed", "idle"}
    /\ durableC
    /\ ~retryRejected
    /\ retryRejected' = TRUE
    /\ UNCHANGED <<tx, branch, durableP, durableC, durableBoundary, durableTerminalCount,
                   stagedP, stagedC, stagedBoundary, faultsLeft, crashesLeft>>

Done ==
    /\ durableC
    /\ retryRejected
    /\ tx \in {"committed", "idle"}
    /\ UNCHANGED vars

TimerCheckpoint ==
    /\ tx = "idle" /\ ~prefix /\ ~durableP
    /\ prefix' = TRUE
    /\ UNCHANGED <<workflow, base>>

KnownOutcome ==
    /\ UNCHANGED <<workflow, prefix>>
    /\ workflow /\ tx = "idle" /\ ~durableP
    /\ durableP' = TRUE
    /\ UNCHANGED <<tx, branch, durableC, durableBoundary, durableTerminalCount,
                   stagedP, stagedC, stagedBoundary, faultsLeft, crashesLeft, retryRejected>>

Decline ==
    /\ workflow /\ durableP /\ ~durableC /\ tx = "idle"
    /\ tx' = "declined"
    /\ UNCHANGED <<workflow, prefix, branch, durableP, durableC, durableBoundary, durableTerminalCount,
                   stagedP, stagedC, stagedBoundary, faultsLeft, crashesLeft, retryRejected>>

Next ==
    \/ Decline
    \/ (tx = "declined" /\ UNCHANGED vars)
    \/ TimerCheckpoint
    \/ KnownOutcome
    \/ \E b \in (Branches \cup {"workflow"}): BeginSettlement(b)
    \/ WriteProviderP
    \/ WriteCanonicalC
    \/ WriteBoundary
    \/ FaultRollback
    \/ CommitTx
    \/ CrashAndReopen
    \/ RejectDuplicateRetry
    \/ Done

Fairness ==
    /\ WF_vars(KnownOutcome)
    /\ WF_vars(\E b \in (Branches \cup {"workflow"}): BeginSettlement(b))
    /\ WF_vars(WriteProviderP)
    /\ WF_vars(WriteCanonicalC)
    /\ WF_vars(WriteBoundary)
    /\ WF_vars(CommitTx)
    /\ WF_vars(RejectDuplicateRetry)

Spec == Init /\ [][Next]_vars /\ Fairness

TypeInvariant ==
    /\ tx \in TxStates
    /\ workflow \in BOOLEAN /\ prefix \in BOOLEAN
    /\ branch \in (Branches \cup {"workflow", "none"})
    /\ durableP \in BOOLEAN
    /\ durableC \in BOOLEAN
    /\ durableBoundary \in Boundaries
    /\ durableTerminalCount \in 0..2
    /\ stagedP \in BOOLEAN
    /\ stagedC \in BOOLEAN
    /\ stagedBoundary \in Boundaries
    /\ faultsLeft \in 0..1
    /\ crashesLeft \in 0..1
    /\ retryRejected \in BOOLEAN

StagedOrder ==
    /\ (stagedC => stagedP)
    /\ (stagedBoundary # "none" => stagedC)

BranchAgreement ==
    /\ (tx = "ready_commit" => stagedBoundary = BoundaryForBranch(branch))
    /\ (tx = "committed" => durableBoundary = BoundaryForBranch(branch))

DeferredInput ==
    (branch = "stage" /\ tx = "committed")
        => (durableBoundary = "stage_for_request" /\ durableTerminalCount = 0)

CommittedBoundaryPersists == [][durableBoundary # "none" => UNCHANGED durableBoundary]_vars

KnownPersists == [][durableP => durableP']_vars
TimerOnly == [][prefix' # prefix => (~prefix /\ ~durableP /\ tx = "idle" /\ UNCHANGED base)]_vars

ImplicationChain == durableC => durableP

WorkflowEvidence ==
    /\ (tx = "declined" => (workflow /\ durableP /\ ~durableC))
    /\ (workflow /\ durableC => durableBoundary = "workflow_message")

AtomicVisibility ==
    /\ (~workflow => (durableP <=> durableC))
    /\ (durableC <=> (durableBoundary # "none"))

TerminalUniqueness ==
    /\ durableTerminalCount <= 1
    /\ ((durableBoundary = "attempt_completed") <=> (durableTerminalCount = 1))

BoundaryExclusivity ==
    (durableBoundary \in {"steering_adopted", "stage_for_request", "pending_hooks", "tools_requested", "workflow_message"}) => (durableTerminalCount = 0)

NoUncommittedLeak ==
    (tx \in {"idle", "rolled_back", "committed"}) =>
        (~stagedP /\ ~stagedC /\ stagedBoundary = "none")

EventualSettlement == <>((durableC /\ retryRejected) \/ tx = "declined")

====
