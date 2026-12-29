---- MODULE FinalSettlement ----
EXTENDS Naturals

VARIABLES
    tx,
    branch,
    durableP,
    durableU,
    durableC,
    durableBoundary,
    durableTerminalCount,
    stagedP,
    stagedU,
    stagedC,
    stagedBoundary,
    faultsLeft,
    crashesLeft,
    retryRejected

vars == <<
    tx, branch,
    durableP, durableU, durableC, durableBoundary, durableTerminalCount,
    stagedP, stagedU, stagedC, stagedBoundary,
    faultsLeft, crashesLeft, retryRejected
>>

Branches == {"terminal", "adopted", "stage", "pending_hooks", "tools"}
Boundaries == {"none", "attempt_completed", "steering_adopted", "stage_for_request", "pending_hooks", "tools_requested"}
TxStates == {"idle", "in_provider", "in_terminal_u", "in_canonical_c", "in_boundary", "ready_commit", "committed", "rolled_back"}

BoundaryForBranch(b) ==
    CASE b = "terminal"      -> "attempt_completed"
      [] b = "adopted"       -> "steering_adopted"
      [] b = "stage"         -> "stage_for_request"
      [] b = "pending_hooks" -> "pending_hooks"
      [] b = "tools"         -> "tools_requested"

Init ==
    /\ tx = "idle"
    /\ branch = "none"
    /\ durableP = FALSE
    /\ durableU = FALSE
    /\ durableC = FALSE
    /\ durableBoundary = "none"
    /\ durableTerminalCount = 0
    /\ stagedP = FALSE
    /\ stagedU = FALSE
    /\ stagedC = FALSE
    /\ stagedBoundary = "none"
    /\ faultsLeft = 1
    /\ crashesLeft = 1
    /\ retryRejected = FALSE

BeginSettlement(b) ==
    /\ tx \in {"idle", "rolled_back"}
    /\ ~durableP /\ ~durableU /\ ~durableC
    /\ b \in Branches
    /\ tx' = "in_provider"
    /\ branch' = b
    /\ UNCHANGED <<durableP, durableU, durableC, durableBoundary, durableTerminalCount,
                   stagedP, stagedU, stagedC, stagedBoundary, faultsLeft, crashesLeft, retryRejected>>

WriteProviderP ==
    /\ tx = "in_provider"
    /\ stagedP' = TRUE
    /\ tx' = "in_terminal_u"
    /\ UNCHANGED <<branch, durableP, durableU, durableC, durableBoundary, durableTerminalCount,
                   stagedU, stagedC, stagedBoundary, faultsLeft, crashesLeft, retryRejected>>

WriteTerminalU ==
    /\ tx = "in_terminal_u"
    /\ stagedP
    /\ stagedU' = TRUE
    /\ tx' = "in_canonical_c"
    /\ UNCHANGED <<branch, durableP, durableU, durableC, durableBoundary, durableTerminalCount,
                   stagedP, stagedC, stagedBoundary, faultsLeft, crashesLeft, retryRejected>>

WriteCanonicalC ==
    /\ tx = "in_canonical_c"
    /\ stagedP /\ stagedU
    /\ stagedC' = TRUE
    /\ tx' = "in_boundary"
    /\ UNCHANGED <<branch, durableP, durableU, durableC, durableBoundary, durableTerminalCount,
                   stagedP, stagedU, stagedBoundary, faultsLeft, crashesLeft, retryRejected>>

WriteBoundary ==
    /\ tx = "in_boundary"
    /\ stagedP /\ stagedU /\ stagedC
    /\ stagedBoundary' = BoundaryForBranch(branch)
    /\ tx' = "ready_commit"
    /\ UNCHANGED <<branch, durableP, durableU, durableC, durableBoundary, durableTerminalCount,
                   stagedP, stagedU, stagedC, faultsLeft, crashesLeft, retryRejected>>

FaultRollback ==
    /\ tx \in {"in_terminal_u", "in_canonical_c", "in_boundary"}
    /\ faultsLeft > 0
    /\ faultsLeft' = faultsLeft - 1
    /\ tx' = "rolled_back"
    /\ branch' = "none"
    /\ stagedP' = FALSE
    /\ stagedU' = FALSE
    /\ stagedC' = FALSE
    /\ stagedBoundary' = "none"
    /\ UNCHANGED <<durableP, durableU, durableC, durableBoundary, durableTerminalCount,
                   crashesLeft, retryRejected>>

CommitTx ==
    /\ tx = "ready_commit"
    /\ durableP' = stagedP
    /\ durableU' = stagedU
    /\ durableC' = stagedC
    /\ durableBoundary' = stagedBoundary
    /\ durableTerminalCount' =
        IF stagedBoundary = "attempt_completed"
        THEN durableTerminalCount + 1
        ELSE durableTerminalCount
    /\ stagedP' = FALSE
    /\ stagedU' = FALSE
    /\ stagedC' = FALSE
    /\ stagedBoundary' = "none"
    /\ tx' = "committed"
    /\ UNCHANGED <<branch, faultsLeft, crashesLeft, retryRejected>>

CrashAndReopen ==
    /\ tx \in {"in_provider", "in_terminal_u", "in_canonical_c", "in_boundary", "ready_commit", "committed"}
    /\ crashesLeft > 0
    /\ crashesLeft' = crashesLeft - 1
    /\ tx' = "idle"
    /\ branch' = "none"
    /\ stagedP' = FALSE
    /\ stagedU' = FALSE
    /\ stagedC' = FALSE
    /\ stagedBoundary' = "none"
    /\ UNCHANGED <<durableP, durableU, durableC, durableBoundary, durableTerminalCount,
                   faultsLeft, retryRejected>>

RejectDuplicateRetry ==
    /\ tx \in {"committed", "idle"}
    /\ durableP \/ durableU \/ durableC
    /\ ~retryRejected
    /\ retryRejected' = TRUE
    /\ UNCHANGED <<tx, branch, durableP, durableU, durableC, durableBoundary, durableTerminalCount,
                   stagedP, stagedU, stagedC, stagedBoundary, faultsLeft, crashesLeft>>

Done ==
    /\ durableC
    /\ retryRejected
    /\ tx \in {"committed", "idle"}
    /\ UNCHANGED vars

Next ==
    \/ \E b \in Branches: BeginSettlement(b)
    \/ WriteProviderP
    \/ WriteTerminalU
    \/ WriteCanonicalC
    \/ WriteBoundary
    \/ FaultRollback
    \/ CommitTx
    \/ CrashAndReopen
    \/ RejectDuplicateRetry
    \/ Done

Fairness ==
    /\ WF_vars(\E b \in Branches: BeginSettlement(b))
    /\ WF_vars(WriteProviderP)
    /\ WF_vars(WriteTerminalU)
    /\ WF_vars(WriteCanonicalC)
    /\ WF_vars(WriteBoundary)
    /\ WF_vars(CommitTx)
    /\ WF_vars(RejectDuplicateRetry)

Spec == Init /\ [][Next]_vars /\ Fairness

TypeInvariant ==
    /\ tx \in TxStates
    /\ branch \in (Branches \cup {"none"})
    /\ durableP \in BOOLEAN
    /\ durableU \in BOOLEAN
    /\ durableC \in BOOLEAN
    /\ durableBoundary \in Boundaries
    /\ durableTerminalCount \in 0..2
    /\ stagedP \in BOOLEAN
    /\ stagedU \in BOOLEAN
    /\ stagedC \in BOOLEAN
    /\ stagedBoundary \in Boundaries
    /\ faultsLeft \in 0..1
    /\ crashesLeft \in 0..1
    /\ retryRejected \in BOOLEAN

StagedOrder ==
    /\ (stagedU => stagedP)
    /\ (stagedC => stagedU)
    /\ (stagedBoundary # "none" => stagedC)

BranchAgreement ==
    /\ (tx = "ready_commit" => stagedBoundary = BoundaryForBranch(branch))
    /\ (tx = "committed" => durableBoundary = BoundaryForBranch(branch))

DeferredInput ==
    (branch = "stage" /\ tx = "committed")
        => (durableBoundary = "stage_for_request" /\ durableTerminalCount = 0)

CommittedBoundaryPersists == [][durableBoundary # "none" => UNCHANGED durableBoundary]_vars

ImplicationChain ==
    /\ (durableC => durableU)
    /\ (durableU => durableP)

AtomicVisibility ==
    /\ (durableP <=> durableU)
    /\ (durableU <=> durableC)
    /\ (durableC <=> (durableBoundary # "none"))

TerminalUniqueness ==
    /\ durableTerminalCount <= 1
    /\ ((durableBoundary = "attempt_completed") <=> (durableTerminalCount = 1))

BoundaryExclusivity ==
    (durableBoundary \in {"steering_adopted", "stage_for_request", "pending_hooks", "tools_requested"}) => (durableTerminalCount = 0)

NoUncommittedLeak ==
    (tx \in {"idle", "rolled_back", "committed"}) =>
        (~stagedP /\ ~stagedU /\ ~stagedC /\ stagedBoundary = "none")

EventualSettlement == <>(durableC /\ retryRejected)

====
