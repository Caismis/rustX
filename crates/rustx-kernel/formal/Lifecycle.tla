-------------------------- MODULE Lifecycle --------------------------
EXTENDS Naturals
VARIABLES roots, head, pending, phase, sends, active, scan
history == <<roots, head, pending>>
task == <<phase, sends, active>>
vars == <<history, task, scan>>
Init ==
    /\ roots = << <<1, 1>>, <<0,0>>, <<0,0>> >> /\ head = 1 /\ pending = 0
    /\ phase = "fresh" /\ sends = 0 /\ active = TRUE /\ scan = FALSE
Edit ==
    /\ pending = 0 /\ pending' \in {2,3}
    /\ UNCHANGED <<roots, head, task, scan>>
Commit ==
    /\ pending # 0 /\ roots[pending] = <<0,0>>
    /\ roots' = [roots EXCEPT ![pending] = <<pending, head>>]
    /\ head' = pending /\ pending' = 0
    /\ UNCHANGED <<task,scan>>
Abort ==
    /\ pending # 0 /\ pending' = 0
    /\ UNCHANGED <<roots,head,task,scan>>
Deliver ==
    /\ phase = "fresh" /\ phase' = "armed"
    /\ UNCHANGED <<history,sends,active,scan>>
Dispatch ==
    /\ phase = "armed" /\ sends' = sends+1 /\ phase' = "unknown"
    /\ UNCHANGED <<history,active,scan>>
Crash ==
    /\ pending' = 0
    /\ phase' = IF phase = "armed" THEN "unknown" ELSE phase
    /\ UNCHANGED <<roots,head,sends,active,scan>>
Settle ==
    /\ phase = "unknown" /\ phase' = "closed" /\ active' = FALSE
    /\ UNCHANGED <<history,sends,scan>>
Scan ==
    /\ active /\ scan' = ~scan /\ UNCHANGED <<task,history>>
Next == Edit \/ Commit \/ Abort \/ Deliver \/ Dispatch \/ Crash \/ Settle \/ Scan
Once == sends <= 1
Hidden == phase = "closed" => ~active
Reachable == roots[head] # <<0,0>> /\ roots[1] = <<1,1>>
Immutable == [][\A k \in 1..3 : roots[k] # <<0,0>> => roots'[k] = roots[k]]_vars
=======================================================================
