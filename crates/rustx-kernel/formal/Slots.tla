--------------------------- MODULE Slots ---------------------------
EXTENDS Naturals, Sequences
\* One validated Tools owner. Mixed covers answer identity, Recovery checks
\* read authorization. "read" means all three replay predicates hold.
\* "direct" starts before registration of a native wait. No wait is created
\* in this slice. An approval answer closes the wait and grants only RAM.
VARIABLES kind, fact, ram, effects, lost, reason, staged, rows, task
vars == <<kind,fact,ram,effects,lost,reason,staged,rows,task>>
I == 1..2
Both(v) == [i \in I |-> v]
Init ==
    /\ kind \in {<<"write","write">>, <<"direct","read">>, <<"read","write">>}
    /\ fact = Both("new") /\ ram = Both("idle") /\ effects = Both(0)
    /\ lost = FALSE /\ reason = "resume"
    /\ staged = <<>> /\ rows = <<>> /\ task = "Tools"

Live == task = "Tools" /\ staged = <<>> /\ reason = "resume"
Move(i,f,r) ==
    /\ fact' = [fact EXCEPT ![i] = f] /\ ram' = [ram EXCEPT ![i] = r]
    /\ UNCHANGED <<kind,effects,lost,reason,staged,rows,task>>
Ask(i) == Live /\ ~lost /\ fact[i] = "new" /\ Move(i,"waiting","idle")
Approve(i) == Live /\ fact[i] = "waiting" /\ Move(i,"closed","grant")
Start(i) ==
    /\ Live /\ ((~lost /\ fact[i] = "new") \/ ram[i] = "grant")
    /\ Move(i,"started","running")
Execute(i) ==
    /\ Live /\ fact[i] = "started"
    /\ (ram[i] = "running" \/ (ram[i] = "idle" /\ kind[i] = "read"))
    /\ ram' = [ram EXCEPT ![i] = IF lost THEN "later" ELSE "original"]
    /\ effects' = [effects EXCEPT ![i] = IF kind[i] = "read" THEN 1 ELSE @+1]
    /\ UNCHANGED <<kind,fact,lost,reason,staged,rows,task>>

Known(v) == v \in {"original","later"}
Ready(i) ==
    \/ Known(fact[i]) \/ Known(ram[i])
    \/ (lost /\ ram[i] = "idle" /\ (fact[i] \in {"new","closed"} \/
                (fact[i] = "started" /\ kind[i] # "read")))
Sibling(i) ==
    /\ Live /\ Known(ram[i]) /\ ~Ready(3-i)
    /\ Move(i,ram[i],"idle")

\* Crash and reclaim, optionally after stop or loss of eligibility.
\* A torn transaction rolls back. Stop is sticky across repeated cuts.
Cut ==
    /\ task = "Tools"
    /\ lost' = TRUE /\ ram' = Both("idle") /\ staged' = <<>>
    /\ reason' \in (IF reason = "resume" THEN {"resume","stop","displaced"} ELSE {reason})
    /\ UNCHANGED <<kind,fact,effects,rows,task>>
Value(i) ==
    CASE Known(fact[i]) -> fact[i]
      [] Known(ram[i]) -> ram[i]
      [] fact[i] = "started" -> "unknown"
      [] OTHER -> "cancel"
Stage ==
    /\ task = "Tools" /\ staged = <<>>
    /\ (reason # "resume" \/ (\A i \in I : Ready(i)))
    /\ staged' = [i \in I |-> <<i,Value(i)>>]
    /\ UNCHANGED <<kind,fact,ram,effects,lost,reason,rows,task>>
Publish ==
    /\ staged # <<>>
    /\ rows' = staged /\ staged' = <<>>
    /\ task' = IF reason = "resume" THEN "AfterTools"
               ELSE IF reason = "stop" THEN "AttemptCancelled" ELSE "AttemptFailed"
    /\ UNCHANGED <<kind,fact,ram,effects,lost,reason>>
Drive == Stage \/ Publish \/
         (\E i \in I : Ask(i) \/ Approve(i) \/ Start(i) \/ Execute(i) \/ Sibling(i))
Spec == Init /\ [][Drive \/ Cut]_vars /\ WF_vars(Drive)

Once == \A i \in I : effects[i] <= 1
Atomic == (task = "Tools" /\ rows = <<>>) \/ (task # "Tools" /\ Len(rows) = 2)
Ordered == \A i \in DOMAIN rows : rows[i][1] = i
Result == \A i \in DOMAIN rows :
    /\ (Known(fact[i]) => rows[i][2] = fact[i])
    /\ (fact[i] \in {"new","waiting","closed"} => rows[i][2] = "cancel")
    /\ (fact[i] = "started" =>
         IF reason # "resume" \/ ram[i] = "idle" THEN rows[i][2] = "unknown"
         ELSE rows[i][2] = ram[i])
Read == \A i \in I : task = "AfterTools" /\ kind[i] = "read" /\ fact[i] = "started"
                      => Known(rows[i][2])
Stopped == reason # "resume" =>
    /\ ram = Both("idle")
    /\ task \in {"Tools",IF reason = "stop" THEN "AttemptCancelled" ELSE "AttemptFailed"}
Permit == [][\A i \in I : Execute(i) =>
    reason = "resume" /\ (ram[i] = "running" \/ kind[i] = "read")]_vars
Early == [][\A i \in I : Sibling(i) => fact'[i] = ram[i]]_vars
Stable == [][(rows # <<>> => UNCHANGED rows) /\
            (Cut => UNCHANGED <<fact,effects,rows,task>>) /\
            (\A i \in I : Known(fact[i]) => fact'[i] = fact[i])]_vars
\* Assuming finitely many cuts and an eventual answer to each open wait.
Progress == (<>[][~Cut]_vars) => <>(task # "Tools")
=======================================================================
