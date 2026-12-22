----------------------------- MODULE FleetLanes -----------------------------
EXTENDS Naturals, Sequences, FiniteSets
CONSTANT Fault
PostRun == <<1,1,1,3,5>>
Posts == DOMAIN PostRun
Targets == {"A", "B"}
Sender(p) == IF p = 3 THEN "Root" ELSE "User"
Keys == ({1,2} \X Targets) \cup ({3,4,5} \X {"A"})
Workers == 1..2
Idle == <<0,"idle">>
Unknown == <<0,"unknown">>
VARIABLES run, members, inbox, ready, unavailable, stale
vars == <<run, members, inbox, ready, unavailable, stale>>
Init == /\ run = 1 /\ members = Targets
        /\ inbox = [t \in Targets |-> <<>>]
        /\ ready = [w \in Workers |-> Idle]
        /\ unavailable = FALSE /\ stale = FALSE
Valid(p,t) == run = PostRun[p] /\ t \in members
Known(t) == t # "B" \/ ~unavailable
Seen(p,t) == \E i \in DOMAIN inbox[t] : inbox[t][i] = p
Earlier(p,t) == {q \in Posts : q < p /\ PostRun[q] = PostRun[p]
                             /\ Sender(q) = Sender(p) /\ <<q,t>> \in Keys}

Lookup(w,k) == /\ ready[w] = Idle /\ Valid(k[1],k[2])
               /\ ready' = [ready EXCEPT ![w] = IF Known(k[2]) THEN k ELSE Unknown]
               /\ UNCHANGED <<run,members,inbox,unavailable,stale>>
Retry(w) == /\ ready[w] # Idle
            /\ ready' = [ready EXCEPT ![w] = Idle]
            /\ UNCHANGED <<run,members,inbox,unavailable,stale>>
Commit(w,p,t) == /\ ready[w] = <<p,t>> /\ Known(t) /\ ~Seen(p,t)
                 /\ (Valid(p,t) \/ (Fault = "stale" /\ run = 5 /\ t \in members /\ Seen(5,t)))
                 /\ (Fault = "fifo" \/ \A q \in Earlier(p,t) : Seen(q,t))
                 /\ inbox' = [inbox EXCEPT ![t] = Append(@,p)]
                 /\ stale' = (stale \/ ~Valid(p,t))
                 /\ ready' \in {ready, [ready EXCEPT ![w] = Idle]}
                 /\ UNCHANGED <<run,members,unavailable>>
Stop == /\ run \in {1,3} /\ run' = run + 1
        /\ UNCHANGED <<members,inbox,ready,unavailable,stale>>
Restart == /\ run \in {2,4} /\ run' = run + 1
           /\ UNCHANGED <<members,inbox,ready,unavailable,stale>>
Cancel(t) == /\ t \in members /\ members' = members \ {t}
             /\ UNCHANGED <<run,inbox,ready,unavailable,stale>>
ToggleFailure == /\ unavailable' = ~unavailable
                 /\ UNCHANGED <<run,members,inbox,ready,stale>>
Next == Stop \/ Restart \/ ToggleFailure \/ (\E t \in Targets : Cancel(t))
        \/ (\E w \in Workers : Retry(w) \/ (\E k \in Keys : Lookup(w,k) \/ Commit(w,k[1],k[2])))
Spec == Init /\ [][Next]_vars
Safety == /\ ~stale
          /\ \A t \in Targets : Len(inbox[t]) = Cardinality({p \in Posts : Seen(p,t)})
FIFO == \A t \in Targets : \A i \in DOMAIN inbox[t] :
          \A q \in Earlier(inbox[t][i],t) : \E j \in 1..(i-1) : inbox[t][j] = q
NoLater == ~(run = 5 /\ ready[1] = <<1,"A">> /\ ~Seen(1,"A")
             /\ Seen(4,"A") /\ Seen(5,"A") /\ "A" \in members)
Blocked == ~(Valid(1,"A") /\ Valid(1,"B") /\ unavailable /\ Len(inbox["B"]) = 0
             /\ ready[1] = Unknown /\ inbox["A"] = <<3,1,2>>)
=============================================================================
