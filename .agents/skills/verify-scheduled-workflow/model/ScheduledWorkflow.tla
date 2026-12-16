---- MODULE ScheduledWorkflow ----
EXTENDS Naturals
VARIABLES receipts, starts, ack, schedule, claims, phase, owned, deleted
vars == <<receipts, starts, ack, schedule, claims, phase, owned, deleted>>

Init == /\ receipts = 0 /\ starts = 0 /\ ack = FALSE /\ schedule = TRUE
        /\ claims = 0 /\ phase = "due" /\ owned = FALSE /\ deleted = FALSE

Deliver ==
    /\ ~ack /\ receipts < 2
    /\ receipts' = receipts + 1
    /\ starts' = IF starts = 0 THEN 1 ELSE starts
    /\ phase' = IF phase = "due" THEN "accepted" ELSE phase
    /\ UNCHANGED <<ack, schedule, claims, owned, deleted>>

Acknowledge ==
    /\ receipts > 0 /\ ~ack /\ ack' = TRUE
    /\ UNCHANGED <<receipts, starts, schedule, claims, phase, owned, deleted>>

DeleteSchedule ==
    /\ ack /\ schedule /\ schedule' = FALSE
    /\ UNCHANGED <<receipts, starts, ack, claims, phase, owned, deleted>>

Claim ==
    /\ phase = "accepted" /\ claims' = claims + 1
    /\ phase' = "claimed"
    /\ UNCHANGED <<receipts, starts, ack, schedule, owned, deleted>>

Dispatch ==
    /\ phase = "claimed" /\ phase' = "running" /\ owned' = TRUE
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, deleted>>

LoseContact ==
    /\ phase \in {"claimed", "running"} /\ phase' = "unknown"
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, owned, deleted>>

ConfirmPhysicalRelease ==
    /\ owned /\ owned' = FALSE
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, phase, deleted>>

Settle ==
    /\ phase \in {"running", "unknown"} /\ ~owned
    /\ phase' = "settled"
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, owned, deleted>>

DeleteTarget ==
    /\ phase = "settled" /\ ~deleted /\ deleted' = TRUE
    /\ UNCHANGED <<receipts, starts, ack, schedule, claims, phase, owned>>

Next == \/ Deliver \/ Acknowledge \/ DeleteSchedule \/ Claim \/ Dispatch
        \/ LoseContact \/ ConfirmPhysicalRelease \/ Settle \/ DeleteTarget
        \/ deleted /\ UNCHANGED vars

StableDelivery == receipts > 0 => starts = 1
NoReplay == claims <= 1
ProofBeforeSettlement == phase = "settled" => ~owned
DeletionBlocked == deleted => phase = "settled" /\ ~owned
====
