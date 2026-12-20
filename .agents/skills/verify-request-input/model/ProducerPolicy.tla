---- MODULE ProducerPolicy ----
EXTENDS Naturals, Sequences
VARIABLES kind, phase, waiting, collected, notified, pending, adopted, stopAt
vars == <<kind, phase, waiting, collected, notified, pending, adopted, stopAt>>
Jobs == {"continue", "failure", "child", "monitorSuccess", "record"}
Quiet == {"notice", "progress", "record"}
Action == {"failure", "child", "assistance"}
Busy == {"active", "closing"}

Route ==
    IF kind \in Quiet THEN "passive"
    ELSE IF kind = "workflow" THEN "external"
    ELSE IF kind = "schedule" \/ phase \notin Busy THEN "followup"
    ELSE IF kind = "continue" THEN "inject" ELSE "steer"

Init == /\ kind \in Jobs \cup Quiet \cup Action \cup {"schedule", "workflow"}
        /\ phase \in Busy \cup {"idle", "recovered"}
        /\ waiting = (kind \in Jobs)
        /\ collected = FALSE /\ notified = FALSE /\ pending = <<>>
        /\ adopted = 0 /\ stopAt = <<>>

Timeout == /\ waiting /\ waiting' = FALSE
           /\ UNCHANGED <<kind, phase, collected, notified, pending, adopted, stopAt>>
Collect == /\ waiting /\ pending # <<>> /\ waiting' = FALSE
           /\ collected' = TRUE /\ pending' = <<>>
           /\ UNCHANGED <<kind, phase, notified, adopted, stopAt>>
Notify == /\ notified' = TRUE
          /\ pending' = IF notified THEN pending ELSE IF kind = "monitorSuccess" THEN <<>> ELSE Append(pending, Route)
          /\ UNCHANGED <<kind, phase, waiting, collected, adopted, stopAt>>
Adopt == /\ stopAt = <<>> /\ pending # <<>> /\ phase # "closing"
         /\ IF phase = "active" THEN Head(pending) \in {"inject", "steer", "passive"}
            ELSE Head(pending) = "followup"
         /\ adopted' = adopted + 1 /\ pending' = Tail(pending)
         /\ UNCHANGED <<kind, phase, waiting, collected, notified, stopAt>>
Stop == /\ stopAt = <<>> /\ stopAt' = <<adopted>>
        /\ UNCHANGED <<kind, phase, waiting, collected, notified, pending, adopted>>
Close == /\ phase = "active" /\ phase' = "closing"
         /\ UNCHANGED <<kind, waiting, collected, notified, pending, adopted, stopAt>>
Settle == /\ phase \in Busy /\ phase' \in {"idle", "recovered"}
          /\ pending' = IF pending \in {<<"inject">>, <<"steer">>}
                        THEN <<"followup">> ELSE pending
          /\ UNCHANGED <<kind, waiting, collected, notified, adopted, stopAt>>
Spec == Init /\ [][Timeout \/ Collect \/ Notify \/ Adopt \/ Stop \/ Close \/ Settle]_vars

Unique == Len(pending) + adopted + (IF collected THEN 1 ELSE 0) = (IF notified /\ kind # "monitorSuccess" THEN 1 ELSE 0)
Stopped == stopAt # <<>> => adopted = Head(stopAt)
Policy == pending # <<>> =>
    /\ (kind \in Quiet => Head(pending) = "passive")
    /\ (kind = "workflow" => Head(pending) = "external")
    /\ (kind = "schedule" => Head(pending) = "followup")
    /\ (kind = "continue" => Head(pending) = IF phase \in Busy THEN "inject" ELSE "followup")
    /\ (kind \in Action => Head(pending) = IF phase \in Busy THEN "steer" ELSE "followup")
====
