---- MODULE McpRequest ----
EXTENDS Naturals

VARIABLE s
Init == s = [phase |-> "waiting", admitted |-> FALSE, cancelled |-> FALSE,
             decision |-> "pending", evidence |-> "none", reported |-> "pending",
             postOwned |-> FALSE, stoppedBeforeSend |-> FALSE]

Admit ==
    /\ ~s.admitted
    /\ s' = [s EXCEPT !.admitted = TRUE]

BeginDispatch ==
    /\ s.phase = "waiting"
    /\ s' = [s EXCEPT !.phase = IF s.cancelled THEN "released" ELSE "dispatch"]

RegisterPost ==
    /\ s.phase = "dispatch"
    /\ s' = [s EXCEPT !.phase = "http", !.postOwned = ~s.cancelled]

Release ==
    /\ s.phase \in {"dispatch", "http"}
    /\ s' = [s EXCEPT !.phase = "released"]

NoFurtherDispatch ==
    /\ s.phase = "waiting"
    /\ s' = [s EXCEPT !.phase = "released"]

Cancel ==
    /\ s.admitted /\ ~s.cancelled
    /\ s' = [s EXCEPT !.cancelled = TRUE, !.stoppedBeforeSend = s.phase = "waiting"]

\* The last response check after the cancellation race. A local notification
\* result or a closed channel gives no evidence about the remote effect.
Decide ==
    /\ s.cancelled /\ s.decision = "pending"
    /\ \E fact \in {"result", "rpcError", "localCancel", "ended", "none"} :
        /\ fact \in {"result", "rpcError"} => s.postOwned
        /\ s' = [s EXCEPT !.evidence = fact,
                  !.decision = IF fact \in {"result", "rpcError"} THEN "observed" ELSE "unknown"]

Report ==
    /\ s.decision # "pending" /\ s.reported = "pending"
    /\ s.phase = "released"
    /\ s' = [s EXCEPT !.reported = s.decision]

Progress == BeginDispatch \/ RegisterPost \/ Release \/ NoFurtherDispatch \/ Decide \/ Report
Next == Admit \/ Cancel \/ Progress \/ (s.reported # "pending" /\ UNCHANGED s)
Spec == Init /\ [][Next]_s /\ WF_s(Progress)
NoLateDispatch == s.stoppedBeforeSend => s.phase \notin {"dispatch", "http"}
ReportAfterRelease == s.reported # "pending" => s.phase = "released"
OnlyCorrelated == s.decision = "observed" <=> s.evidence \in {"result", "rpcError"}
DecisionPreserved == s.reported # "pending" => s.reported = s.decision
CancelSettles == s.cancelled ~> (s.reported # "pending")
====
