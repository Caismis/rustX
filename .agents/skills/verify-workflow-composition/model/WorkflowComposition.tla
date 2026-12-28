---- MODULE WorkflowComposition ----
EXTENDS Naturals, FiniteSets
Agents == {"a", "b"}
Candidates == Agents \cup {"leaf", "composite"}
VARIABLES used, live, charges, deadline, unknown, result, checked, missing
vars == <<used, live, charges, deadline, unknown, result, checked, missing>>

Init == /\ checked = 0 /\ missing \in BOOLEAN
        /\ used = {} /\ live = {} /\ charges = 0
        /\ deadline = FALSE /\ unknown = FALSE /\ result = "open"

Inspect ==
    /\ checked < 2 /\ checked' = checked + 1
    /\ UNCHANGED <<used, live, charges, deadline, unknown, result, missing>>

Start(n) ==
    /\ checked = 2 /\ ~missing
    /\ ~deadline /\ result = "open" /\ n \notin used
    /\ n # "composite"
    /\ n \in Agents => charges < 1
    /\ charges' = IF n \in Agents THEN charges + 1 ELSE charges
    /\ used' = used \cup {n} /\ live' = live \cup {n}
    /\ UNCHANGED <<deadline, unknown, result, checked, missing>>

Finish(n) ==
    /\ n \in live /\ live' = live \ {n}
    /\ UNCHANGED <<used, charges, deadline, unknown, result, checked, missing>>

Expire ==
    /\ ~deadline /\ deadline' = TRUE
    /\ UNCHANGED <<used, live, charges, unknown, result, checked, missing>>

GuardFailure ==
    /\ deadline /\ "leaf" \in live
    /\ live' = live \ {"leaf"} /\ unknown' = TRUE
    /\ UNCHANGED <<used, charges, deadline, result, checked, missing>>

Commit ==
    /\ result = "open" /\ live = {}
    /\ deadline \/ ("leaf" \in used /\ charges = 1)
    /\ result' = IF unknown THEN "unknown"
                 ELSE IF deadline THEN "timeout" ELSE "success"
    /\ UNCHANGED <<used, live, charges, deadline, unknown, checked, missing>>

Next == \/ \E n \in Candidates : Start(n) \/ Finish(n)
        \/ Inspect \/ Expire \/ GuardFailure \/ Commit
        \/ result # "open" /\ UNCHANGED vars

AllDependenciesBeforeEffects == used # {} => (checked = 2 /\ ~missing)
SharedBudget == Cardinality(used \cap Agents) = charges /\ charges <= 1
OnlyLeaves == used \subseteq (Agents \cup {"leaf"})
UnknownDominates == unknown => result \in {"open", "unknown"}
StableCommit == [][result # "open" => result' = result]_vars
====
