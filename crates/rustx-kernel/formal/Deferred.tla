------------------------- MODULE Deferred -------------------------
EXTENDS Naturals
\* Start after the first durable handle. A due bit abstracts each clock.
VARIABLES phase, handle, latest, claims, attempt, due, target
vars == <<phase,handle,latest,claims,attempt,due,target>>
job == <<handle,latest,attempt>>
Init ==
    /\ phase = "parked" /\ handle = 7 /\ latest = 7 /\ claims = 0
    /\ attempt = 1 /\ due = FALSE /\ target = 0
Tick ==
    /\ ~due /\ due' = TRUE
    /\ UNCHANGED <<phase,job,claims,target>>
ClockBack ==
    /\ phase \in {"parked","retry","claimed"} /\ due /\ due' = FALSE
    /\ UNCHANGED <<phase,job,claims,target>>
Fetch ==
    /\ phase = "parked" /\ due /\ phase' = "fetch"
    /\ target' = handle /\ UNCHANGED <<job,claims,due>>
Defer ==
    /\ phase = "fetch" /\ phase' = "parked" /\ due' = FALSE
    /\ latest' \in {7,8} /\ handle' = latest'
    /\ UNCHANGED <<attempt,claims,target>>
Crash ==
    /\ phase = "fetch" /\ phase' = "retry" /\ due' = FALSE
    /\ claims' = IF attempt > 1 THEN 1 ELSE 0
    /\ UNCHANGED <<job,target>>
Claim ==
    /\ phase = "retry" /\ attempt <= 1 /\ due /\ claims < 5
    /\ phase' = "claimed" /\ claims' = claims+1
    /\ UNCHANGED <<job,due,target>>
Lost ==
    /\ phase = "claimed" /\ phase' = "retry"
    /\ UNCHANGED <<job,claims,due,target>>
Restart ==
    /\ due /\ (phase = "claimed" \/ (phase = "retry" /\ attempt <= 1 /\ claims < 5))
    /\ phase' = "fetch" /\ attempt' = attempt+1 /\ claims' = 0
    /\ target' = handle /\ UNCHANGED <<handle,latest,due>>
Cleanup ==
    /\ phase = "retry" /\ (attempt > 1 \/ claims >= 5) /\ claims < 6
    /\ phase' = "cancel" /\ claims' = claims+1 /\ target' = handle
    /\ UNCHANGED <<job,due>>
Cut ==
    /\ phase = "cancel" /\ phase' = IF claims < 6 THEN "retry" ELSE "interrupted"
    /\ UNCHANGED <<job,claims,due,target>>
Stop ==
    /\ phase \in {"parked","retry","claimed","fetch"} /\ phase' = "stopped"
    /\ claims' = IF phase \in {"parked","fetch"} THEN 1 ELSE claims
    /\ UNCHANGED <<job,due,target>>
StopRecovery ==
    /\ phase = "stopped" /\ claims < 6
    /\ phase' = "cleanup" /\ claims' = claims+1 /\ target' = handle
    /\ UNCHANGED <<job,due>>
Finish ==
    /\ phase = "cleanup"
    /\ phase' \in (IF claims < 6 THEN {"stopped","interrupted"} ELSE {"interrupted"})
    /\ UNCHANGED <<job,due,claims,target>>
Next == ClockBack \/ Stop \/ StopRecovery \/ Finish
        \/ Tick \/ Fetch \/ Defer \/ Crash \/ Claim \/ Lost \/ Restart \/ Cleanup \/ Cut
        \/ (phase = "interrupted" /\ UNCHANGED vars)
Spec == Init /\ [][Next]_vars
\* Zero denotes a fresh submission, never a provider handle.
Current == handle = latest /\ (phase \in {"fetch","cancel","cleanup"} => target = latest)
Bound == claims <= 6 /\ (phase = "claimed" => claims <= 5) /\ attempt <= 2
Preserve == [][(phase' = "parked" \/ Lost) =>
    claims' = claims /\ attempt' = attempt /\ (Lost => due' = due)]_vars
Charge == [][(phase = "fetch" /\ phase' = "retry") =>
    claims' = IF attempt > 1 THEN 1 ELSE 0]_vars
FinalCut == [][phase = "cancel" /\ phase' # phase =>
    phase' = IF claims = 6 THEN "interrupted" ELSE "retry"]_vars
Terminal == [][phase = "interrupted" => phase' = phase]_vars
NoRestart == [][(phase \in {"stopped","cleanup"}) =>
    phase' \in {"stopped","cleanup","interrupted"} /\ job' = job]_vars
Ready == [][phase' = "fetch" /\ phase # "fetch" => due]_vars
=================================================================
