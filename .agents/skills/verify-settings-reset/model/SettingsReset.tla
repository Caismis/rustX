-------------------------- MODULE SettingsReset --------------------------
EXTENDS Naturals
VARIABLES status, blocked, protected, draft, project
vars == <<status, blocked, protected, draft, project>>
Definitions == {"absent", "invalid", "paused", "ready", "unreadable"}
Effective == IF project = "absent" THEN "user"
             ELSE IF project = "ready" THEN "workspace" ELSE "unavailable"
ShadowSafety == (Effective = "user") <=> (project = "absent")
Observe == /\ project' \in Definitions
           /\ UNCHANGED <<status, blocked, protected, draft>>
Units == {1, 2}
Outcomes == {"done", "rejected", "unknown", "conflict"}
At(s) == {u \in Units : status[u] = s}
Idle == At("sending") = {}
Init == /\ project = "absent"
        /\ status = [u \in Units |-> "queued"]
        /\ blocked = FALSE
        /\ protected = {}
        /\ draft = TRUE
Dispatch(u) ==
    /\ Idle /\ ~blocked /\ u \in At("queued")
    /\ status' = [status EXCEPT ![u] = "sending"]
    /\ UNCHANGED <<blocked, protected, draft, project>>
Settle(u, result) ==
    /\ u \in At("sending")
    /\ status' = [status EXCEPT ![u] = result]
    /\ UNCHANGED project
    /\ blocked' = TRUE
    /\ protected' = IF result = "rejected" THEN protected ELSE protected \cup {u}
    /\ draft' = ~(\A v \in Units : status'[v] = "done")
Retry ==
    /\ Idle /\ ~blocked /\ At("queued") = {} /\ At("rejected") # {}
    /\ status' = [u \in Units |-> IF status[u] = "rejected" THEN "queued" ELSE status[u]]
    /\ UNCHANGED <<blocked, protected, draft, project>>
Read == /\ blocked /\ blocked' = FALSE /\ UNCHANGED <<status, protected, draft, project>>
Next == (\E u \in Units : Dispatch(u) \/ (\E r \in Outcomes : Settle(u, r)))
        \/ Observe \/ Read \/ Retry \/ UNCHANGED vars
Spec == Init /\ [][Next]_vars
OneWriter == ~(At("sending") = Units)
ReadBarrier == blocked => Idle
EverySettlementBlocks == [][(~Idle /\ Idle') => blocked']_vars
NoReplay == \A u \in protected : status[u] \in Outcomes
PreserveDraft == ~draft => At("done") = Units
=============================================================================
