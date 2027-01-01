--------------------------- MODULE Follow ---------------------------
EXTENDS Naturals, Sequences
CONSTANT Limit
VARIABLES db, staged, listeners, tail, pin, shown, read
writer == <<db, staged>>
view == <<listeners, tail, pin, shown, read>>
vars == <<writer, view>>
Last(s) == SubSeq(s, IF Len(s) > 2 THEN Len(s) - 1 ELSE 1, Len(s))
Window(s,c) == Last(SubSeq(s,1,c))
Cold == /\ listeners = 0 /\ pin = 0 /\ tail = <<>> /\ shown = <<>> /\ read = 0
Detach == /\ listeners' = 0 /\ pin' = 0 /\ tail' = <<>> /\ shown' = <<>> /\ read' = 0
Init == /\ db = <<>> /\ staged = <<>> /\ Cold
Stage ==
    /\ staged = <<>> /\ Len(db) < Limit
    /\ staged' \in {<<1>>, <<2,3>>}
    /\ Len(db) + Len(staged') <= Limit
    /\ UNCHANGED <<db,view>>
Commit ==
    /\ staged # <<>> /\ db' = db \o staged /\ staged' = <<>>
    /\ tail' = IF listeners = 0 THEN <<>> ELSE Last(tail \o staged)
    /\ UNCHANGED <<listeners,pin,shown,read>>
Abort == /\ staged # <<>> /\ staged' = <<>> /\ UNCHANGED <<db,view>>
Crash == /\ db' = db /\ staged' = <<>> /\ Detach
Join ==
    /\ listeners < 2 /\ listeners' = listeners + 1
    /\ IF listeners = 0
          THEN /\ pin' = Len(db) /\ shown' = Last(db) /\ read' = 1
          ELSE /\ UNCHANGED <<pin,shown>> /\ read' = 0
    /\ UNCHANGED <<tail,writer>>
Leave ==
    /\ listeners > 0
    /\ IF listeners = 1 THEN Detach
          ELSE /\ listeners' = listeners - 1 /\ UNCHANGED <<tail,pin,shown,read>>
    /\ UNCHANGED writer
\* A target can lag the writer when publication is coalesced.
Follow(c) ==
    LET base == Len(db) - Len(tail) IN
    /\ listeners > 0 /\ c \in pin..Len(db) /\ pin' = c
    /\ IF pin < base
          THEN /\ shown' = Window(db,c) /\ read' = 1
          ELSE /\ shown' = Last(shown \o SubSeq(tail,pin-base+1,c-base)) /\ read' = 0
    /\ UNCHANGED <<writer,listeners,tail>>
Observe == Join \/ Leave \/ (\E c \in 0..Limit : Follow(c))
Next == Stage \/ Commit \/ Abort \/ Crash \/ Observe
Exact == pin <= Len(db) /\ shown = Window(db,pin)
Suffix == Len(tail) <= Len(db) /\ tail = SubSeq(db,Len(db)-Len(tail)+1,Len(db))
Released == listeners = 0 => Cold
Passive == [][Observe => UNCHANGED writer]_vars
Atomic == [][(Stage \/ Abort) => UNCHANGED <<db,view>>]_vars
Reset == [][Crash => (db' = db /\ Detach)]_vars
Shared == [][(listeners > 0 /\ Join) => (read' = 0 /\ UNCHANGED <<pin,shown,tail>>)]_vars
Incremental == [][(listeners > 0 /\ (\E c \in 0..Limit : Follow(c))
                     /\ Len(db) <= pin+2) => read' = 0]_vars
=======================================================================
