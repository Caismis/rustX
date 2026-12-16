----------------------------- MODULE AgentLoop -----------------------------
EXTENDS Naturals, Sequences

CONSTANT TransientLimit, OverflowLimit, CorrectiveLimit, MalformedLimit
VARIABLE s

Kinds == {"transient", "overflow", "corrective"}
Limit == [kind \in Kinds |-> CASE kind = "transient" -> TransientLimit
                               [] kind = "overflow" -> OverflowLimit
                               [] OTHER -> CorrectiveLimit]
Zero == [kind \in Kinds |-> 0]
Calls == {1, 2}
Outcomes == {"Completed", "Failed", "Cancelled"}
Used == s.spent["transient"] + s.spent["overflow"] + s.spent["corrective"]

Init ==
    s = [phase |-> "Idle", machine |-> "Idle", cancelled |-> FALSE,
         starts |-> 0, dispatches |-> 0, startsAtCancel |-> 0, spent |-> Zero,
         accepted |-> FALSE, malformed |-> FALSE, streak |-> 0,
         live |-> {}, ready |-> {}, canonical |-> <<>>,
         outcome |-> "None", terminalEvents |-> 0]

Select(outcome) ==
    [s EXCEPT !.phase = "Selected", !.outcome = outcome,
              !.terminalEvents = IF outcome = "Completed" THEN 1 ELSE @]

AdmitAttempt ==
    /\ s.phase = "Idle"
    /\ s' = [s EXCEPT !.phase = "Between", !.machine = "RunningModel"]

RequestCancel ==
    /\ ~s.cancelled
    /\ s' = [s EXCEPT !.cancelled = TRUE, !.startsAtCancel = s.starts]

BeginLogicalStep ==
    /\ s.phase = "Between"
    /\ ~s.cancelled
    /\ s' = [s EXCEPT !.phase = "Prepare", !.starts = 0, !.dispatches = 0,
                      !.spent = Zero, !.accepted = FALSE, !.malformed = FALSE,
                      !.live = {}, !.ready = {}, !.canonical = <<>>]

CancelAtCheckpoint ==
    /\ s.phase \in {"Between", "Prepare", "Running", "TextReady", "PostTools"}
    /\ s.cancelled
    /\ s' = Select("Cancelled")

CommitRequestStart ==
    /\ s.phase = "Prepare"
    /\ ~s.cancelled
    /\ s' = [s EXCEPT !.phase = "StartCommitted", !.starts = @ + 1]

DispatchProvider ==
    /\ s.phase = "StartCommitted"
    /\ s' = [s EXCEPT !.phase = "Running", !.dispatches = @ + 1]

Retry(kind) ==
    /\ s.phase = "Running"
    /\ s.spent[kind] < Limit[kind]
    /\ s' = [s EXCEPT !.phase = "Prepare", !.spent[kind] = @ + 1]

SelectModelFailure ==
    /\ s.phase \in {"Prepare", "Running"}
    /\ s' = Select("Failed")

ReceiveText ==
    /\ s.phase = "Running"
    /\ s' = [s EXCEPT !.phase = "TextReady", !.streak = 0]

PassTextCancellationCheck ==
    /\ s.phase = "TextReady"
    /\ ~s.cancelled
    /\ s' = [s EXCEPT !.phase = "TextCommit"]

CommitFinalOutput ==
    /\ s.phase = "TextCommit"
    /\ s' = Select("Completed")

CommitTextWithInbound ==
    /\ s.phase = "TextCommit"
    /\ s' = [s EXCEPT !.phase = "Between"]

AcceptToolBatch(malformed) ==
    /\ s.phase = "Running"
    /\ s' = [s EXCEPT !.phase = "Tools", !.machine = "WaitingForTool",
                      !.accepted = TRUE, !.malformed = malformed,
                      !.streak = IF malformed THEN @ ELSE 0]

StartTool(call) ==
    /\ s.phase = "Tools"
    /\ ~s.cancelled
    /\ ~s.malformed
    /\ call \notin s.live \cup s.ready
    /\ s' = [s EXCEPT !.live = @ \cup {call}]

ResolveTool(call) ==
    /\ s.phase = "Tools"
    /\ call \notin s.ready
    /\ (call \in s.live \/ s.cancelled \/ s.malformed)
    /\ s' = [s EXCEPT !.live = @ \ {call}, !.ready = @ \cup {call}]

CommitToolBatch ==
    /\ s.phase = "Tools"
    /\ s.ready = Calls
    /\ s' = [s EXCEPT !.phase = "PostTools", !.canonical = <<1, 2>>]

FinishTools ==
    /\ s.phase = "PostTools"
    /\ ~s.cancelled
    /\ s' = [s EXCEPT !.phase = "ToolBoundary", !.machine = "RunningModel"]

FinishToolTurn ==
    /\ s.phase = "ToolBoundary"
    /\ LET nextStreak == s.streak + IF s.malformed THEN 1 ELSE 0 IN
       s' = IF nextStreak >= MalformedLimit
            THEN [Select("Failed") EXCEPT !.streak = nextStreak]
            ELSE IF s.cancelled THEN [Select("Cancelled") EXCEPT !.streak = nextStreak]
            ELSE [s EXCEPT !.phase = "Between", !.streak = nextStreak]

SettleMachine ==
    /\ s.phase = "Selected"
    /\ s' = [s EXCEPT !.phase = "Settled",
                      !.machine = IF s.outcome = "Completed" THEN "Completed" ELSE "Failed"]

PublishTerminal ==
    /\ s.phase = "Settled"
    /\ s' = [s EXCEPT !.phase = "Published",
                      !.terminalEvents = IF s.outcome = "Completed" THEN @ ELSE @ + 1]

ExecutionProgress ==
    \/ AdmitAttempt
    \/ BeginLogicalStep
    \/ CancelAtCheckpoint
    \/ CommitRequestStart
    \/ DispatchProvider
    \/ \E kind \in Kinds : Retry(kind)
    \/ SelectModelFailure
    \/ ReceiveText
    \/ PassTextCancellationCheck
    \/ CommitFinalOutput
    \/ CommitTextWithInbound
    \/ \E malformed \in BOOLEAN : AcceptToolBatch(malformed)
    \/ \E call \in Calls : StartTool(call) \/ ResolveTool(call)
    \/ CommitToolBatch
    \/ FinishTools
    \/ FinishToolTurn
    \/ SettleMachine
    \/ PublishTerminal

Done == /\ s.phase = "Published" /\ UNCHANGED s

Next ==
    \/ ExecutionProgress
    \/ RequestCancel
    \/ Done

Spec == Init /\ [][Next]_s /\ WF_s(ExecutionProgress)

NoStartAfterCancel == s.cancelled => s.starts = s.startsAtCancel
DispatchHasStart == s.dispatches <= s.starts

RetryBudget ==
    /\ \A kind \in Kinds : s.spent[kind] <= Limit[kind]
    /\ s.starts <= 1 + Used

OrderedToolResults == s.canonical \in {<<>>, <<1, 2>>}

BatchBeforeContinuation ==
    /\ s.accepted /\ s.phase \notin {"Tools"}
    => s.canonical = <<1, 2>> /\ s.ready = Calls

MalformedLimitSettles ==
    s.streak >= MalformedLimit => s.outcome = "Failed"

OneTerminal ==
    /\ s.terminalEvents <= 1
    /\ s.phase = "Published" =>
        /\ s.terminalEvents = 1
        /\ s.outcome \in Outcomes
        /\ s.machine = IF s.outcome = "Completed" THEN "Completed" ELSE "Failed"

LogicalStepSettles ==
    (s.phase \in {"Prepare", "StartCommitted", "Running", "TextReady",
                  "TextCommit", "Tools", "PostTools", "ToolBoundary"})
    ~> (s.phase \in {"Between", "Selected", "Settled", "Published"})

TerminalChoiceStable == s.outcome \in Outcomes => s.outcome' = s.outcome
TerminalChoicePersists == [][TerminalChoiceStable]_s

ToolBatchSettles == (s.phase = "Tools") ~> (s.phase = "PostTools")
CancellationSettles == s.cancelled ~> (s.phase = "Published")
=============================================================================
