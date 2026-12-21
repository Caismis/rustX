---- MODULE Mailbox ----
EXTENDS Naturals, Sequences, FiniteSets
VARIABLES initial, phase, stopped, queue, step, received, claim, requests
vars == <<initial, phase, stopped, queue, step, received, claim, requests>>
result == "result"
Ids(s) == {s[i] : i \in DOMAIN s}
Without(s, ids) == SelectSeq(s, LAMBDA i : i \notin ids)

Init == /\ phase = "busy" /\ stopped = FALSE /\ received = FALSE
        /\ queue \in {<<>>, <<"a","b">>}
        /\ step \in {<<>>, <<"inject">>, <<"inject","steer">>}
        /\ initial = Ids(queue) \cup Ids(step)
        /\ claim = <<>> /\ requests = <<>>

BeginClosing == /\ phase = "busy" /\ claim = <<>> /\ phase' = "closing"
                /\ UNCHANGED <<initial, stopped, queue, step, received, claim, requests>>
Accept == /\ ~received /\ received' = TRUE
          /\ IF phase = "idle"
             THEN /\ queue' = queue \o <<result>> /\ step' = step
             ELSE /\ step' = Append(step, result) /\ queue' = queue
          /\ UNCHANGED <<initial, phase, stopped, claim, requests>>
Settle == /\ phase = "closing" /\ phase' = "idle"
          /\ queue' = IF result \in Ids(step) THEN Append(queue, result) ELSE queue
          /\ step' = Without(step, {result})
          /\ UNCHANGED <<initial, stopped, received, claim, requests>>
Promote == /\ claim = <<>>
           /\ \E i \in Ids(queue) \ {result} :
                /\ queue' = Without(queue, {i}) /\ step' = Append(step, i)
           /\ UNCHANGED <<initial, phase, stopped, received, claim, requests>>

Direct == Ids(step) \ {"inject", result} # {}
Batch == IF phase = "busy" \/ Direct THEN step
         ELSE IF queue = <<>> THEN <<>> ELSE step \o <<Head(queue)>>
Claim == /\ ~stopped /\ phase # "closing" /\ claim = <<>> /\ Batch # <<>>
         /\ claim' = Batch
         /\ UNCHANGED <<initial, phase, stopped, queue, step, received, requests>>
Commit == /\ claim # <<>> /\ claim' = <<>> /\ phase' = "busy"
          /\ requests' = Append(requests, claim)
          /\ queue' = Without(queue, Ids(claim)) /\ step' = Without(step, Ids(claim))
          /\ UNCHANGED <<initial, received, stopped>>
Restart == /\ claim' = <<>>
           /\ UNCHANGED <<initial, phase, stopped, queue, step, received, requests>>
Stop == /\ stopped' = TRUE /\ claim' = <<>>
        /\ UNCHANGED <<initial, phase, queue, step, received, requests>>
Resume == /\ stopped /\ stopped' = FALSE
          /\ UNCHANGED <<initial, phase, queue, step, received, claim, requests>>
Next == BeginClosing \/ Accept \/ Settle \/ Promote \/ Claim \/ Commit \/ Restart \/ Stop \/ Resume
Spec == Init /\ [][Next]_vars

Wake == received => result \in Ids(queue) \cup UNION {Ids(r) : r \in Ids(requests)}
                     \/ (phase # "idle" /\ result \in Ids(step))
Admission == claim # <<>> =>
    /\ IF phase = "busy" \/ Direct THEN Ids(claim) \cap Ids(queue) = {}
       ELSE queue # <<>> /\ Ids(claim) \cap Ids(queue) = {Head(queue)}
    /\ (phase = "idle" => Ids(claim) # {"inject"})
Gated == stopped => claim = <<>>
RECURSIVE Flatten(_)
Flatten(rs) == IF rs = <<>> THEN <<>> ELSE Head(rs) \o Flatten(Tail(rs))
Conservation == LET all == queue \o step \o Flatten(requests) IN
                    /\ Cardinality(Ids(all)) = Len(all)
                    /\ Ids(all) = initial \cup (IF received THEN {result} ELSE {})
====
