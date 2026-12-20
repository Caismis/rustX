----------------------------- MODULE Monitoring -----------------------------
EXTENDS Naturals, Sequences
VARIABLES facts, admitted, scheduled, draft, history, consumed
vars == <<facts, admitted, scheduled, draft, history, consumed>>

\* One job and one child. Help is the child's outstanding input request.
Child == {"child", "help"}
Work == {"job"} \cup Child
Rows(f, sent) ==
    IF f.compact THEN f.live
    ELSE IF f.due /\ (~sent \/ f.changed \/ f.expired)
         THEN f.live \cap {"job"} ELSE {}

Init ==
    /\ facts \in [live : {Work, Work \ {"help"}}, compact : {FALSE},
                due : BOOLEAN, changed : {FALSE}, expired : {FALSE}]
    /\ admitted = FALSE /\ scheduled = FALSE /\ draft = <<>> /\ history = <<>> /\ consumed = FALSE

Admit ==
    /\ ~admitted /\ Len(history) < 2 /\ admitted' = TRUE /\ scheduled' = TRUE
    /\ UNCHANGED <<facts, draft, history, consumed>>
Prepare ==
    /\ scheduled /\ draft = <<>>
    /\ draft' = [snapshot |-> facts, rows |-> Rows(facts, consumed)]
    /\ UNCHANGED <<facts, admitted, scheduled, history, consumed>>
Cancel ==
    /\ admitted /\ admitted' = FALSE /\ scheduled' = FALSE /\ draft' = <<>>
    /\ consumed' = consumed
    /\ UNCHANGED <<facts, history>>
Observe ==
    /\ Len(history) < 2
    /\ facts' \in {[facts EXCEPT !.live = @ \ {"job"}],
                  [facts EXCEPT !.live = @ \ Child],
                  [facts EXCEPT !.compact = TRUE],
                  [facts EXCEPT !.changed = TRUE, !.due = TRUE],
                  [facts EXCEPT !.expired = TRUE]}
    /\ scheduled' = scheduled
    /\ UNCHANGED <<admitted, draft, history, consumed>>
Commit ==
    /\ draft # <<>> /\ draft.snapshot = facts
    /\ history' = Append(history, [atStart |-> facts, rows |-> draft.rows])
    /\ consumed' = (consumed \/ "job" \in draft.rows)
    /\ facts' = [facts EXCEPT !.compact = FALSE, !.changed = FALSE, !.expired = FALSE]
    /\ admitted' = FALSE /\ scheduled' = FALSE /\ draft' = <<>>

Next == Admit \/ Prepare \/ Cancel \/ Observe \/ Commit
Spec == Init /\ [][Next]_vars

Passive == scheduled = admitted /\ (draft # <<>> => admitted)
CommittedOnly == consumed = (\E i \in DOMAIN history : "job" \in history[i].rows)
Live == \A i \in DOMAIN history : history[i].rows \subseteq history[i].atStart.live
Restore == \A i \in DOMAIN history :
    history[i].atStart.compact => history[i].atStart.live \subseteq history[i].rows
Cadence == \A i \in DOMAIN history :
    LET f == history[i].atStart
        recent == \E j \in 1..(i-1) : "job" \in history[j].rows
    IN ~f.compact =>
       history[i].rows = IF "job" \in f.live /\ f.due /\ ~(recent /\ ~f.expired /\ ~f.changed)
                         THEN {"job"} ELSE {}
=============================================================================
