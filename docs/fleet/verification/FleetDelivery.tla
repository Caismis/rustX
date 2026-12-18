------------------------------ MODULE FleetDelivery ------------------------------
EXTENDS Naturals, TLC
CONSTANT Fault
R == {1,2}
VARIABLES board, run, member, inbox, worker, receipts, bad, posts, crashed
vars == <<board,run,member,inbox,worker,receipts,bad,posts,crashed>>
\* One stable producer operation; frozen recipients are the two old memberships.
\* receipts, bad and posts are history monitors, never consulted by the protocol.
Init == /\ board = "none" /\ run = "old" /\ member = [i \in R |-> "old"]
        /\ inbox = [i \in R |-> "absent"] /\ worker = [i \in R |-> "idle"]
        /\ receipts = [i \in R |-> 0] /\ bad = FALSE /\ posts = 0 /\ crashed = FALSE
Valid(i) == run = "old" /\ member[i] = "old"
Eligible(i) == (run = "old" \/ (Fault = "run" /\ run = "new"))
            /\ (member[i] = "old" \/ (Fault = "member" /\ member[i] = "new"))
Open(i) == Valid(i) /\ inbox[i] = "absent"
Post == /\ run = "old" /\ \A i \in R : member[i] = "old"
        /\ (board = "none" \/ (Fault = "post" /\ board = "pending"))
        /\ board' = "pending" /\ posts' = posts+1
        /\ UNCHANGED <<run,member,inbox,worker,receipts,bad,crashed>>
Prepare(i) == /\ board = "pending" /\ Eligible(i) /\ worker[i] = "idle"
              /\ (inbox[i] = "absent" \/ (Fault = "key" /\ inbox[i] = "adopted"))
              /\ worker' = [worker EXCEPT ![i] = "ready"]
              /\ UNCHANGED <<board,run,member,inbox,receipts,bad,posts,crashed>>
\* Authority held through native commit. A lost reply leaves the durable row intact.
Accept(i) == /\ worker[i] = "ready" /\ (Eligible(i) \/ Fault = "fence")
             /\ inbox' \in {[inbox EXCEPT ![i] = s] : s \in {"queued","adopted"}}
             /\ worker' = [worker EXCEPT ![i] = "idle"]
             /\ receipts' = [receipts EXCEPT ![i] = @+1]
             /\ bad' = (bad \/ ~Valid(i) \/ board # "pending")
             /\ UNCHANGED <<board,run,member,posts,crashed>>
Adopt(i) == /\ inbox[i] = "queued" /\ inbox' = [inbox EXCEPT ![i] = "adopted"]
            /\ UNCHANGED <<board,run,member,worker,receipts,bad,posts,crashed>>
Settle == /\ board = "pending"
          /\ (IF Fault = "partial" THEN \E i \in R : ~Open(i) ELSE \A i \in R : ~Open(i))
          /\ board' = "settled" /\ UNCHANGED <<run,member,inbox,worker,receipts,bad,posts,crashed>>
ChangeRun == /\ run \in {"old","off"} /\ run' = IF run = "old" THEN "off" ELSE "new"
             /\ UNCHANGED <<board,member,inbox,worker,receipts,bad,posts,crashed>>
ChangeMember(i) == /\ member[i] \in {"old","out"}
                   /\ member' = [member EXCEPT ![i] = IF @ = "old" THEN "out" ELSE "new"]
                   /\ UNCHANGED <<board,run,inbox,worker,receipts,bad,posts,crashed>>
Delete == /\ board # "deleted" /\ run' = "deleted" /\ board' = "deleted"
          /\ UNCHANGED <<member,inbox,worker,receipts,bad,posts,crashed>>
CrashReopen == /\ worker' = [i \in R |-> "idle"] /\ crashed' = TRUE
               /\ UNCHANGED <<board,run,member,inbox,receipts,bad,posts>>
Next == Post \/ Settle \/ ChangeRun \/ Delete \/ CrashReopen \/ (\E i \in R : Prepare(i) \/ Accept(i) \/ Adopt(i) \/ ChangeMember(i))
Safety == /\ posts <= 1 /\ ~bad
          /\ \A i \in R : /\ receipts[i] = (IF inbox[i] = "absent" THEN 0 ELSE 1)
                           /\ (board = "settled" => ~Open(i))
Spec == Init /\ [][Next]_vars
\* Persistent dispatch gets CPU; repeated prepared admissions eventually commit if still eligible.
LiveSpec == Spec /\ WF_vars(Settle) /\ (\A i \in R : WF_vars(Prepare(i)) /\ SF_vars(Accept(i)))
Progress == (board = "pending") ~> (board \in {"settled","deleted"})
================================================================================
