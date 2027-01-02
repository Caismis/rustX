-------------------------- MODULE Dispatch --------------------------
\* A single free slot. Stop, input and cancellation may race with admission.
\* Fairness guarantees a decision, even idle, without assuming host completion.
EXTENDS Naturals
VARIABLES hold, received, pending, job, stamp, count
facts == <<hold, received, pending, job>>
vars == <<hold, received, pending, job, stamp, count>>
stop == hold # "open"
queued == received > 0
Init ==
    /\ hold = "open" /\ received = 0
    /\ pending \in {"vacant","detached","runnable"}
    /\ job \in {"none","ready","claimed"}
    /\ stamp = <<>> /\ count = 0

Choose ==
    IF job = "claimed" THEN "schedule"
    ELSE IF pending = "aborted" THEN "cleanup"
    ELSE IF stop THEN IF pending = "vacant" THEN "idle" ELSE "cleanup"
    ELSE IF pending # "vacant" THEN "run"
    ELSE IF queued THEN "inbox"
    ELSE IF job = "ready" THEN "schedule" ELSE "goal"

Stop == hold # "user" /\ hold' = "user" /\ UNCHANGED <<received,pending,job,stamp,count>>
Release == IF hold = "preparation" THEN "open" ELSE hold
Arrive == received < 2 /\ received' = received+1 /\ hold' = Release
          /\ UNCHANGED <<pending,job,stamp,count>>
Human == received < 2 /\ received' = received+1 /\ hold' = "open"
         /\ UNCHANGED <<pending,job,stamp,count>>
Direct(human) == pending = "vacant" /\ job # "claimed" /\ (human \/ hold # "user")
SameOwner == [][Arrive => (Direct(FALSE) <=> Choose' = "inbox")]_vars
HumanOwner == [][Human => (Direct(TRUE) <=> Choose' = "inbox")]_vars
Edit == queued /\ hold' = Release /\ UNCHANGED <<received,pending,job,stamp,count>>
\* The failed preparation selected input 1. Input 2, if present, is newer.
Reject == queued /\ pending = "vacant"
          /\ hold' = (IF received = 1 /\ ~stop THEN "preparation" ELSE hold)
          /\ UNCHANGED <<received,pending,job,stamp,count>>
Abort == pending = "runnable" /\ pending' = "aborted"
         /\ UNCHANGED <<hold,received,job,stamp,count>>
Admit ==
    /\ count = 0 /\ count' = count+1
    /\ stamp' = <<facts, Choose>> /\ UNCHANGED facts
Next == Stop \/ Arrive \/ Edit \/ Human \/ Reject \/ Abort \/ Admit
Spec == Init /\ [][Next]_vars /\ WF_vars(Admit)
Once == count <= 1
Rejected == [][Reject /\ ~stop /\ received = 1 => hold' = "preparation"]_vars
Newer == [][Reject /\ ~stop /\ received > 1 => hold' = "open"]_vars
Retry == [][hold = "preparation" /\ (Edit \/ Arrive) => hold' = "open"]_vars
Explicit == [][hold = "user" /\ (Edit \/ Arrive \/ Reject) => hold' = "user"]_vars
Stable == [][count = 1 => stamp' = stamp]_vars
Progress == <>(count = 1)
Snapshot == [][Admit => stamp'[1] = facts]_vars
Stopped == [][stop /\ Admit => stamp'[2] =
              (IF job = "claimed" THEN "schedule" ELSE IF pending # "vacant" THEN "cleanup" ELSE "idle")]_vars
OnlyCleanup == [][Admit => (stamp'[2] = "cleanup" <=>
                  (job # "claimed" /\ pending # "vacant" /\ (stop \/ pending = "aborted")))]_vars
Owner == [][job = "claimed" /\ Admit => stamp'[2] = "schedule"]_vars
Aborted == [][pending = "aborted" /\ job # "claimed" /\ Admit => stamp'[2] = "cleanup"]_vars
Live == ~stop /\ job # "claimed" /\ pending # "aborted"
Detached == [][Live /\ pending = "detached" /\ Admit =>
               stamp'[2] = "run"]_vars
Priority == [][Live /\ Admit =>
               stamp'[2] = (IF pending \in {"detached","runnable"} THEN "run"
                            ELSE IF queued THEN "inbox"
                            ELSE IF job = "ready" THEN "schedule" ELSE "goal")]_vars
=======================================================================
