--------------------------- MODULE Recovery ---------------------------
EXTENDS Naturals
\* eligible requires the matching live attempt, a retryable request, and no stop or tool blocker.
\* recorded is an admitted read intent. current checks the invocation and current read-only classification.
VARIABLES eligible, phase, cuts, attempt, deferred, recorded, current, allowed, done, now, reads
facts == <<phase, cuts, attempt, deferred, recorded, current, allowed, done, now>>
vars == <<facts, reads, eligible>>
Init ==
    /\ eligible \in BOOLEAN
    /\ phase \in {"model", "tool", "waiting", "idle"}
    /\ cuts = 0 /\ attempt = 1 /\ now = 0 /\ reads = FALSE
    /\ deferred \in BOOLEAN /\ recorded \in BOOLEAN /\ current \in BOOLEAN
    /\ allowed \in BOOLEAN /\ done \in BOOLEAN
Observe == /\ reads' = ~reads /\ UNCHANGED facts
Clock == /\ now < 2 /\ now' = now+1
         /\ UNCHANGED <<phase,cuts,attempt,deferred,recorded,current,allowed,done,reads>>
ToolCrash ==
    /\ phase \in {"tool","replay"}
    /\ cuts' = cuts+1
    /\ phase' = IF done THEN "reuse"
                ELSE IF cuts' >= 2 THEN "stop" ELSE "recover"
    /\ UNCHANGED <<attempt,deferred,recorded,current,allowed,done,now,reads>>
Tool ==
    /\ phase = "recover"
    /\ phase' = IF recorded /\ current /\ allowed THEN "replay" ELSE "interrupt"
    /\ UNCHANGED <<cuts,attempt,deferred,recorded,current,allowed,done,now,reads>>
ModelCrash ==
    /\ phase = "model"
    /\ phase' = IF eligible /\ attempt <= 1 THEN "sleep"
                ELSE IF deferred THEN "cancel" ELSE "interrupt"
    /\ UNCHANGED <<cuts,attempt,deferred,recorded,current,allowed,done,now,reads>>
Wake ==
    /\ phase = "sleep" /\ now >= 1
    /\ phase' = IF deferred THEN "poll" ELSE "request"
    /\ UNCHANGED <<cuts,attempt,deferred,recorded,current,allowed,done,now,reads>>
Lost ==
    /\ phase \in {"poll","request"} /\ cuts' = cuts+1
    /\ phase' = IF cuts' < 2 THEN "sleep" ELSE IF deferred THEN "cancel" ELSE "stop"
    /\ UNCHANGED <<attempt,deferred,recorded,current,allowed,done,now,reads>>
Progress ==
    /\ phase \in {"poll","request","replay"}
    /\ phase' = IF phase = "replay" THEN "tool" ELSE "model"
    /\ cuts' = 0
    /\ attempt' = IF phase = "replay" THEN attempt ELSE attempt+1
    /\ UNCHANGED <<deferred,recorded,current,allowed,done,now,reads>>
Next == (Observe \/ Clock \/ ToolCrash \/ Tool \/ ModelCrash \/ Wake \/ Lost \/ Progress) /\ UNCHANGED eligible
Authorized == phase \in {"sleep","request","poll"} => eligible /\ attempt <= 1
ReplaySafe == phase = "replay" => recorded /\ current /\ allowed /\ ~done
Reuse == phase = "recover" => ~done
Deadline == phase \in {"poll","request"} => now >= 1 /\ (deferred <=> phase = "poll")
Bound == cuts <= 2 /\ attempt <= 2 /\ (cuts = 2 => phase \in {"stop","reuse","cancel"})
NewAttempt == [][(phase \in {"poll","request"} /\ phase' = "model") =>
                     attempt' = attempt+1 /\ cuts' = 0]_vars
Cancellation == [][(deferred /\ phase \in {"model","poll"} /\ phase' \in {"stop","interrupt","cancel"}) =>
                       phase' = "cancel"]_vars
Passive == [][(reads' # reads) => UNCHANGED facts]_vars
=======================================================================
