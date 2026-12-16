---- MODULE BashPromotion ----
VARIABLES stage, cancelled, finished, stopped, privateWinner, log
vars == <<stage, cancelled, finished, stopped, privateWinner, log>>
Private == stage \in {"waiting", "preview", "refused"}
Init == /\ stage = "waiting" /\ cancelled = FALSE /\ finished = FALSE
        /\ stopped = FALSE /\ privateWinner = FALSE /\ log = "original"

Budget == /\ stage = "waiting" /\ ~cancelled /\ ~finished
          /\ stage' = "preview"
          /\ UNCHANGED <<cancelled, finished, stopped, privateWinner, log>>

Cancel == /\ ~cancelled /\ cancelled' = TRUE
          /\ stopped' = (Private /\ ~finished)
          /\ UNCHANGED <<stage, finished, privateWinner, log>>

Exit == /\ ~finished /\ finished' = TRUE
        /\ privateWinner' = Private
        /\ UNCHANGED <<stage, cancelled, stopped, log>>

Release == /\ Private /\ finished /\ stage' = "foreground"
           /\ UNCHANGED <<cancelled, finished, stopped, privateWinner, log>>

GoalBusy == /\ stage = "preview" /\ stage' = "refused"
            /\ UNCHANGED <<cancelled, finished, stopped, privateWinner, log>>

Handoff == /\ stage = "preview"
           /\ ~finished /\ ~cancelled
           /\ stage' = "adopted" /\ log' = log
           /\ UNCHANGED <<cancelled, finished, stopped, privateWinner>>

Next == Budget \/ Cancel \/ Exit \/ Release \/ GoalBusy \/ Handoff
        \/ (finished /\ ~Private /\ UNCHANGED vars)

CompletionWins == privateWinner => stage # "adopted"
CancellationWins == stopped => stage # "adopted"
AttemptDetached == (stage = "adopted" /\ cancelled /\ ~finished) => ~stopped
SameLog == log = "original"
====
