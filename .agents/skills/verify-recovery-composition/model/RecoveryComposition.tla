---- MODULE RecoveryComposition ----
EXTENDS Naturals
VARIABLE s
Init == s = [generation |-> 1, offline |-> FALSE, terminal |-> FALSE,
             proof |-> {}, released |-> {}, snapshot |-> 0, durable |-> FALSE,
             cleaned |-> FALSE]

Crash ==
  /\ ~s.offline
  /\ s' = [s EXCEPT !.offline = TRUE]

Reopen ==
  /\ s.offline
  /\ s' = [s EXCEPT !.offline = FALSE, !.terminal = TRUE]

Prove ==
  /\ s.terminal /\ s.generation \notin s.proof
  /\ s' = [s EXCEPT !.proof = @ \cup {s.generation}]

Publish ==
  /\ s.terminal /\ s.generation \in s.proof
  /\ s.generation \notin s.released
  /\ s' = [s EXCEPT !.released = @ \cup {s.generation}]

Resume ==
  /\ s.snapshot = 0 /\ s.generation = 1 /\ 1 \in s.released
  /\ s' = [s EXCEPT !.generation = 2, !.terminal = FALSE]

Delete ==
  /\ s.snapshot = 0 /\ s.generation \in s.released
  /\ s' = [s EXCEPT !.snapshot = s.generation]

Confirm ==
  /\ s.snapshot # 0 /\ ~s.durable
  /\ s' = [s EXCEPT !.durable = TRUE]

Cleanup ==
  /\ s.snapshot # 0 /\ s.durable /\ ~s.cleaned
  /\ s' = [s EXCEPT !.cleaned = TRUE]

Next == Crash \/ Reopen \/ (~s.offline /\ (Prove \/ Publish \/ Resume \/ Delete \/ Confirm \/ Cleanup))
Spec == Init /\ [][Next]_s
GenerationProof == s.released \subseteq s.proof
DeletionCut == s.snapshot # 0 => 1..s.generation \subseteq s.released
StablePlan == [][(s.snapshot # 0 => UNCHANGED s.snapshot)]_s
CleanupAfterSync == s.cleaned => s.durable
====
