---- MODULE ExecutionOwnership ----
VARIABLES activation, foreground, job, authority, parent, late, background
vars == <<activation, foreground, job, authority, parent, late, background>>
Init == /\ background \in BOOLEAN
        /\ activation = "workflow" /\ foreground = TRUE
        /\ job = "none" /\ authority = "none" /\ parent = "open" /\ late = FALSE

Dispatch == /\ background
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

Next == (UNCHANGED background /\ (Dispatch \/ Shutdown \/ Activate \/ Control \/ Drain \/ Join \/ Quiesce))
        \/ (parent = "quiet" /\ UNCHANGED vars)

PrivateShell == ~background => job = "none"
ForegroundReleased == activation = "idle" => ~foreground
ShutdownKeepsJob == [][((activation # "idle" /\ activation' = "idle") => UNCHANGED job)]_vars
Custody == job \in {"stopping", "settled"} => authority # "none"
SiblingIsolation == authority # "sibling"
AdmissionClosed == ~late
ParentJoined == parent = "quiet" => job \in {"none","settled"}
====
