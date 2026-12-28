---- MODULE WorkflowExecution ----
EXTENDS Naturals, FiniteSets
VARIABLES started, live, frozen, winner, reports, corrections
vars == <<started, live, frozen, winner, reports, corrections>>
Nodes == 1..3

Init == /\ started = {} /\ live = {} /\ frozen = {} /\ corrections = 0
        /\ winner = "open" /\ reports = 0

Admit(n) ==
    /\ winner = "open" /\ n \notin started
    /\ Cardinality(live) < 2
    /\ started' = started \cup {n} /\ live' = live \cup {n}
    /\ UNCHANGED <<winner, frozen, reports, corrections>>

Release(n) ==
    /\ n \in live /\ live' = live \ {n}
    /\ UNCHANGED <<started, frozen, winner, reports, corrections>>

Cancel ==
    /\ winner = "open"
    /\ winner' = "cancel" /\ frozen' = started
    /\ UNCHANGED <<started, live, reports, corrections>>

Expire ==
    /\ winner = "open"
    /\ winner' = "expired" /\ frozen' = started
    /\ UNCHANGED <<started, live, reports, corrections>>

Complete ==
    /\ winner = "open" /\ started = Nodes /\ live = {}
    /\ winner' = "success"
    /\ UNCHANGED <<started, live, frozen, reports, corrections>>

Publish ==
    /\ winner # "open" /\ live = {}
    /\ reports = 0 /\ reports' = reports + 1
    /\ UNCHANGED <<started, live, frozen, winner, corrections>>

Correct ==
    /\ winner = "open" /\ 1 \in live
    /\ corrections = 0 /\ corrections' = corrections + 1
    /\ UNCHANGED <<started, live, frozen, winner, reports>>

Next == \/ \E n \in Nodes : Admit(n) \/ Release(n)
        \/ Correct \/ Cancel \/ Expire \/ Complete \/ Publish
        \/ reports = 1 /\ UNCHANGED vars

Capacity == Cardinality(live) <= 2
ClosedAdmission == winner = "cancel" => started = frozen
DrainBeforeReport == reports > 0 => live = {}
SingleTerminal == reports <= 1
Spec == Init /\ [][Next]_vars /\ WF_vars(Next)
EventuallyTerminal == <>(reports = 1)
SingleCorrection == corrections <= 1
ExpiryStopsWork == [][(winner = "expired" => UNCHANGED <<started, corrections>>)]_vars
====
