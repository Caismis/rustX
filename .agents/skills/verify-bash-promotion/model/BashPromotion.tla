---- MODULE BashPromotion ----
VARIABLES entry, eligible, stage, cancelled, finished, stopped, privateWinner, log
vars == <<entry, eligible, stage, cancelled, finished, stopped, privateWinner, log>>
Private == stage \in {"waiting", "preview", "refused"}
Init == /\ entry \in {"direct", "script", "foreground", "fixed"} /\ eligible = TRUE
        /\ stage = "waiting" /\ cancelled = FALSE /\ finished = FALSE
        /\ stopped = FALSE /\ privateWinner = FALSE /\ log = "original"

Budget == /\ stage = "waiting" /\ ~cancelled /\ ~finished
          /\ stage' = "preview"
          /\ UNCHANGED <<entry, eligible, cancelled, finished, stopped, privateWinner, log>>

Cancel == /\ ~cancelled /\ cancelled' = TRUE
          /\ stopped' = (Private /\ ~finished)
          /\ UNCHANGED <<entry, eligible, stage, finished, privateWinner, log>>

Exit == /\ ~finished /\ finished' = TRUE
        /\ privateWinner' = Private
        /\ UNCHANGED <<entry, eligible, stage, cancelled, stopped, log>>

Release == /\ Private /\ finished /\ stage' = "foreground"
           /\ UNCHANGED <<entry, eligible, cancelled, finished, stopped, privateWinner, log>>

GoalBusy == /\ stage = "preview" /\ stage' = "refused"
            /\ UNCHANGED <<entry, eligible, cancelled, finished, stopped, privateWinner, log>>

Revoke == /\ Private /\ eligible /\ eligible' = FALSE
          /\ UNCHANGED <<entry, stage, cancelled, finished, stopped, privateWinner, log>>

Handoff == /\ stage = "preview"
           /\ entry = "direct" /\ eligible
           /\ ~finished /\ ~cancelled
           /\ stage' = "adopted" /\ log' = log
           /\ UNCHANGED <<entry, eligible, cancelled, finished, stopped, privateWinner>>

Next == Revoke \/ Budget \/ Cancel \/ Exit \/ Release \/ GoalBusy \/ Handoff
        \/ (finished /\ ~Private /\ UNCHANGED vars)

CompletionWins == privateWinner => stage # "adopted"
CancellationWins == stopped => stage # "adopted"
AttemptDetached == (stage = "adopted" /\ cancelled /\ ~finished) => ~stopped
DirectOnly == stage = "adopted" => entry = "direct"
LiveGrant == stage = "adopted" => eligible
SameLog == log = "original"
====
