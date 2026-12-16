---- MODULE ScheduledWorkflow ----
EXTENDS Naturals
VARIABLES receipts, starts, ack, schedule, claims, dispatches, phase, owned, deleted
vars == <<receipts, starts, ack, schedule, claims, dispatches, phase, owned, deleted>>

Init == /\ receipts = 0 /\ starts = 0 /\ ack = FALSE /\ schedule = TRUE
        /\ claims = 0 /\ dispatches = 0 /\ phase = "due" /\ owned = FALSE /\ deleted = FALSE

Deliver ==
    /\ ~ack /\ receipts < 2
    /\ receipts' = receipts + 1
    /\ starts' = IF starts = 0 THEN 1 ELSE starts
    /\ phase' = IF phase = "due" THEN "accepted" ELSE phase
    /\ UNCHANGED <<ack, schedule, claims, dispatches, owned, deleted>>

Acknowledge ==
    /\ receipts > 0 /\ ~ack /\ ack' = TRUE
    /\ UNCHANGED <<receipts, starts, schedule, claims, dispatches, phase, owned, deleted>>

DeleteSchedule ==
    /\ ack /\ schedule /\ schedule' = FALSE
    /\ UNCHANGED <<receipts, starts, ack, claims, dispatches, phase, owned, deleted>>

Claim ==
    /\ phase = "accepted" /\ claims' = claims + 1
    /\ phase' = "claimed"
    /\ UNCHANGED <<receipts, starts, ack, schedule, dispatches, owned, deleted>>

Dispatch ==
    /\ dispatches' = dispatches + 1
    /\ phase = "claimed" /\ phase' = "running" /\ owned' = TRUE
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, deleted>>

LoseContact ==
    /\ phase \in {"claimed", "running"} /\ phase' = "unknown"
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, dispatches, owned, deleted>>

ConfirmPhysicalRelease ==
    /\ owned /\ owned' = FALSE
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, dispatches, phase, deleted>>

Settle ==
    /\ phase \in {"running", "unknown"} /\ ~owned
    /\ phase' = "settled"
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, dispatches, owned, deleted>>

DeleteTarget ==
    /\ phase = "settled" /\ ~deleted /\ deleted' = TRUE
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, dispatches, phase, owned>>

Next == \/ Deliver \/ Acknowledge \/ DeleteSchedule \/ Claim \/ Dispatch
        \/ LoseContact \/ ConfirmPhysicalRelease \/ Settle \/ DeleteTarget
        \/ deleted /\ UNCHANGED vars

StableDelivery == receipts > 0 => starts = 1
SingleClaim == claims <= 1
NoReplay == dispatches <= 1
NoDispatchAfterLoss == [][(phase = "unknown" => UNCHANGED dispatches)]_vars
ProofBeforeSettlement == phase = "settled" => ~owned
DeletionBlocked == deleted => phase = "settled" /\ ~owned
====
