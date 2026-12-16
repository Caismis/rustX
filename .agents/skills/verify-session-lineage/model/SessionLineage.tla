---- MODULE SessionLineage ----
EXTENDS Naturals
VARIABLE s

Init ==
    /\ \E kind \in {"fork", "branch"}, side \in {"before", "after"} :
        s = [kind |-> kind, side |-> side, phase |-> "planning",
             seed |-> {}, owned |-> {}, source |-> 1..3, linked |-> {},
             active |-> "original", visible |-> FALSE, authority |-> {}]

\* A resolved message boundary at the second message. Each message
\* references a distinct binary artifact. The third is a later write.
Expected == IF s.side = "before" THEN {1} ELSE {1, 2}

Prepare ==
    /\ s.phase = "planning"
    /\ s' = [s EXCEPT !.phase = "private", !.seed = Expected]

CopyOne ==
    /\ s.phase = "private"
    /\ \E id \in s.seed \ s.owned :
        s' = [s EXCEPT !.owned = @ \cup {id}]

Abort ==
    /\ s.phase = "private"
    /\ s' = [s EXCEPT !.phase = "aborted", !.owned = {}, !.seed = {}]

Publish ==
    /\ s.phase = "private" /\ s.owned = s.seed
    /\ s' = [s EXCEPT !.phase = "published", !.visible = TRUE,
              !.active = IF s.kind = "branch" THEN "newNode" ELSE "original",
              !.authority = {}]

RemoveOriginal ==
    /\ s.visible /\ s.kind = "fork" /\ s.source # {}
    /\ s' = [s EXCEPT !.source = {}]

Next == Prepare \/ CopyOne \/ Abort \/ Publish \/ RemoveOriginal
        \/ (s.phase \in {"published", "aborted"} /\ s' = s)

ExactPrefix == s.visible => s.seed = Expected
AtomicPublication == /\ s.visible = (s.phase = "published")
                     /\ (s.active = "newNode") = (s.visible /\ s.kind = "branch")
                     /\ (s.phase = "aborted" => s.owned = {})
ReadableArtifacts == s.visible => s.owned \cup (s.linked \cap s.source) = s.seed
NoInheritedAuthority == s.visible => s.authority = {}
====
