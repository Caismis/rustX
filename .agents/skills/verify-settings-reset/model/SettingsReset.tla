-------------------------- MODULE SettingsReset --------------------------
EXTENDS Naturals
VARIABLES status, blocked, protected, draft
vars == <<status, blocked, protected, draft>>
Units == {1, 2}
Outcomes == {"done", "rejected", "unknown", "conflict"}
At(s) == {u \in Units : status[u] = s}
Idle == At("sending") = {}
Init == /\ status = [u \in Units |-> "queued"]
        /\ blocked = FALSE
        /\ protected = {}
        /\ draft = TRUE
Dispatch(u) ==
    /\ Idle /\ ~blocked /\ u \in At("queued")
    /\ status' = [status EXCEPT ![u] = "sending"]
    /\ UNCHANGED <<blocked, protected, draft>>
Settle(u, result) ==
    /\ u \in At("sending")
    /\ status' = [status EXCEPT ![u] = result]
    /\ blocked' = TRUE
    /\ protected' = IF result = "rejected" THEN protected ELSE protected \cup {u}
    /\ draft' = ~(\A v \in Units : status'[v] = "done")
Retry ==
    /\ Idle /\ ~blocked /\ At("queued") = {} /\ At("rejected") # {}
    /\ status' = [u \in Units |-> IF status[u] = "rejected" THEN "queued" ELSE status[u]]
    /\ UNCHANGED <<blocked, protected, draft>>
Read == /\ blocked /\ blocked' = FALSE /\ UNCHANGED <<status, protected, draft>>
Next == (\E u \in Units : Dispatch(u) \/ (\E r \in Outcomes : Settle(u, r)))
        \/ Read \/ Retry \/ UNCHANGED vars
Spec == Init /\ [][Next]_vars
OneWriter == ~(At("sending") = Units)
ReadBarrier == blocked => Idle
EverySettlementBlocks == [][(~Idle /\ Idle') => blocked']_vars
NoReplay == \A u \in protected : status[u] \in Outcomes
PreserveDraft == ~draft => At("done") = Units
=============================================================================
