---- MODULE ScheduledWorkflow ----
EXTENDS Naturals
VARIABLES receipts, starts, ack, schedule, claims, dispatches, phase, owned, deleted, currentPin,
          runtime, retry
vars == <<receipts, starts, ack, schedule, claims, dispatches, phase, owned, deleted, currentPin,
          runtime, retry>>

Init == /\ receipts = 0 /\ starts = 0 /\ ack = FALSE /\ schedule = TRUE /\ currentPin = TRUE
        /\ claims = 0 /\ dispatches = 0 /\ phase = "due" /\ owned = FALSE /\ deleted = FALSE
        /\ runtime = "active" /\ retry = "none"

Deliver ==
    /\ ~ack /\ receipts < 2
    /\ receipts' = receipts + 1
    /\ starts' = IF starts = 0 THEN 1 ELSE starts
    /\ phase' = IF phase = "due" THEN "accepted" ELSE phase
    /\ UNCHANGED <<ack, schedule, claims, dispatches, owned, deleted, currentPin, runtime, retry>>

Acknowledge ==
    /\ receipts > 0 /\ ~ack /\ ack' = TRUE
    /\ UNCHANGED <<receipts, starts, schedule, claims, dispatches, phase, owned, deleted, currentPin, runtime, retry>>

DeleteSchedule ==
    /\ ack /\ schedule /\ schedule' = FALSE
    /\ UNCHANGED <<receipts, starts, ack, claims, dispatches, phase, owned, deleted, currentPin, runtime, retry>>

Reserve ==
    /\ runtime = "active" /\ phase = "accepted" /\ retry # "future"
    /\ phase' = "reserved"
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, dispatches, owned, deleted, currentPin, runtime, retry>>

Defer ==
    /\ phase = "reserved" /\ retry = "none"
    /\ phase' = "waiting" /\ retry' = "future"
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, dispatches, owned, deleted, currentPin, runtime>>

Restart ==
    /\ phase = "waiting" /\ phase' = "accepted" /\ runtime' = "cold"
    /\ UNCHANGED retry
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, dispatches, owned, deleted, currentPin>>

ReachDeadline ==
    /\ retry = "future" /\ retry' = "due"
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, dispatches, phase, owned, deleted, currentPin, runtime>>

Claim ==
    /\ currentPin /\ phase = "reserved" /\ claims' = claims + 1
    /\ phase' = "claimed"
    /\ UNCHANGED <<receipts, starts, ack, schedule, dispatches, owned, deleted, currentPin, runtime, retry>>

Dispatch ==
    /\ dispatches' = dispatches + 1
    /\ phase = "claimed" /\ phase' = "running" /\ owned' = TRUE
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, deleted, currentPin, runtime, retry>>

LoseContact ==
    /\ phase \in {"claimed", "running"} /\ phase' = "lost" /\ runtime' = "cold"
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, dispatches, owned, deleted, currentPin, retry>>

Inspect ==
    /\ runtime = "cold" /\ runtime' = IF phase = "lost" THEN "Claimed" ELSE "Ready"
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, dispatches, phase, owned, deleted, currentPin, retry>>

Activate ==
    /\ runtime \in {"Ready", "Claimed"}
    /\ runtime' = "active"
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, dispatches, phase, owned, deleted, currentPin, retry>>

Recover ==
    /\ runtime = "active" /\ phase = "lost" /\ phase' = "unknown"
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, dispatches, owned, deleted, currentPin, runtime, retry>>

ConfirmPhysicalRelease ==
    /\ owned /\ owned' = FALSE
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, dispatches, phase, deleted, currentPin, runtime, retry>>

Settle ==
    /\ phase \in {"running", "unknown"} /\ ~owned
    /\ phase' = "settled"
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, dispatches, owned, deleted, currentPin, runtime, retry>>

DeleteTarget ==
    /\ phase = "settled" /\ ~deleted /\ deleted' = TRUE
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, dispatches, phase, owned, currentPin, runtime, retry>>

Drift ==
    /\ phase \in {"accepted", "reserved"} /\ currentPin /\ currentPin' = FALSE
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, dispatches, phase, owned, deleted, runtime, retry>>

Driver == Inspect \/ Activate
Executor == Reserve \/ Recover \/ Settle
Next == \/ Deliver \/ Acknowledge \/ DeleteSchedule \/ Claim \/ Dispatch \/ Drift
        \/ Defer \/ Restart \/ ReachDeadline \/ Driver \/ Executor
        \/ LoseContact \/ ConfirmPhysicalRelease \/ DeleteTarget
        \/ (deleted \/ ~currentPin \/ phase \in {"accepted", "unknown"}) /\ UNCHANGED vars
Spec == Init /\ [][Next]_vars /\ WF_vars(Driver) /\ WF_vars(Executor)

StableDelivery == receipts > 0 => starts = 1
SingleClaim == claims <= 1
NoReplay == dispatches <= 1
NoDispatchAfterLoss == [][(phase \in {"lost", "unknown"} => UNCHANGED dispatches)]_vars
ColdRecovery == (phase = "lost") ~> (phase = "unknown")
RecoverySettles == (phase = "unknown" /\ ~owned) ~> (phase = "settled")
RetrySurvivesRestart == [][(phase = "waiting" /\ phase' = "accepted" => UNCHANGED retry)]_vars
NoEarlyRetry == retry = "future" => phase \in {"waiting", "accepted"}
DueRetry == (phase = "accepted" /\ retry = "due") ~> (phase = "reserved")
ProofBeforeSettlement == phase = "settled" => ~owned
DeletionBlocked == deleted => phase = "settled" /\ ~owned
RevalidatePin == claims > 0 => currentPin
====
