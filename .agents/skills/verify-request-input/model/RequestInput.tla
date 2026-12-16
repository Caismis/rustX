---- MODULE RequestInput ----
EXTENDS Naturals

CONSTANT MaxStarts
VARIABLES operation, tail, pending, starts, count, boundaries, presentation, warm
vars == <<operation, tail, pending, starts, count, boundaries, presentation, warm>>

Empty == [owner |-> 0, compact |-> FALSE, tail |-> FALSE, retry |-> FALSE]
Items(s) == IF s.compact THEN IF s.tail THEN <<"summary", "new">> ELSE <<"summary">>
            ELSE IF s.tail THEN <<"old", "old", "new">> ELSE <<"old", "old">>

Checkpoint == MaxStarts + 1

Init == /\ operation = "generating" /\ tail = FALSE /\ pending = Empty
        /\ starts = [i \in 1..MaxStarts |-> Empty] /\ count = 0 /\ boundaries = {} /\ presentation = 0 /\ warm = FALSE

PublishReady == /\ operation = "generating" /\ operation' = "ready"
                /\ UNCHANGED <<tail, pending, starts, count, boundaries, presentation, warm>>
Discard == /\ operation = "ready" /\ operation' = "discarded"
           /\ UNCHANGED <<tail, pending, starts, count, boundaries, presentation, warm>>
Install == /\ operation = "ready" /\ pending = Empty /\ operation' = "installed"
           /\ presentation' = Checkpoint
           /\ UNCHANGED <<tail, pending, starts, count, boundaries, warm>>
AddTail == /\ ~tail /\ tail' = TRUE
           /\ UNCHANGED <<operation, pending, starts, count, boundaries, presentation, warm>>
Prepare == /\ pending = Empty /\ count < MaxStarts
           /\ \E owner \in {1, 2} : pending' = [owner |-> owner, compact |-> operation = "installed",
                                                  tail |-> tail, retry |-> FALSE]
           /\ UNCHANGED <<operation, tail, starts, count, boundaries, presentation, warm>>
PrepareRetry == /\ pending = Empty /\ count > 0 /\ count < MaxStarts
                /\ LET last == starts[count].frozen IN
                       /\ last.compact = (operation = "installed")
                       /\ pending' = [last EXCEPT !.retry = TRUE]
                /\ UNCHANGED <<operation, tail, starts, count, boundaries, presentation, warm>>
PrepareOverflow == /\ pending = Empty /\ count > 0 /\ count < MaxStarts
                   /\ operation = "installed" /\ ~starts[count].frozen.compact
                   /\ pending' = [owner |-> starts[count].frozen.owner, compact |-> TRUE,
                                  tail |-> tail, retry |-> TRUE]
                   /\ UNCHANGED <<operation, tail, starts, count, boundaries, presentation, warm>>
Cancel == /\ pending # Empty /\ pending' = Empty
          /\ UNCHANGED <<operation, tail, starts, count, boundaries, presentation, warm>>

Relation == IF count = 0 THEN "first" ELSE IF ~warm THEN "unconfirmed" ELSE
            LET prev == starts[count].frozen IN
            IF prev.compact # pending.compact THEN "independent"
            ELSE IF prev.tail = pending.tail THEN "reuse"
            ELSE IF pending.tail THEN "append" ELSE "independent"
Commit == /\ pending # Empty /\ count' = count+1
          /\ starts' = [starts EXCEPT ![count+1] = [frozen |-> pending, input |-> Items(pending),
                                                     relation |-> Relation, cached |-> warm]]
          /\ presentation' = IF pending.retry THEN presentation ELSE count+1
          /\ boundaries' = IF pending.compact /\ boundaries = {}
                           THEN boundaries \cup {[request |-> count+1, owner |-> pending.owner]}
                           ELSE boundaries
          /\ pending' = Empty /\ warm' = TRUE /\ UNCHANGED <<operation, tail>>
Reopen == /\ warm /\ warm' = FALSE /\ pending' = Empty
          /\ UNCHANGED <<operation, tail, starts, count, boundaries, presentation>>
Done == /\ count = MaxStarts /\ operation \in {"installed", "discarded"} /\ UNCHANGED vars
Next == PublishReady \/ Discard \/ Install \/ AddTail \/ Prepare \/ PrepareRetry \/ PrepareOverflow \/ Cancel \/ Commit \/ Reopen \/ Done
Spec == Init /\ [][Next]_vars /\ WF_vars(Commit \/ Cancel)

CommittedOwner == \A b \in boundaries : b.request \in 1..count /\ b.owner = starts[b.request].frozen.owner
FirstAdoption == boundaries = UNION {
    IF starts[i].frozen.compact /\ (\A j \in 1..(i-1) : ~starts[j].frozen.compact)
    THEN {[request |-> i, owner |-> starts[i].frozen.owner]} ELSE {} : i \in 1..count}
FrozenOccurrences == \A i \in 1..count : starts[i].input = Items(starts[i].frozen)
ColdIndependent == \A i \in 2..count : ~starts[i].cached => starts[i].relation = "unconfirmed"
SoundPrefix == \A i \in 2..count : LET cur == starts[i] prev == starts[i-1] IN
    /\ (cur.relation = "reuse" => cur.input = prev.input)
    /\ (cur.relation = "append" => DOMAIN prev.input \subseteq DOMAIN cur.input
            /\ DOMAIN prev.input # DOMAIN cur.input /\ (\A k \in DOMAIN prev.input : cur.input[k] = prev.input[k]))
    /\ (cur.frozen.retry => cur.frozen.owner = prev.frozen.owner
        /\ IF cur.frozen.compact = prev.frozen.compact
           THEN cur.input = prev.input /\ (cur.cached => cur.relation = "reuse")
           ELSE cur.frozen.compact /\ cur.relation \in {"independent", "unconfirmed"})

\* Reconstruct the last writer independently from the committed history.
PresentationOwner ==
    LET writers == {i \in 1..count : ~starts[i].frozen.retry /\
                      starts[i].frozen.compact = (operation = "installed")}
    IN IF writers = {} THEN presentation = (IF operation = "installed" THEN Checkpoint ELSE 0)
       ELSE presentation \in writers /\ (\A i \in writers : i <= presentation)
PreparedResolves == (pending # Empty) ~> (pending = Empty)
====
