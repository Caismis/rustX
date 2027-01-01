--------------------------- MODULE Released ---------------------------
EXTENDS Naturals, Sequences
VARIABLES held, saved, indexed, pin, shown, outcome, consumed
writer == <<held,saved,outcome,consumed>>
reader == <<indexed,pin,shown>>
vars == <<writer,reader>>
First(n) == [i \in 1..n |-> i]
Init == /\ held = <<>> /\ saved = <<>> /\ indexed = <<>>
        /\ pin = 0 /\ shown = <<>> /\ outcome = "open" /\ consumed = <<>>
Release == /\ Len(held) < 4
           /\ held' = Append(held, Len(held)+1)
           /\ UNCHANGED <<saved,reader,outcome,consumed>>
Read(c) ==
    /\ c \in 0..Len(held)
    /\ indexed' = indexed \o SubSeq(held, Len(indexed)+1, c)
    /\ pin' = c /\ shown' = SubSeq(indexed', 1, c)
    /\ UNCHANGED writer
Checkpoint ==
    /\ Len(saved) < Len(held)
    /\ saved' = saved \o SubSeq(held, Len(saved)+1, Len(held))
    /\ UNCHANGED <<held,reader,outcome,consumed>>
Finish(kind) ==
    /\ outcome' = kind
    /\ consumed' = IF kind = "crash" THEN saved ELSE held
    /\ UNCHANGED <<held,saved,reader>>
Fail == /\ outcome = "open" /\ outcome' = "retry" /\ UNCHANGED <<held,saved,reader,consumed>>
Next == /\ outcome \in {"open","retry"}
        /\ Fail \/ Release \/ Checkpoint \/ (\E c \in 0..4 : Read(c))
           \/ (\E k \in {"success","abort","crash"} : Finish(k))
Exact == /\ indexed = First(Len(indexed)) /\ Len(indexed) <= Len(held)
         /\ shown = First(pin) /\ saved = First(Len(saved))
Result == outcome \in {"success","abort","crash"} =>
          consumed = IF outcome = "crash" THEN First(Len(saved)) ELSE First(Len(held))
Passive == [][(\E c \in 0..4 : Read(c)) => UNCHANGED writer]_vars
Cadence == [][(\E c \in 0..4 : Read(c)) =>
              Len(indexed') = (IF pin' > Len(indexed) THEN pin' ELSE Len(indexed))]_vars
Retry == [][Checkpoint => saved' = held]_vars
Rollback == [][Fail => UNCHANGED <<held,saved,consumed>>]_vars
Lazy == [][Release => UNCHANGED reader]_vars
=======================================================================
