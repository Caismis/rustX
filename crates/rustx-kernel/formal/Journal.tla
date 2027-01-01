------------------------- MODULE Journal -------------------------
EXTENDS Naturals, Sequences, FiniteSets
VARIABLES through, headers, seen, reads, misses
vars == <<through, headers, seen, reads, misses>>
Init == /\ through = 0 /\ headers = <<>> /\ seen = <<>>
        /\ reads = 0 /\ misses = 0

Push(i) == Append(IF Len(headers) = 2 THEN Tail(headers) ELSE headers, i)
Write(accepted, committed, observed) ==
    /\ through < 5
    /\ through' = IF accepted /\ committed THEN through+1 ELSE through
    /\ headers' = IF accepted /\ committed /\ observed THEN Push(through+1) ELSE headers
    /\ UNCHANGED <<seen, reads, misses>>

slot == Len(seen)+1
Hit == Len(headers) > 0 /\ Head(headers) = slot
Drain ==
    /\ slot <= through
    /\ seen' = Append(seen, IF Hit THEN Head(headers) ELSE slot)
    /\ headers' = IF Hit THEN Tail(headers) ELSE headers
    /\ reads' = IF Hit THEN reads ELSE reads+1
    /\ misses' = IF slot \in {headers[i] : i \in DOMAIN headers} THEN misses ELSE misses+1
    /\ UNCHANGED through
Next == Drain \/ (\E a,c,o \in BOOLEAN : Write(a,c,o))
Released == \A i \in DOMAIN headers : Len(seen) < headers[i] /\ headers[i] <= through
Ordered == Len(seen) <= through /\ \A i \in DOMAIN seen : seen[i] = i
Exact == reads = misses
Independent == through < 5 => \A o \in BOOLEAN : ENABLED Write(TRUE,TRUE,o)
Passive == [][Drain => through' = through]_vars

\* Even slots need one additional lookup. Check every older cut after writes.
Sources == [i \in 1..through |-> i]
First(c,n) == IF c > n THEN c-n+1 ELSE 1
Selected(c,n) == SubSeq(Sources, First(c,n), c)
Project(s) == [i \in DOMAIN s |-> 2*s[i]]
Snapshot == \A c \in 0..through, n \in 0..3 :
    Project(Selected(c,n)) = SubSeq([i \in 1..c |-> 2*i], First(c,n), c)
RECURSIVE Visits(_)
Visits(s) == IF s = <<>> THEN 0 ELSE 1 + ((Head(s)+1)%2) + Visits(Tail(s))
Work == \A c \in 0..through, n \in 0..3 :
    LET s == Selected(c,n) IN
    Visits(s) <= n + Cardinality({i \in DOMAIN s : s[i]%2 = 0})
=================================================================
