------------------------- MODULE SubagentLifecycle -------------------------
EXTENDS Naturals

CONSTANT MaxActivation
Activation == 1..MaxActivation
Phases == {"fresh", "reserved", "committing", "durable", "starting", "running",
           "recoveryRollback", "recoveryTerminal", "released"}
BeforeGate == {"reserved", "committing", "durable", "starting"}
Cancellable == BeforeGate \cup {"running"}
Recovering == {"recoveryRollback", "recoveryTerminal"}

VARIABLES phase, last, owned, started, cancelled, beforeGateCancel,
          nativeProof, released, target, interrupted, drainCut
vars == <<phase, last, owned, started, cancelled, beforeGateCancel,
          nativeProof, released, target, interrupted, drainCut>>

Init ==
  /\ phase = [a \in Activation |-> IF a = 1 THEN "starting" ELSE "fresh"]
  /\ last = 1
  /\ owned = {1}
  /\ started = {}
  /\ cancelled = {}
  /\ beforeGateCancel = {}
  /\ nativeProof = {}
  /\ released = {}
  /\ target = 0
  /\ interrupted = {}
  /\ drainCut = 0

Reserve ==
  /\ drainCut = 0
  /\ last < MaxActivation
  /\ last \in released
  /\ last' = last + 1
  /\ phase' = [phase EXCEPT ![last + 1] = "reserved"]
  /\ UNCHANGED <<owned, started, cancelled, beforeGateCancel,
                 nativeProof, released, target, interrupted, drainCut>>

BeginOwnership(a) ==
  /\ phase[a] = "reserved"
  /\ a \notin cancelled
  /\ phase' = [phase EXCEPT ![a] = "committing"]
  /\ UNCHANGED <<last, owned, started, cancelled, beforeGateCancel,
                 nativeProof, released, target, interrupted, drainCut>>

CommitOwnership(a) ==
  /\ phase[a] = "committing"
  /\ owned' = owned \cup {a}
  /\ phase' = [phase EXCEPT ![a] = "durable"]
  /\ UNCHANGED <<last, started, cancelled, beforeGateCancel,
                 nativeProof, released, target, interrupted, drainCut>>

PublishOwnership(a) ==
  /\ phase[a] = "durable"
  /\ phase' = [phase EXCEPT ![a] = "starting"]
  /\ UNCHANGED <<last, owned, started, cancelled, beforeGateCancel,
                 nativeProof, released, target, interrupted, drainCut>>

ReleaseGate(a) ==
  /\ phase[a] = "starting"
  /\ phase' = [phase EXCEPT ![a] = "running"]
  /\ started' = IF a \in cancelled THEN started ELSE started \cup {a}
  /\ UNCHANGED <<last, owned, cancelled, beforeGateCancel,
                 nativeProof, released, target, interrupted, drainCut>>

BindInterrupt ==
  /\ target = 0
  /\ interrupted = {}
  /\ phase[last] \in Cancellable
  /\ target' = last
  /\ UNCHANGED <<phase, last, owned, started, cancelled, beforeGateCancel,
                 nativeProof, released, interrupted, drainCut>>

ApplyInterrupt ==
  /\ target # 0
  /\ LET recipient == target IN
       /\ interrupted' = IF phase[recipient] \in Cancellable THEN {<<target, recipient>>} ELSE {}
       /\ cancelled' = IF interrupted' = {} THEN cancelled ELSE cancelled \cup {recipient}
       /\ beforeGateCancel' = IF phase[recipient] \in BeforeGate
                              THEN beforeGateCancel \cup {recipient} ELSE beforeGateCancel
  /\ target' = 0
  /\ UNCHANGED <<phase, last, owned, started, nativeProof, released, drainCut>>

CloseAdmission ==
  /\ drainCut = 0
  /\ drainCut' = last
  /\ UNCHANGED <<phase, last, owned, started, cancelled, beforeGateCancel,
                 nativeProof, released, target, interrupted>>

DrainCancel ==
  /\ drainCut # 0
  /\ phase[last] \in Cancellable
  /\ last \notin cancelled
  /\ cancelled' = cancelled \cup {last}
  /\ beforeGateCancel' = IF phase[last] \in BeforeGate
                         THEN beforeGateCancel \cup {last} ELSE beforeGateCancel
  /\ UNCHANGED <<phase, last, owned, started, nativeProof, released,
                 target, interrupted, drainCut>>

FinishWithProof(a) ==
  /\ phase[a] = "running" \/ (phase[a] = "reserved" /\ a \in cancelled)
  /\ phase' = [phase EXCEPT ![a] = "released"]
  /\ nativeProof' = nativeProof \cup {a}
  /\ released' = released \cup {a}
  /\ UNCHANGED <<last, owned, started, cancelled, beforeGateCancel,
                 target, interrupted, drainCut>>

CrashAndRestore ==
  /\ phase[last] \in Cancellable
  /\ phase' = [phase EXCEPT ![last] =
                 IF last \in owned THEN "recoveryTerminal" ELSE "recoveryRollback"]
  /\ target' = 0
  /\ drainCut' = 0
  /\ UNCHANGED <<last, owned, started, cancelled, beforeGateCancel,
                 nativeProof, released, interrupted>>

AcquireExactProof(a) ==
  /\ phase[a] \in Recovering
  /\ a \notin nativeProof
  /\ nativeProof' = nativeProof \cup {a}
  /\ UNCHANGED <<phase, last, owned, started, cancelled, beforeGateCancel,
                 released, target, interrupted, drainCut>>

PublishRelease(a) ==
  /\ phase[a] \in Recovering
  /\ a \in nativeProof
  /\ phase' = [phase EXCEPT ![a] = "released"]
  /\ released' = released \cup {a}
  /\ UNCHANGED <<last, owned, started, cancelled, beforeGateCancel,
                 nativeProof, target, interrupted, drainCut>>

Next ==
  \/ Reserve \/ BindInterrupt \/ ApplyInterrupt \/ CloseAdmission \/ DrainCancel \/ CrashAndRestore
  \/ \E a \in Activation:
       BeginOwnership(a) \/ CommitOwnership(a) \/ PublishOwnership(a) \/ ReleaseGate(a)
       \/ FinishWithProof(a) \/ AcquireExactProof(a) \/ PublishRelease(a)

TypeOK ==
  /\ phase \in [Activation -> Phases]
  /\ last \in Activation
  /\ owned \subseteq Activation
  /\ started \subseteq Activation
  /\ cancelled \subseteq Activation
  /\ beforeGateCancel \subseteq Activation
  /\ nativeProof \subseteq Activation
  /\ released \subseteq Activation
  /\ target \in 0..MaxActivation
  /\ interrupted \subseteq Activation \X Activation
  /\ drainCut \in 0..MaxActivation

StartRequiresOwnership == started \subseteq owned
CancelledGateSkipsDelegate == started \cap beforeGateCancel = {}
InterruptKeepsCapturedActivation == \A pair \in interrupted: pair[1] = pair[2]
ResumeRequiresRelease == \A earlier \in 1..(last - 1): earlier \in released
ReleaseRequiresExactProof == released \subseteq nativeProof
DrainClosesAdmission == drainCut = 0 \/ drainCut = last
=============================================================================
