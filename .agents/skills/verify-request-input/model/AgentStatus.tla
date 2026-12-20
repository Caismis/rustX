---------------------------- MODULE AgentStatus ----------------------------
EXTENDS Naturals
VARIABLES phase, facts, draft, frozen, delivered, head, admissions
vars == <<phase, facts, draft, frozen, delivered, head, admissions>>

Empty == [time |-> FALSE, todo |-> FALSE]
Due(f) ==
    [time |-> f.window > 0 \/ f.clock # "recent",
     todo |-> ~f.visible /\ f.list # "empty" /\
              (f.window > 0 \/ IF f.list = "open" THEN f.age >= 8
                               ELSE ~f.warned \/ f.age >= 16)]

Init ==
    /\ phase = "idle" /\ admissions = 0 /\ head = 0
    /\ draft = <<>> /\ frozen = <<>> /\ delivered = Empty
    /\ facts \in [window : 0..0, clock : {"first", "recent", "elapsed", "date", "zone"},
                list : {"empty", "open", "done"}, visible : BOOLEAN,
                age : {7, 8, 15, 16}, warned : BOOLEAN]

Admit ==
    /\ phase = "idle" /\ phase' = "admitted" /\ admissions' = 1
    /\ UNCHANGED <<facts, draft, frozen, delivered, head>>
Prepare ==
    /\ phase = "admitted" /\ phase' = "prepared"
    /\ draft' = [snapshot |-> facts, group |-> Due(facts)]
    /\ UNCHANGED <<facts, frozen, delivered, head, admissions>>
Refresh ==
    /\ phase \in {"idle", "admitted", "prepared"}
    /\ facts.window < 2
    /\ facts' \in {[facts EXCEPT !.window = @ + 1, !.visible = FALSE],
                  [facts EXCEPT !.list = "empty", !.age = 0, !.warned = FALSE],
                  [facts EXCEPT !.clock = "elapsed"]}
    /\ UNCHANGED <<phase, draft, frozen, delivered, head, admissions>>
Cancel ==
    /\ phase = "prepared" /\ phase' = "idle" /\ admissions' = 0
    /\ draft' = <<>> /\ head' = head
    /\ UNCHANGED <<facts, frozen, delivered>>
Commit ==
    /\ phase = "prepared" /\ draft.snapshot = facts
    /\ phase' = "started" /\ frozen' = draft /\ delivered' = draft.group
    /\ head' = head + 1
    /\ UNCHANGED <<facts, draft, admissions>>
Retry ==
    /\ phase = "started" /\ phase' = "retried" /\ delivered' = frozen.group
    /\ head' = head /\ UNCHANGED <<facts, draft, frozen, admissions>>
ReplaceWindow ==
    /\ phase \in {"started", "retried"} /\ facts.window < 2
    /\ facts' = [facts EXCEPT !.window = @ + 1, !.visible = FALSE]
    /\ phase' = "started"
    /\ frozen' = [snapshot |-> facts', group |-> Due(facts')]
    /\ delivered' = frozen'.group
    /\ UNCHANGED <<draft, head, admissions>>
Next == ReplaceWindow \/ Admit \/ Prepare \/ Refresh \/ Cancel \/ Commit \/ Retry
Spec == Init /\ [][Next]_vars

Started == phase \in {"started", "retried"}
Passive == phase = "idle" \/ admissions = 1
CommittedOnce == head = (IF Started THEN 1 ELSE 0)
Current == Started => frozen.snapshot = facts
Reuse == phase = "retried" => delivered = frozen.group
Time == Started => (delivered.time = (facts.clock # "recent" \/ facts.window # 0))
Todo == Started =>
    (delivered.todo = (~facts.visible /\
        CASE facts.list = "empty" -> FALSE
          [] facts.window # 0 /\ facts.list # "empty" -> TRUE
          [] facts.window = 0 /\ facts.list = "open" -> facts.age > 7
          [] facts.window = 0 /\ facts.list = "done" -> (~facts.warned \/ facts.age > 15)))
=============================================================================
