---- MODULE RequestInput ----
EXTENDS Naturals

CONSTANT MaxStarts
VARIABLES operation, tail, pending, starts, count, boundaries, warm
vars == <<operation, tail, pending, starts, count, boundaries, warm>>

Empty == [owner |-> 0, compact |-> FALSE, tail |-> FALSE, retry |-> FALSE]
Items(s) == IF s.compact THEN IF s.tail THEN <<"summary", "new">> ELSE <<"summary">>
            ELSE IF s.tail THEN <<"old", "old", "new">> ELSE <<"old", "old">>

Init == /\ operation = "generating" /\ tail = FALSE /\ pending = Empty
        /\ starts = [i \in 1..MaxStarts |-> Empty] /\ count = 0 /\ boundaries = {} /\ warm = FALSE

PublishReady == /\ operation = "generating" /\ operation' = "ready"
                /\ UNCHANGED <<tail, pending, starts, count, boundaries, warm>>
Discard == /\ operation = "ready" /\ operation' = "discarded"
           /\ UNCHANGED <<tail, pending, starts, count, boundaries, warm>>
Install == /\ operation = "ready" /\ pending = Empty /\ operation' = "installed"
           /\ UNCHANGED <<tail, pending, starts, count, boundaries, warm>>
AddTail == /\ ~tail /\ tail' = TRUE
           /\ UNCHANGED <<operation, pending, starts, count, boundaries, warm>>
Prepare == /\ pending = Empty /\ count < MaxStarts
           /\ \E owner \in {1, 2} : pending' = [owner |-> owner, compact |-> operation = "installed",
                                                  tail |-> tail, retry |-> FALSE]
           /\ UNCHANGED <<operation, tail, starts, count, boundaries, warm>>
PrepareRetry == /\ pending = Empty /\ count > 0 /\ count < MaxStarts
                /\ LET last == starts[count].frozen IN
                       /\ last.compact = (operation = "installed")
                       /\ pending' = [last EXCEPT !.retry = TRUE]
                /\ UNCHANGED <<operation, tail, starts, count, boundaries, warm>>
Cancel == /\ pending # Empty /\ pending' = Empty
          /\ UNCHANGED <<operation, tail, starts, count, boundaries, warm>>

Relation == IF count = 0 THEN "first" ELSE IF ~warm THEN "unconfirmed" ELSE
            LET prev == starts[count].frozen IN
            IF prev.compact # pending.compact THEN "independent"
            ELSE IF prev.tail = pending.tail THEN "reuse"
            ELSE IF pending.tail THEN "append" ELSE "independent"
Commit == /\ pending # Empty /\ count' = count+1
          /\ starts' = [starts EXCEPT ![count+1] = [frozen |-> pending, input |-> Items(pending),
                                                     relation |-> Relation, cached |-> warm]]
          /\ boundaries' = IF pending.compact /\ boundaries = {}
                           THEN boundaries \cup {[request |-> count+1, owner |-> pending.owner]}
                           ELSE boundaries
          /\ pending' = Empty /\ warm' = TRUE /\ UNCHANGED <<operation, tail>>
Reopen == /\ warm /\ warm' = FALSE /\ pending' = Empty
          /\ UNCHANGED <<operation, tail, starts, count, boundaries>>
Done == /\ count = MaxStarts /\ operation \in {"installed", "discarded"} /\ UNCHANGED vars
Next == PublishReady \/ Discard \/ Install \/ AddTail \/ Prepare \/ PrepareRetry \/ Cancel \/ Commit \/ Reopen \/ Done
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
    /\ (cur.frozen.retry => cur.input = prev.input /\ cur.frozen.owner = prev.frozen.owner
                             /\ (cur.cached => cur.relation = "reuse"))
PreparedResolves == (pending # Empty) ~> (pending = Empty)
====
