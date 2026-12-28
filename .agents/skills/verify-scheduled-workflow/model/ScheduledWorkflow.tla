---- MODULE ScheduledWorkflow ----
EXTENDS Naturals
VARIABLES receipts, starts, ack, schedule, claims, dispatches, phase, owned, deleted, currentPin
vars == <<receipts, starts, ack, schedule, claims, dispatches, phase, owned, deleted, currentPin>>

Init == /\ receipts = 0 /\ starts = 0 /\ ack = FALSE /\ schedule = TRUE /\ currentPin = TRUE
        /\ claims = 0 /\ dispatches = 0 /\ phase = "due" /\ owned = FALSE /\ deleted = FALSE

Deliver ==
    /\ ~ack /\ receipts < 2
    /\ receipts' = receipts + 1
    /\ starts' = IF starts = 0 THEN 1 ELSE starts
    /\ phase' = IF phase = "due" THEN "accepted" ELSE phase
    /\ UNCHANGED <<ack, schedule, claims, dispatches, owned, deleted, currentPin>>

Acknowledge ==
    /\ receipts > 0 /\ ~ack /\ ack' = TRUE
    /\ UNCHANGED <<receipts, starts, schedule, claims, dispatches, phase, owned, deleted, currentPin>>

DeleteSchedule ==
    /\ ack /\ schedule /\ schedule' = FALSE
    /\ UNCHANGED <<receipts, starts, ack, claims, dispatches, phase, owned, deleted, currentPin>>

Claim ==
    /\ currentPin /\ phase = "accepted" /\ claims' = claims + 1
    /\ phase' = "claimed"
    /\ UNCHANGED <<receipts, starts, ack, schedule, dispatches, owned, deleted, currentPin>>

Dispatch ==
    /\ dispatches' = dispatches + 1
    /\ phase = "claimed" /\ phase' = "running" /\ owned' = TRUE
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, deleted, currentPin>>

LoseContact ==
    /\ phase \in {"claimed", "running"} /\ phase' = "unknown"
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, dispatches, owned, deleted, currentPin>>

ConfirmPhysicalRelease ==
    /\ owned /\ owned' = FALSE
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, dispatches, phase, deleted, currentPin>>

Settle ==
    /\ phase \in {"running", "unknown"} /\ ~owned
    /\ phase' = "settled"
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, dispatches, owned, deleted, currentPin>>

DeleteTarget ==
    /\ phase = "settled" /\ ~deleted /\ deleted' = TRUE
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, dispatches, phase, owned, currentPin>>

Drift ==
    /\ phase \in {"accepted"} /\ currentPin /\ currentPin' = FALSE
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, dispatches, phase, owned, deleted>>

Next == \/ Deliver \/ Acknowledge \/ DeleteSchedule \/ Claim \/ Dispatch \/ Drift
        \/ LoseContact \/ ConfirmPhysicalRelease \/ Settle \/ DeleteTarget
        \/ (deleted \/ ~currentPin) /\ UNCHANGED vars

StableDelivery == receipts > 0 => starts = 1
SingleClaim == claims <= 1
NoReplay == dispatches <= 1
NoDispatchAfterLoss == [][(phase = "unknown" => UNCHANGED dispatches)]_vars
ProofBeforeSettlement == phase = "settled" => ~owned
DeletionBlocked == deleted => phase = "settled" /\ ~owned
RevalidatePin == claims > 0 => currentPin
====
