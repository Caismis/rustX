---- MODULE AuxiliaryLifecycle ----
EXTENDS Naturals
VARIABLE s

Init == s = [phase |-> "admitted", stop |-> "none", blocked |-> FALSE,
             stream |-> FALSE, entered |-> FALSE, owner |-> TRUE,
             primary |-> "parked", discarded |-> FALSE, available |-> FALSE]

Stop ==
    /\ s.stop = "none" /\ s.owner
    /\ \E reason \in {"cancel", "close"} :
        s' = [s EXCEPT !.stop = reason, !.blocked = (s.phase = "admitted")]

Grant ==
    /\ s.phase = "admitted" /\ s.stop = "none"
    /\ s' = [s EXCEPT !.phase = "granted"]

Enter ==
    /\ s.phase = "granted"
    /\ s' = [s EXCEPT !.phase = "running", !.entered = TRUE, !.stream = TRUE]

Join ==
    /\ s.phase = "running" \/ (s.phase = "admitted" /\ s.stop # "none")
    /\ s' = [s EXCEPT !.phase = "joined", !.stream = FALSE]

Settle ==
    /\ s.phase = "joined"
    /\ s' = [s EXCEPT !.phase = "settled", !.owner = FALSE,
              !.available = ~s.discarded, !.primary = s.primary]

Discard ==
    /\ ~s.discarded
    /\ s' = [s EXCEPT !.discarded = TRUE, !.available = FALSE]

Progress == Grant \/ Enter \/ Join \/ Settle
Next == Progress \/ Stop \/ Discard \/ (s.phase = "settled" /\ s' = s)
Spec == Init /\ [][Next]_s /\ WF_s(Progress)

StopWins == s.blocked => ~s.entered
PhysicalRelease == /\ s.owner = (s.phase # "settled")
                   /\ (s.stream => s.owner)
PrimaryIsolation == s.primary = "parked"
TemporaryResult == s.available => (~s.discarded /\ s.phase = "settled")
StopSettles == (s.stop # "none") ~> (~s.owner)
====
