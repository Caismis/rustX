---- MODULE Summary ----
EXTENDS Naturals

CONSTANT Recoveries
VARIABLES phase, source, cursor, accepted, format, left, tail, current, used
vars == <<phase, source, cursor, accepted, format, left, tail, current, used>>
Projection == <<"preview+status", "correction">>
Init == /\ phase = "capture" /\ source = <<>> /\ cursor = 0 /\ accepted = <<>>
        /\ format = "native" /\ left = Recoveries /\ tail = <<>> /\ current = <<>> /\ used = FALSE
Freeze == /\ phase = "capture" /\ phase' = "generating" /\ source' = Projection
          /\ UNCHANGED <<cursor, accepted, format, left, tail, current, used>>
AppendTail == /\ phase \in {"generating", "ready", "granted"} /\ tail = <<>>
              /\ tail' = <<"new user", "assistant", "tool">>
              /\ UNCHANGED <<phase, source, cursor, accepted, format, left, current, used>>
Accept == /\ phase = "generating" /\ cursor < 2
          /\ accepted' = (IF cursor = 0 THEN <<source[1]>> ELSE <<accepted[1], source[2]>>)
          /\ cursor' = cursor+1
          /\ phase' = IF cursor+1 = 2 THEN "ready" ELSE "generating"
          /\ UNCHANGED <<source, format, left, tail, current, used>>
Recover == /\ phase = "generating" /\ left > 0 /\ left' = left-1
           /\ format' \in {format, "prompt"} /\ cursor' = cursor /\ source' = source
           /\ UNCHANGED <<phase, accepted, tail, current, used>>
Fail == /\ phase \in {"generating", "ready"} /\ phase' = "failed"
        /\ UNCHANGED <<source, cursor, accepted, format, left, tail, current, used>>
Cancel == /\ phase \in {"generating", "ready"} /\ phase' = "cancelled"
          /\ UNCHANGED <<source, cursor, accepted, format, left, tail, current, used>>
Grant == /\ phase = "ready" /\ phase' = "granted"
         /\ UNCHANGED <<source, cursor, accepted, format, left, tail, current, used>>
Install == /\ phase = "granted" /\ phase' = "installed" /\ current' = <<"summary", tail>>
           /\ UNCHANGED <<source, cursor, accepted, format, left, tail, used>>
Start == /\ phase = "installed" /\ phase' = "started" /\ used' = TRUE
         /\ UNCHANGED <<source, cursor, accepted, format, left, tail, current>>
Done == /\ phase \in {"failed", "cancelled", "started"} /\ UNCHANGED vars
Next == Freeze \/ AppendTail \/ Accept \/ Recover \/ Fail \/ Cancel \/ Grant \/ Install \/ Start \/ Done
Spec == Init /\ [][Next]_vars
Frozen == phase # "capture" => source = Projection
AcceptedOnly == accepted = [i \in 1..cursor |-> Projection[i]]
Complete == phase \in {"ready", "granted", "installed", "started"} => accepted = Projection
Authorized == (current # <<>>) = (phase \in {"installed", "started"})
TailPreserved == phase \in {"installed", "started"} => current = <<"summary", tail>>
StartedOnly == used = (phase = "started")
Finite == left \in 0..Recoveries /\ (format = "prompt" => left < Recoveries)
====
