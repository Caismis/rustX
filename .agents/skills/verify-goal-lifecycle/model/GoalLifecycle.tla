---------------------------- MODULE GoalLifecycle ----------------------------
EXTENDS Naturals, Sequences, FiniteSets

VARIABLES online, armed, revision, used, journal, pending, running, requests
vars == <<online, armed, revision, used, journal, pending, running, requests>>
Messages == {1, 2}
Accepted == {journal[i].msg : i \in DOMAIN journal}

Init == /\ online = TRUE /\ armed = TRUE /\ revision = 0 /\ used = 0
        /\ journal = <<>> /\ pending = 0 /\ running = 0 /\ requests = {}

Observe(m) == /\ online /\ armed
              /\ requests' = requests \cup {<<revision, m>>}
              /\ UNCHANGED <<online, armed, revision, used, journal, pending, running>>

Commit(r, m) ==
    /\ online /\ armed /\ pending = 0 /\ running = 0
    /\ <<r, m>> \in requests /\ r = revision /\ m \notin Accepted
    /\ revision' = revision + 1 /\ used' = used + 1
    /\ journal' = Append(journal, [prev |-> r, msg |-> m, round |-> used + 1])
    /\ pending' = m /\ armed' = (used' < 2)
    /\ UNCHANGED <<online, running, requests>>

Disarm == /\ online /\ armed /\ armed' = FALSE
          /\ UNCHANGED <<online, revision, used, journal, pending, running, requests>>
Adopt == /\ online /\ pending # 0 /\ running' = pending /\ pending' = 0
         /\ UNCHANGED <<online, armed, revision, used, journal, requests>>
Finish == /\ online /\ running # 0 /\ running' = 0
          /\ UNCHANGED <<online, armed, revision, used, journal, pending, requests>>
Interrupt == /\ online /\ running # 0 /\ running' = 0
             /\ armed' = FALSE /\ revision' = revision + 1
             /\ UNCHANGED <<online, used, journal, pending, requests>>
Crash == /\ online /\ online' = FALSE
         /\ UNCHANGED <<armed, revision, used, journal, pending, running, requests>>
Reopen == /\ ~online /\ online' = TRUE /\ used' = used
          /\ UNCHANGED <<armed, revision, journal, pending, running, requests>>
Next == (\E m \in Messages : Observe(m) \/ (\E r \in 0..1 : Commit(r, m)))
        \/ Disarm \/ Adopt \/ Finish \/ Interrupt \/ Crash \/ Reopen

Conserved == used = Cardinality(Accepted) /\ used = Len(journal)
ExactRound == /\ (revision = Len(journal) \/ (~armed /\ revision = Len(journal) + 1))
              /\ \A i \in DOMAIN journal : journal[i].prev = i - 1 /\ journal[i].round = i
Owned == \A m \in {pending, running} \ {0} : journal[Len(journal)].msg = m
Authorized == [][Len(journal') > Len(journal) => armed /\ online]_vars
=============================================================================
