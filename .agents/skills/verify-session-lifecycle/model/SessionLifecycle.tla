---- MODULE SessionLifecycle ----
EXTENDS Naturals
VARIABLE s

Init == s = [phase |-> "private", listed |-> FALSE, revision |-> 1,
             cut |-> 0, exported |-> 0, pending |-> FALSE, files |-> 2]

Create ==
    /\ s.phase = "private"
    /\ \/ s' = [s EXCEPT !.phase = "failed"]
       \/ \E result \in {"live", "syncError"} :
            s' = [s EXCEPT !.phase = result, !.listed = TRUE]

Live == s.phase \in {"live", "syncError"}

Capture ==
    /\ Live /\ s.cut = 0
    /\ s' = [s EXCEPT !.cut = s.revision]

Append ==
    /\ Live /\ s.revision = 1
    /\ s' = [s EXCEPT !.revision = 2]

Export ==
    /\ Live /\ s.cut > 0 /\ s.exported = 0
    /\ s' = [s EXCEPT !.exported = s.cut]

Delete ==
    /\ Live /\ (s.cut = 0 \/ s.exported > 0)
    /\ \/ s' = s
       \/ \E status \in {"uncertain", "confirmed"} :
            s' = [s EXCEPT !.phase = status, !.pending = TRUE, !.listed = FALSE]

Recover ==
    /\ s.phase = "uncertain"
    /\ s' = [s EXCEPT !.phase = "confirmed"]

Cleanup ==
    /\ s.phase = "confirmed"
    /\ IF s.files > 0
       THEN s' = [s EXCEPT !.files = @ - 1]
       ELSE s' = [s EXCEPT !.phase = "retired", !.pending = FALSE]

Interrupted ==
    /\ s.phase = "confirmed"
    /\ s' = [s EXCEPT !.phase = "retry"]

Retry ==
    /\ s.phase = "retry"
    /\ s' = [s EXCEPT !.phase = "confirmed"]

Next == Create \/ Capture \/ Append \/ Export \/ Delete \/ Recover \/ Cleanup
        \/ Interrupted \/ Retry \/ (s.phase \in {"failed", "retired"} /\ s' = s)
Spec == Init /\ [][Next]_s /\ WF_s(Recover) /\ WF_s(Retry) /\ SF_s(Cleanup)

CatalogVisibility == s.listed = Live
FrozenExport == s.exported = 0 \/ s.exported = s.cut
ConfirmedRemoval == s.files < 2 => s.phase \in {"confirmed", "retry", "retired"}
WorkRetained == /\ s.pending = (s.phase \in {"uncertain", "confirmed", "retry"})
                /\ (s.phase = "retired" => s.files = 0)
RecoveryCompletes == s.pending ~> (s.phase = "retired")
====
