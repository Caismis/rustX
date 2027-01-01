------------------------- MODULE Claims -------------------------
EXTENDS Naturals
VARIABLES phase, claims, attempt, handle, now, due, owner, settled, receipt, forks
job == <<phase,claims,attempt,handle,due>>
metadata == <<owner,settled,receipt,forks>>
vars == <<job,now,metadata>>
Init ==
    /\ phase = "request" /\ claims = 0 /\ attempt = 1 /\ handle = 7
    /\ now = 0 /\ due = 0 /\ owner = 1 /\ settled = 0
    /\ receipt = 0 /\ forks = 0
Tick == /\ now < 3 /\ now' = now+1 /\ UNCHANGED <<job,metadata>>
Crash ==
    /\ phase \in {"request","claimed"}
    /\ phase' = IF attempt > 1 THEN "cancel" ELSE "sleep"
    /\ due' = IF phase = "request" THEN now+2 ELSE due
    /\ claims' = IF phase = "request" THEN 0 ELSE claims
    /\ UNCHANGED <<attempt,handle,metadata,now>>
Claim ==
    /\ phase = "sleep" /\ due <= now
    /\ phase' = IF claims >= 5 THEN "cancel" ELSE "claimed"
    /\ claims' = IF claims >= 5 THEN claims ELSE claims+1
    /\ UNCHANGED <<due,attempt,handle,metadata,now>>
Timer ==
    /\ phase = "sleep" /\ due <= now /\ claims < 5
    /\ phase' = "request" /\ attempt' = attempt+1 /\ claims' = 0
    /\ UNCHANGED <<due,handle,metadata,now>>
Poll ==
    /\ phase = "claimed" /\ phase' = "request"
    /\ attempt' = attempt+1 /\ claims' = 0 /\ handle' = handle
    /\ UNCHANGED <<metadata,due,now>>
Transfer ==
    /\ owner = 1 /\ settled = 0 /\ owner' = 2
    /\ UNCHANGED <<job,now,settled,receipt,forks>>
Settle ==
    /\ settled = 0
    /\ \E caller \in {1,2}: caller = owner /\ settled' = caller
    /\ UNCHANGED <<job,owner,now,receipt,forks>>
Fork ==
    /\ receipt = 0 /\ receipt' \in {1,2} /\ forks' = forks+1
    /\ UNCHANGED <<job,now,owner,settled>>
Next == Tick \/ Crash \/ Claim \/ Timer \/ Poll \/ Transfer \/ Settle \/ Fork \/ UNCHANGED vars
Spec == Init /\ [][Next]_vars /\ WF_vars(Claim) /\ WF_vars(Poll)
DueProgress == (phase = "sleep" /\ due <= now) ~>
               (phase = "request" \/ (phase = "cancel" /\ claims = 5))
TimerReady == [][Timer => now >= due /\ claims < 5 /\ claims' = 0 /\ attempt' = attempt+1]_vars
Fenced == settled = 0 \/ settled = owner
Single == forks <= 1
SameHandle == handle = 7
NotEarly == phase = "claimed" => now >= due
Limited == attempt <= 2 /\ claims <= 5 /\ (phase = "request" => claims = 0)
Reservation == [][Claim => (phase' = "claimed" <=> claims < 5)]_vars
StableDue == [][(phase = "claimed" /\ phase' = "sleep") => due' = due /\ claims' = claims]_vars
=================================================================
