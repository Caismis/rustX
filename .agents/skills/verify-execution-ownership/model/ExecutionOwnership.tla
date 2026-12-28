---- MODULE ExecutionOwnership ----
EXTENDS Naturals
VARIABLES calls, expired, activation, foreground, job, authority, parent, late, background
vars == <<calls, expired, activation, foreground, job, authority, parent, late, background>>
Init == /\ calls = 98 /\ expired = FALSE
        /\ background \in BOOLEAN
        /\ activation = "workflow" /\ foreground = TRUE
        /\ job = "none" /\ authority = "none" /\ parent = "open" /\ late = FALSE

Dispatch == /\ background
            /\ calls = 99 /\ ~expired
            /\ activation = "workflow" /\ job = "none"
            /\ parent = "open" /\ job' = "live"
            /\ late' = (parent # "open")
            /\ UNCHANGED <<activation, foreground, authority, parent>>

Shutdown == /\ activation # "idle" /\ activation' = "idle"
            /\ foreground' = FALSE /\ job' = job
            /\ UNCHANGED <<authority, parent, late>>

Activate == /\ parent = "open" /\ activation = "idle"
            /\ activation' \in {"workflow", "sibling"} /\ foreground' = TRUE
            /\ UNCHANGED <<job, authority, parent, late>>

Control == /\ job = "live"
           /\ \E caller \in {"root", activation} :
                 /\ caller \in {"root", "workflow"}
                 /\ authority' = caller
           /\ job' = "stopping"
           /\ UNCHANGED <<activation, foreground, parent, late>>

Drain == /\ parent = "open" /\ parent' = "draining"
         /\ job' = IF job = "live" THEN "stopping" ELSE job
         /\ authority' = IF job = "live" THEN "parent" ELSE authority
         /\ UNCHANGED <<activation, foreground, late>>

Join == /\ job = "stopping" /\ job' = "settled"
        /\ UNCHANGED <<activation, foreground, authority, parent, late>>

Quiesce == /\ parent = "draining" /\ activation = "idle"
           /\ job \in {"none", "settled"} /\ parent' = "quiet"
           /\ UNCHANGED <<activation, foreground, job, authority, late>>

\* Project the last two logical decisions. The earlier of the native
\* and ancestor deadlines fires Expire. Transport retries keep their charge.
Decide == /\ activation # "idle" /\ parent = "open"
          /\ ~expired /\ calls < 100 /\ calls' = calls + 1
          /\ UNCHANGED expired

Retry == /\ activation # "idle" /\ ~expired /\ calls > 98
         /\ UNCHANGED <<calls, expired>>

Expire == /\ ~expired /\ expired' = TRUE /\ UNCHANGED calls

Next == (UNCHANGED background /\ (
          (Activate /\ calls' = 98 /\ expired' = FALSE)
          \/ ((Dispatch \/ Shutdown \/ Control \/ Drain \/ Join \/ Quiesce)
              /\ UNCHANGED <<calls, expired>>)
          \/ ((Decide \/ Retry \/ Expire)
              /\ UNCHANGED <<activation, foreground, job, authority, parent, late>>)))
        \/ (parent = "quiet" /\ UNCHANGED vars)

PrivateShell == ~background => job = "none"
ForegroundReleased == activation = "idle" => ~foreground
ShutdownKeepsJob == [][((activation # "idle" /\ activation' = "idle") => UNCHANGED job)]_vars
Custody == job \in {"stopping", "settled"} => authority # "none"
SiblingIsolation == authority # "sibling"
AdmissionClosed == ~late
ParentJoined == parent = "quiet" => job \in {"none","settled"}
CallLimit == calls <= 100
ReportOnly == [][(calls = 100 /\ job = "none" => job' # "live")]_vars
DeadlineStopsWork == [][(expired /\ activation # "idle" =>
                        (UNCHANGED calls /\ (job = "none" => job' # "live")))]_vars
====
