---- MODULE RecoveryComposition ----
EXTENDS Naturals
VARIABLE s
\* Independent recovery traces for delegated children and one initiating
\* peer input whose return opportunity is contested by two operations.
Init == \E peerCase \in BOOLEAN :
        s = [peerCase |-> peerCase,
             peer |-> [live |-> TRUE, read |-> FALSE, open |-> TRUE, held |-> 0, writer |-> FALSE,
                       attempted |-> {}, receipts |-> {}, spent |-> FALSE],
             generation |-> 1, offline |-> FALSE, terminal |-> FALSE,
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

p == s.peer

Reserve(k) ==
  /\ p.live /\ ~p.open /\ ~p.spent /\ p.held = 0
  /\ k \notin p.attempted
  /\ s' = [s EXCEPT !.peer.held = k, !.peer.writer = TRUE,
                    !.peer.attempted = @ \cup {k}]

AdmitReply ==
  /\ p.writer /\ p.live /\ ~p.open
  /\ s' = [s EXCEPT !.peer.receipts = @ \cup {p.held}]

\* The old writer is fenced. Until lookup succeeds the outcome is unknown.
LoseWriter ==
  /\ p.writer
  /\ s' = [s EXCEPT !.peer.writer = FALSE]

Reconcile ==
  /\ ~p.writer /\ p.held # 0
  /\ s' = [s EXCEPT !.peer.spent = p.held \in p.receipts, !.peer.held = 0]

Invalidate ==
  /\ p.live
  /\ s' = [s EXCEPT !.peer.live = FALSE]

ReadAnswer == p.live /\ p.open /\ s' = [s EXCEPT !.peer.read = ~@]

PeerNext ==
  \/ (\E k \in 1..2 : Reserve(k))
  \/ AdmitReply \/ LoseWriter \/ Reconcile \/ Invalidate \/ ReadAnswer
  \/ s' = [s EXCEPT !.peer.open = ~@]

OneReply == p.receipts # {1, 2}
HoldUntilLookup == [][(p.held # 0 /\ p'.held = 0 => Reconcile)]_s
LiveBinding == [][(~p.live => UNCHANGED p.receipts)]_s
AnswerAccess == [][(p.read # p'.read => p.live /\ p.open)]_s

ChildNext == Charge \/ Expire \/ Crash \/ Reopen \/ (~s.offline /\ (Detach \/ Complete \/ Prove \/ Publish \/ Resume \/ Delete \/ Confirm \/ Cleanup))
Next == IF s.peerCase THEN PeerNext ELSE ChildNext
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
