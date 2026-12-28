---- MODULE RecoveryComposition ----
EXTENDS Naturals
VARIABLE s
Init == s = [generation |-> 1, offline |-> FALSE, terminal |-> FALSE,
             proof |-> {}, released |-> {}, snapshot |-> 0, durable |-> FALSE,
             charged |-> 0, expired |-> FALSE,
             waiting |-> TRUE, inline |-> 0, notices |-> 0, cleaned |-> FALSE]

Crash ==
  /\ ~s.offline
  /\ s' = [s EXCEPT !.offline = TRUE]

\* Complete and orphan recovery commit one inbound and, when still
\* attached, its collection receipt. An already committed result is stable.
Settle ==
  [s EXCEPT !.offline = FALSE, !.terminal = TRUE,
            !.inline = IF ~s.terminal /\ s.waiting THEN @ + 1 ELSE @,
            !.notices = IF ~s.terminal /\ ~s.waiting THEN @ + 1 ELSE @]

Detach ==
  /\ ~s.terminal /\ s.waiting
  /\ s' = [s EXCEPT !.waiting = FALSE]

Complete ==
  /\ ~s.terminal
  /\ s' = Settle

Reopen ==
  /\ s.offline
  /\ s' = Settle

Prove ==
  /\ s.terminal /\ s.generation \notin s.proof
  /\ s' = [s EXCEPT !.proof = @ \cup {s.generation}]

Publish ==
  /\ s.terminal /\ s.generation \in s.proof
  /\ s.generation \notin s.released
  /\ s' = [s EXCEPT !.released = @ \cup {s.generation}]

Resume ==
  /\ s.snapshot = 0 /\ s.generation = 1 /\ 1 \in s.released
  /\ s' = [s EXCEPT !.generation = 2, !.terminal = FALSE,
                    !.charged = 0, !.expired = FALSE,
                    !.waiting = TRUE, !.inline = 0, !.notices = 0]

Delete ==
  /\ s.snapshot = 0 /\ s.generation \in s.released
  /\ s' = [s EXCEPT !.snapshot = s.generation]

Confirm ==
  /\ s.snapshot # 0 /\ ~s.durable
  /\ s' = [s EXCEPT !.durable = TRUE]

Cleanup ==
  /\ s.snapshot # 0 /\ s.durable /\ ~s.cleaned
  /\ s' = [s EXCEPT !.cleaned = TRUE]

Charge ==
  /\ ~s.offline /\ ~s.terminal /\ ~s.expired /\ s.charged < 2
  /\ s' = [s EXCEPT !.charged = @ + 1]

Expire ==
  /\ ~s.expired /\ ~s.terminal
  /\ s' = [s EXCEPT !.expired = TRUE]

Next == Charge \/ Expire \/ Crash \/ Reopen \/ (~s.offline /\ (Detach \/ Complete \/ Prove \/ Publish \/ Resume \/ Delete \/ Confirm \/ Cleanup))
Spec == Init /\ [][Next]_s
GenerationProof == s.released \subseteq s.proof
DeletionCut == s.snapshot # 0 => 1..s.generation \subseteq s.released
StablePlan == [][(s.snapshot # 0 => UNCHANGED s.snapshot)]_s
CleanupAfterSync == s.cleaned => s.durable
OneDelivery == s.terminal => s.inline + s.notices = 1
WaiterWins == s.terminal => (s.waiting = (s.inline = 1))
RecoveryPreservesBudget ==
  [][(s.offline /\ ~s'.offline =>
       (s'.charged = s.charged /\ s'.expired = s.expired))]_s
====
