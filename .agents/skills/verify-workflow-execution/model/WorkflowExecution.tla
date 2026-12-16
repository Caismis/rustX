---- MODULE WorkflowExecution ----
EXTENDS Naturals, FiniteSets
VARIABLES started, live, frozen, winner, reports
vars == <<started, live, frozen, winner, reports>>
Nodes == 1..3

Init == /\ started = {} /\ live = {} /\ frozen = {}
        /\ winner = "open" /\ reports = 0

Admit(n) ==
    /\ winner = "open" /\ n \notin started
    /\ Cardinality(live) < 2
    /\ started' = started \cup {n} /\ live' = live \cup {n}
    /\ UNCHANGED <<winner, frozen, reports>>

Release(n) ==
    /\ n \in live /\ live' = live \ {n}
    /\ UNCHANGED <<started, frozen, winner, reports>>

Cancel ==
    /\ winner = "open"
    /\ winner' = "cancel" /\ frozen' = started
    /\ UNCHANGED <<started, live, reports>>

Complete ==
    /\ winner = "open" /\ started = Nodes /\ live = {}
    /\ winner' = "success"
    /\ UNCHANGED <<started, live, frozen, reports>>

Publish ==
    /\ winner # "open" /\ live = {}
    /\ reports = 0 /\ reports' = reports + 1
    /\ UNCHANGED <<started, live, frozen, winner>>

Next == \/ \E n \in Nodes : Admit(n) \/ Release(n)
        \/ Cancel \/ Complete \/ Publish
        \/ reports = 1 /\ UNCHANGED vars

Capacity == Cardinality(live) <= 2
ClosedAdmission == winner = "cancel" => started = frozen
DrainBeforeReport == reports > 0 => live = {}
SingleTerminal == reports <= 1
Spec == Init /\ [][Next]_vars /\ WF_vars(Next)
EventuallyTerminal == <>(reports = 1)
====
