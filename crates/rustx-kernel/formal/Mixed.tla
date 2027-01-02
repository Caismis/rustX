--------------------------- MODULE Mixed ---------------------------
EXTENDS Naturals
\* Two distinct validated owners. Each index also names its sole fresh
\* wait and result. A process crash fences all in-flight completions.
VARIABLES fact, plan, again
Slots == 1..2
Empty == [i \in Slots |-> <<"empty",0>>]
Init ==
    /\ fact = [i \in Slots |-> "pending"]
    /\ plan = Empty /\ again = FALSE
Resume(i) ==
    CASE fact[i] = "pending" -> <<"park",i>>
      [] fact[i] = "closed" -> <<"cancel",0>>
      [] fact[i] = "started" -> <<"unknown",0>>
      [] OTHER -> <<"reuse",i>>
Recover(i) ==
    /\ fact[i] \notin {"granted","running"}
    /\ plan[i] = Empty[i]
    /\ plan' = [plan EXCEPT ![i] = Resume(i)]
    /\ UNCHANGED <<fact,again>>
Move(i,to) ==
    /\ fact' = [fact EXCEPT ![i] = to]
    /\ plan' = [plan EXCEPT ![i] = Empty[i]]
    /\ UNCHANGED again
Answer(i,token) ==
    /\ fact[i] = "pending" /\ token = i
    /\ \E to \in {"closed","granted"} : Move(i,to)
Crash ==
    /\ plan' = Empty /\ again' = TRUE
    /\ fact' = [i \in Slots |-> CASE fact[i] = "granted" -> "closed"
         [] fact[i] = "running" -> "started" [] OTHER -> fact[i]]
Next == Crash \/ (\E i \in Slots :
    \/ Recover(i)
    \/ (\E token \in Slots : Answer(i,token))
    \/ (fact[i] = "granted" /\ Move(i,"running"))
    \/ (fact[i] = "running" /\ Move(i,"committed")))
Ready(kind) == {i \in Slots : fact[i] = kind /\ plan[i] # Empty[i]}
Parked == \A i \in Ready("pending") : plan[i] = <<"park",i>>
Closed == \A i \in Ready("closed") : plan[i] = <<"cancel",0>>
Interrupted == \A i \in Ready("started") : plan[i] = <<"unknown",0>>
Committed == \A i \in Ready("committed") : plan[i] = <<"reuse",i>>
vars == <<fact,plan,again>>
Preserve == [][(fact' = fact /\ plan' # Empty) =>
    (\A i \in Slots : plan[i] # Empty[i] => plan'[i] = plan[i])]_vars
Isolation == [][\A i,j \in Slots : i # j =>
    (\A to \in {"closed","granted","running","committed"} :
        Move(i,to) => fact'[j] = fact[j] /\ plan'[j] = plan[j])]_vars
Decision == [][\A i,t \in Slots : Answer(i,t) => t = i]_vars
Dispatch == [][Crash => (\A i \in Slots :
    /\ (fact[i] = "granted" => fact'[i] = "closed")
    /\ (fact[i] = "running" => fact'[i] = "started")
    /\ (fact[i] = "pending" => fact'[i] = "pending"))]_vars
Terminal == [][\A i \in Slots : fact[i] \in {"started","closed","committed"}
    => fact'[i] = fact[i]]_vars
====================================================================
