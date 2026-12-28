------------------------- MODULE SubagentLifecycle -------------------------
EXTENDS Naturals

CONSTANT MaxActivation
Activation == 1..MaxActivation
Phases == {"fresh", "reserved", "committing", "durable", "starting", "running",
           "recoveryRollback", "recoveryTerminal", "released"}
BeforeGate == {"reserved", "committing", "durable", "starting"}
Cancellable == BeforeGate \cup {"running"}
Recovering == {"recoveryRollback", "recoveryTerminal"}

VARIABLES pinned, claims, phase, last, owned, started, cancelled, beforeGateCancel,
          nativeProof, released, target, interrupted, drainCut
vars == <<pinned, claims, phase, last, owned, started, cancelled, beforeGateCancel,
          nativeProof, released, target, interrupted, drainCut>>

Init ==
  /\ pinned = {}
  /\ phase = [a \in Activation |-> "fresh"]
  /\ last = 1
  /\ owned = {}
  /\ claims = {}
  /\ started = {}
  /\ cancelled = {}
  /\ beforeGateCancel = {}
  /\ nativeProof = {}
  /\ released = {}
  /\ target = 0
  /\ interrupted = {}
  /\ drainCut = 0

PrepareFirst(candidate) ==
  /\ drainCut = 0
  /\ claims = {}
  /\ claims' = claims \cup {candidate}
  /\ phase' = [phase EXCEPT ![1] = "reserved"]
  /\ UNCHANGED <<pinned, last, owned, started, cancelled, beforeGateCancel,
                 nativeProof, released, target, interrupted, drainCut>>

Reserve ==
  /\ drainCut = 0
  /\ 1 \in owned
  /\ last < MaxActivation
  /\ last \in released
  /\ last' = last + 1
  /\ phase' = [phase EXCEPT ![last + 1] = "reserved"]
  /\ UNCHANGED <<pinned, claims, owned, started, cancelled, beforeGateCancel,
                 nativeProof, released, target, interrupted, drainCut>>

BeginOwnership(a) ==
  /\ phase[a] = "reserved"
  /\ a \notin cancelled
  /\ phase' = [phase EXCEPT ![a] = "committing"]
  /\ UNCHANGED <<pinned, claims, last, owned, started, cancelled, beforeGateCancel,
                 nativeProof, released, target, interrupted, drainCut>>

CommitOwnership(a) ==
  /\ phase[a] = "committing"
  /\ owned' = owned \cup {a}
  /\ phase' = [phase EXCEPT ![a] = "durable"]
  \* For inline requests the same ownership write installs the exact waiter.
  /\ pinned' = pinned \cup {a}
  /\ UNCHANGED <<claims, last, started, cancelled, beforeGateCancel,
                 nativeProof, released, target, interrupted, drainCut>>

PublishOwnership(a) ==
  /\ phase[a] = "durable"
  /\ phase' = [phase EXCEPT ![a] = "starting"]
  /\ UNCHANGED <<pinned, claims, last, owned, started, cancelled, beforeGateCancel,
                 nativeProof, released, target, interrupted, drainCut>>

ReleaseGate(a) ==
  /\ phase[a] = "starting"
  /\ phase' = [phase EXCEPT ![a] = "running"]
  /\ started' = IF a \in cancelled THEN started ELSE started \cup {a}
  /\ UNCHANGED <<pinned, claims, last, owned, cancelled, beforeGateCancel,
                 nativeProof, released, target, interrupted, drainCut>>

BindInterrupt ==
  /\ 1 \in owned /\ phase[1] # "durable"
  /\ target = 0
  /\ interrupted = {}
  /\ phase[last] \in Cancellable
  /\ target' = last
  /\ UNCHANGED <<pinned, claims, phase, last, owned, started, cancelled, beforeGateCancel,
                 nativeProof, released, interrupted, drainCut>>

ApplyInterrupt ==
  /\ target # 0
  /\ LET recipient == target IN
       /\ interrupted' = IF phase[recipient] \in Cancellable THEN {<<target, recipient>>} ELSE {}
       /\ cancelled' = IF interrupted' = {} THEN cancelled ELSE cancelled \cup {recipient}
       /\ beforeGateCancel' = IF phase[recipient] \in BeforeGate
                              THEN beforeGateCancel \cup {recipient} ELSE beforeGateCancel
  /\ target' = 0
  /\ UNCHANGED <<pinned, claims, phase, last, owned, started, nativeProof, released, drainCut>>

CloseAdmission ==
  /\ drainCut = 0
  /\ drainCut' = last
  /\ UNCHANGED <<pinned, claims, phase, last, owned, started, cancelled, beforeGateCancel,
                 nativeProof, released, target, interrupted>>

DrainCancel ==
  /\ drainCut # 0
  /\ phase[last] \in Cancellable
  /\ last \notin cancelled
  /\ cancelled' = cancelled \cup {last}
  /\ beforeGateCancel' = IF phase[last] \in BeforeGate
                         THEN beforeGateCancel \cup {last} ELSE beforeGateCancel
  /\ UNCHANGED <<pinned, claims, phase, last, owned, started, nativeProof, released,
                 target, interrupted, drainCut>>

FinishWithProof(a) ==
  /\ phase[a] = "running" \/ (phase[a] = "reserved" /\ a \in cancelled)
  /\ phase' = [phase EXCEPT ![a] = "released"]
  /\ nativeProof' = nativeProof \cup {a}
  /\ released' = released \cup {a}
  /\ UNCHANGED <<pinned, claims, last, owned, started, cancelled, beforeGateCancel,
                 target, interrupted, drainCut>>

CrashAndRestore ==
  /\ phase[last] \in Cancellable
  /\ phase' = [phase EXCEPT ![last] =
                 IF last \in owned THEN "recoveryTerminal" ELSE "recoveryRollback"]
  /\ target' = 0
  /\ drainCut' = 0
  /\ UNCHANGED <<pinned, claims, last, owned, started, cancelled, beforeGateCancel,
                 nativeProof, released, interrupted>>

AcquireExactProof(a) ==
  /\ phase[a] \in Recovering
  /\ a \notin nativeProof
  /\ nativeProof' = nativeProof \cup {a}
  /\ UNCHANGED <<pinned, claims, phase, last, owned, started, cancelled, beforeGateCancel,
                 released, target, interrupted, drainCut>>

PublishRelease(a) ==
  /\ phase[a] \in Recovering
  /\ a \in nativeProof
  /\ phase' = [phase EXCEPT ![a] = "released"]
  /\ released' = released \cup {a}
  /\ UNCHANGED <<pinned, claims, last, owned, started, cancelled, beforeGateCancel,
                 nativeProof, target, interrupted, drainCut>>

Next ==
  \/ \E candidate \in {"left", "right"} : PrepareFirst(candidate)
  \/ Reserve \/ BindInterrupt \/ ApplyInterrupt \/ CloseAdmission \/ DrainCancel \/ CrashAndRestore
  \/ \E a \in Activation:
       BeginOwnership(a) \/ CommitOwnership(a) \/ PublishOwnership(a) \/ ReleaseGate(a)
       \/ FinishWithProof(a) \/ AcquireExactProof(a) \/ PublishRelease(a)

WaiterBeforeLaunch == started \subseteq pinned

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

ExclusiveName == claims # {"left", "right"}
ResumeRequiresCreation == last = 1 \/ 1 \in owned
StartRequiresOwnership == started \subseteq owned
CancelledGateSkipsDelegate == started \cap beforeGateCancel = {}
InterruptKeepsCapturedActivation == \A pair \in interrupted: pair[1] = pair[2]
ResumeRequiresRelease == \A earlier \in 1..(last - 1): earlier \in released
ReleaseRequiresExactProof == released \subseteq nativeProof
DrainBlocksCreation == [][(drainCut # 0 => UNCHANGED claims)]_vars
DrainClosesAdmission == drainCut = 0 \/ drainCut = last
=============================================================================
