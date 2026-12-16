---- MODULE BackgroundJob ----
EXTENDS Naturals
VARIABLES phase, attemptCancel, draining, blocked, intent, evidence, candidate, inbound
vars == <<phase, attemptCancel, draining, blocked, intent, evidence, candidate, inbound>>

Init == /\ phase = "prepared"
        /\ attemptCancel = FALSE /\ draining = FALSE /\ blocked = FALSE
        /\ intent = FALSE /\ evidence = "none" /\ candidate = "none" /\ inbound = 0

Fence == /\ ~attemptCancel \/ ~draining
         /\ (\/ /\ ~attemptCancel /\ attemptCancel' = TRUE /\ UNCHANGED draining
             \/ /\ ~draining /\ draining' = TRUE /\ UNCHANGED attemptCancel)
         /\ blocked' = (blocked \/ phase = "prepared")
         /\ UNCHANGED <<phase, intent, evidence, candidate, inbound>>

Commit == /\ phase = "prepared"
          /\ phase' = IF attemptCancel \/ draining THEN "rollback" ELSE "running"
          /\ UNCHANGED <<attemptCancel, draining, blocked, intent, evidence, candidate, inbound>>

CancelJob == /\ phase = "running" /\ ~intent /\ intent' = TRUE
             /\ UNCHANGED <<phase, attemptCancel, draining, blocked, evidence, candidate, inbound>>

Finish == /\ phase = "running"
          /\ evidence' \in {"success", "cancelled", "unproven"}
          /\ candidate' = evidence'
          /\ phase' = IF evidence' = "unproven" THEN "held" ELSE "publishing"
          /\ UNCHANGED <<attemptCancel, draining, blocked, intent, inbound>>

Fail == /\ phase \in {"publishing", "retry"}
        /\ phase' = IF phase = "publishing" THEN "retry" ELSE "abandoned"
        /\ UNCHANGED <<attemptCancel, draining, blocked, intent, evidence, candidate, inbound>>

Publish == /\ phase \in {"publishing", "retry"}
           /\ phase' = "terminal" /\ inbound' = inbound + 1
           /\ UNCHANGED <<attemptCancel, draining, blocked, intent, evidence, candidate>>

Next == Fence \/ Commit \/ CancelJob \/ Finish \/ Fail \/ Publish
        \/ (phase \in {"rollback","terminal","held","abandoned"} /\ UNCHANGED vars)

CommitFence == blocked => phase \in {"prepared","rollback"}
ExecutorVerdict == candidate = evidence
RetainCustody == evidence = "unproven" => phase = "held"
DurableReceipt == inbound = (IF phase = "terminal" THEN 1 ELSE 0)
====
