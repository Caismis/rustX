---- MODULE AuxiliaryLifecycle ----
EXTENDS Naturals
VARIABLE s

Init == s = [phase |-> "admitted", stop |-> "none", blocked |-> FALSE,
             stream |-> FALSE, entered |-> FALSE, owner |-> TRUE,
             closing |-> FALSE, closed |-> FALSE, primary |-> "parked", discarded |-> FALSE, available |-> FALSE]

Cancel ==
    /\ s.stop = "none" /\ s.owner
    /\ s' = [s EXCEPT !.stop = "cancel", !.blocked = (s.phase = "admitted")]

RequestClose ==
    /\ ~s.closing
    /\ s' = [s EXCEPT !.closing = TRUE, !.stop = "close", !.blocked = (s.phase = "admitted")]

FinishClose ==
    /\ s.closing /\ ~s.closed
    /\ ~s.owner
    /\ s' = [s EXCEPT !.closed = TRUE]

Grant ==
    /\ s.phase = "admitted" /\ s.stop = "none"
    /\ s' = [s EXCEPT !.phase = "granted"]

Enter ==
    /\ s.phase = "granted"
    /\ s' = [s EXCEPT !.phase = "running", !.entered = TRUE, !.stream = TRUE]

Join ==
    /\ s.phase = "running" \/ (s.phase = "admitted" /\ s.stop # "none")
    /\ s' = [s EXCEPT !.phase = "joined", !.stream = FALSE]

Publish ==
    /\ s.phase = "joined"
    /\ s' = [s EXCEPT !.phase = "published",
              !.available = ~s.discarded, !.primary = s.primary]

Retire ==
    /\ s.phase = "published"
    /\ s' = [s EXCEPT !.phase = "retired", !.owner = FALSE]

Discard ==
    /\ ~s.discarded
    /\ s' = [s EXCEPT !.discarded = TRUE, !.available = FALSE]

Progress == Grant \/ Enter \/ Join \/ Publish \/ Retire \/ FinishClose
Next == Progress \/ Cancel \/ RequestClose \/ Discard \/ (s.closed /\ s' = s)
Spec == Init /\ [][Next]_s /\ WF_s(Progress)

StopWins == s.blocked => ~s.entered
PhysicalRelease == /\ s.owner = (s.phase # "retired")
                   /\ (s.stream => s.owner)
PrimaryIsolation == s.primary = "parked"
TemporaryResult == s.available => (~s.discarded /\ s.phase \in {"published", "retired"})
CloseWaitsForRetirement == s.closed => ~s.owner
CloseCompletes == s.closing ~> s.closed
StopSettles == (s.stop # "none") ~> (~s.owner)
====
