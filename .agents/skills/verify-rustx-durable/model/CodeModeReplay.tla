---- MODULE CodeModeReplay ----
EXTENDS Naturals

VARIABLE s
Calls == 2
Live == s.stop = "none" /\ s.batch = 0
Running == Live /\ s.phase = "running"

Init ==
    s = [phase |-> "running", workers |-> 1, owners |-> 1, crashes |-> 2,
         issued |-> 0, frontier |-> 0, started |-> 0, settled |-> 0,
         delivery |-> 0, seen |-> 0, ack |-> 0,
         review |-> "none", stop |-> "none", atStop |-> 0, candidate |-> FALSE,
         batch |-> 0, store |-> 0]

Issue ==
    /\ Running /\ s.seen = s.delivery /\ s.issued = s.seen
    /\ s.issued < Calls
    /\ s' = [s EXCEPT !.issued = @ + 1]

Checkpoint ==
    /\ Running /\ s.seen = s.delivery
    /\ s.issued > s.frontier \/ (s.seen = Calls /\ s.ack < Calls)
    /\ s' = [s EXCEPT !.frontier = s.issued, !.ack = s.seen]

RequestApproval ==
    /\ Running /\ s.seen = s.delivery /\ s.frontier > s.started
    /\ s.review = "none"
    /\ s' = [s EXCEPT !.review = "waiting"]

Allow ==
    /\ Live /\ s.review = "waiting"
    /\ s' = [s EXCEPT !.review = "approved"]

Dispatch ==
    /\ s.batch = 0
    /\ s.stop = "none"
    /\ (s.phase = "running" /\ s.seen = s.delivery)
        \/ (s.phase \in {"reaping", "parked"} /\ s.review = "approved")
    /\ s.started < s.issued
    /\ s.started < s.frontier
    /\ s.review \in {"none", "approved"}
    /\ s' = [s EXCEPT !.started = @ + 1, !.review = "none"]

Complete ==
    /\ Live /\ s.settled < s.started
    /\ s' = [s EXCEPT !.settled = @ + 1]

JournalDelivery ==
    /\ Running /\ s.seen = s.delivery
    /\ s.delivery < s.settled
    /\ s' = [s EXCEPT !.delivery = @ + 1]

Observe ==
    /\ Running /\ s.seen < s.delivery
    /\ s' = [s EXCEPT !.seen = @ + 1]

ParkApproval ==
    /\ Running /\ s.seen = s.delivery
    /\ s.review = "waiting" /\ s.frontier > s.started
    /\ s' = [s EXCEPT !.phase = "reaping"]

Park ==
    /\ Running /\ s.seen = s.delivery
    /\ s.frontier = s.started /\ s.started > s.delivery
    /\ s.settled = s.delivery
    /\ s' = [s EXCEPT !.phase = "reaping"]

Reap ==
    /\ Live /\ s.phase = "reaping"
    /\ s' = [s EXCEPT !.phase = "parked", !.workers = 0, !.seen = 0]

Crash ==
    /\ s.batch = 0 /\ s.phase # "down" /\ s.crashes > 0
    /\ s' = [s EXCEPT !.phase = "down", !.workers = 0, !.owners = 0,
              !.seen = 0, !.issued = s.frontier, !.crashes = @ - 1,
              !.review = IF @ = "none" THEN "none" ELSE "lost"]

Resume ==
    /\ Live /\ ~s.candidate
    /\ s.phase = "down" \/ (s.phase = "parked" /\ s.settled > s.delivery)
    /\ s.review # "lost"
    /\ s' = [s EXCEPT !.phase = "running", !.workers = @ + 1,
              !.owners = IF s.phase = "down" THEN @ + 1 ELSE @]

Stop(reason) ==
    /\ Live
    /\ s' = [s EXCEPT !.stop = reason, !.atStop = s.started]

Interrupted == s.review = "lost" /\ Stop("interrupted")
Reject == s.review = "waiting" /\ Stop("denied")

Candidate ==
    /\ Running /\ s.ack = Calls /\ s.seen = Calls
    /\ s' = [s EXCEPT !.candidate = TRUE, !.workers = 0, !.phase = "finished"]

Commit ==
    /\ s.candidate \/ s.stop # "none"
    /\ s.batch = 0
    /\ s' = [s EXCEPT !.phase = "done", !.workers = 0, !.owners = 0, !.batch = @ + 1,
              !.store = IF s.stop = "none" THEN @ + 1 ELSE @]

Progress == RequestApproval \/ ParkApproval \/ Interrupted \/ Issue \/ Checkpoint \/ Dispatch \/ JournalDelivery \/ Observe
            \/ Park \/ Reap \/ Resume \/ Candidate \/ Commit
Next == Allow \/ Reject \/ Progress \/ Complete \/ Crash \/ Stop("cancel") \/ Stop("deadline")
Spec == Init /\ [][Next]_s /\ WF_s(Progress)

CommittedFrontier == s.started <= s.frontier /\ s.frontier <= s.issued
AcknowledgedCause == s.started <= s.ack + 1 /\ s.ack <= s.delivery
RecordedDelivery == s.seen <= s.delivery /\ s.delivery <= s.settled /\ s.settled <= s.started
SingleWorker == s.workers \in 0..1
SingleController == s.owners \in 0..1 /\ s.workers <= s.owners
NoLateStart == s.stop = "none" \/ s.started = s.atStop
TerminalUnique == s.batch \in 0..1
StoreOnce == s.store = IF s.candidate /\ s.stop = "none" THEN s.batch ELSE 0
ParkPending == [][(s.phase = "running" /\ s'.phase = "reaping") => (s.started > s.settled \/ s.review = "waiting")]_s
ApprovalBeforeStart == [][s'.started > s.started => s.review \in {"none", "approved"}]_s
ApprovalLostOnCrash == [][(s'.phase = "down" /\ s.review # "none") => s'.review = "lost"]_s
NoApprovalReplay == [][s.review = "lost" => (s'.review = "lost" /\ s'.started = s.started)]_s
ApprovalProgress == (s.review = "approved" \/ s.review = "lost") ~> (s.review = "none" \/ s.batch = 1)
NoLateWorker == [][s.stop # "none" => s'.workers <= s.workers]_s
TerminalAbsorbs == [][s.batch = 1 => UNCHANGED s]_s
NoLostWake == (s.phase = "parked" /\ s.settled > s.delivery) ~> (s.phase = "running" \/ s.batch = 1)
EventualHandover == (s.stop # "none" \/ s.settled = Calls) ~> (s.batch = 1)

====
