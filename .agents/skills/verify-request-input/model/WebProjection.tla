------------------------- MODULE WebProjection -------------------------
EXTENDS Naturals, Sequences

Native == <<"schedule", "steer", "job", "human", "agent", "notice", "status">>
Accepted == <<"human", "steer", "job", "schedule", "agent", "notice", "status">>
Ids == {Native[i] : i \in DOMAIN Native}
Followups == {"schedule", "human"}
Source(id) == CASE id \in {"steer", "human"} -> "user"
                [] id = "schedule" -> "trigger"
                [] id \in {"agent", "job"} -> "process"
                [] OTHER -> "detail"

VARIABLES pending, adopted, view, sent, seen, echo
vars == <<pending, adopted, view, sent, seen, echo>>

Project(p, a) ==
    LET live == p \ a
    IN [queue |-> SelectSeq(Native, LAMBDA id : id \in live /\ id \in Followups),
        bubbles |-> SelectSeq(Native, LAMBDA id : id = "steer" /\ id \in live)
                    \o SelectSeq(Native, LAMBDA id : id = "steer" /\ id \in a),
        rows |-> [id \in a |-> Source(id)]]

Init == /\ pending = Ids /\ adopted = {}
        /\ view = Project(pending, adopted) /\ sent = FALSE
        /\ seen = {} /\ echo = {"human"}

Adopt == /\ \E id \in Ids \ adopted : adopted' = adopted \cup {id}
         /\ view' = Project(pending, adopted')
         /\ UNCHANGED <<pending, sent, seen, echo>>

Reconnect == /\ pending' = Ids \ adopted
             /\ view' = Project(pending', adopted)
             /\ sent' = sent /\ UNCHANGED <<adopted, seen, echo>>

ReadPage == /\ \E id \in Followups \ adopted :
                 /\ seen' = seen \cup {id}
                 /\ echo' = echo \ {id}
            /\ UNCHANGED <<pending, adopted, view, sent>>

Spec == Init /\ [][Adopt \/ Reconnect \/ ReadPage]_vars
PageReceipt == echo = {"human"} \ seen
FIFO == view.queue = (IF "schedule" \in adopted THEN <<>> ELSE <<"schedule">>)
                     \o (IF "human" \in adopted THEN <<>> ELSE <<"human">>)
Steer == view.bubbles = <<"steer">>
Attribution == /\ DOMAIN view.rows = adopted
               /\ \A id \in adopted :
                    view.rows[id] = [schedule |-> "trigger", human |-> "user",
                      steer |-> "user", agent |-> "process", job |-> "process",
                      notice |-> "detail", status |-> "detail"][id]
Passive == ~sent
Replay == view = Project(Ids \ adopted, adopted)
========================================================================
