-------------------------- MODULE Publication --------------------------
EXTENDS Naturals
\* One submitted branch key and one independent fork key. Zero means absent.
VARIABLES reserved, hook, calls, node, input, selected, rev, base,
          target, source, query, ack
tree == <<reserved,node,input,selected,rev>>
catalog == <<target,source>>
vars == <<tree,catalog,hook,calls,base,query,ack>>
Init ==
    /\ reserved = FALSE /\ hook = FALSE /\ calls = 0
    /\ node = FALSE /\ input = FALSE /\ selected = FALSE
    /\ rev = 1 /\ base = 1 /\ target = 0 /\ source = 0 /\ query = 0 /\ ack = 0
Reserve ==
    /\ ~reserved /\ reserved' = TRUE /\ hook' = TRUE /\ calls' = calls+1
    /\ UNCHANGED <<node,input,selected,rev,base,catalog,query,ack>>
Submit ==
    /\ (~reserved \/ hook) /\ rev = base /\ rev < 4
    /\ reserved' = TRUE /\ hook' = FALSE /\ node' = TRUE /\ input' = TRUE
    /\ selected' = TRUE /\ rev' = rev+1
    /\ UNCHANGED <<calls,base,catalog,query,ack>>
\* Select a pre-existing sibling, potentially racing a staged SQL update.
Select ==
    /\ rev < 4 /\ selected' = FALSE /\ rev' = rev+1
    /\ UNCHANGED <<reserved,node,input,hook,calls,base,catalog,query,ack>>
Fork ==
    /\ target = 0 /\ target' \in {1,2} /\ source' \in {1,2}
    /\ UNCHANGED <<tree,hook,calls,base,query,ack>>
\* Full ForkSource lookup. A conflict leaves the caller without a target.
Retry(q) ==
    /\ target # 0 /\ query' = q /\ ack' = IF source = q THEN target ELSE 0
    /\ UNCHANGED <<tree,hook,calls,base,catalog>>
Crash ==
    /\ hook' = FALSE /\ base' = rev /\ query' = 0 /\ ack' = 0
    /\ UNCHANGED <<tree,calls,catalog>>
Next == Reserve \/ Submit \/ Select \/ Fork \/ Crash \/ (\E q \in {1,2} : Retry(q))
Receipt == reserved /\ input
Atomic == (node <=> Receipt) /\ (selected => node) /\ (input => reserved)
Private == calls <= 1 /\ (calls > 0 => reserved)
Published == [][(~node /\ node') => (selected' /\ rev = base /\ rev' = rev+1)]_vars
Sealed == [][(reserved /\ ~hook) => (reserved' /\ node' = node)]_vars
Independent == [][(target = 0 /\ target' # 0) => tree' = tree]_vars
Paired == (target = 0) <=> (source = 0)
Matched == ack = (IF query # 0 /\ source = query THEN target ELSE 0)
Recover == [][target # 0 => catalog' = catalog]_vars
=======================================================================
