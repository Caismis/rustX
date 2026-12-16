-------------------------- MODULE SessionRetirement --------------------------
EXTENDS Naturals

Owners == {"foreground", "bash", "workflowChild", "childJob", "btw"}
VARIABLES phase, loaded, admitted, requested, joined
vars == <<phase, loaded, admitted, requested, joined>>
Pending == admitted \ joined

Init ==
  /\ phase = "open"
  /\ loaded = FALSE
  /\ admitted = {}
  /\ requested = {}
  /\ joined = {}

Load ==
  /\ phase = "open"
  /\ ~loaded
  /\ loaded' = TRUE
  /\ UNCHANGED <<phase, admitted, requested, joined>>

Admit(o) ==
  /\ loaded
  /\ phase \in {"open", "fenced"}
  /\ o \notin admitted
  /\ o = "childJob" => "workflowChild" \in Pending
  /\ o = "bash" => "foreground" \in Pending
  /\ admitted' = admitted \cup {o}
  /\ UNCHANGED <<phase, loaded, requested, joined>>

Advance(before, after) ==
  /\ phase = before
  /\ phase' = after
  /\ UNCHANGED <<loaded, admitted, requested, joined>>

Fence == Advance("open", "fenced")
CloseRuntime ==
  /\ phase = "fenced"
  /\ phase' = "draining"
  /\ requested' = requested \cup (Pending \cap {"foreground"})
  /\ UNCHANGED <<loaded, admitted, joined>>

Cancel(o) ==
  /\ phase = "draining"
  /\ o \in Pending \ requested
  /\ requested' = requested \cup {o}
  /\ UNCHANGED <<phase, loaded, admitted, joined>>

Settle(o) ==
  /\ o \in Pending
  /\ joined' = joined \cup {o}
  /\ UNCHANGED <<phase, loaded, admitted, requested>>

ReleaseWriter ==
  /\ Pending = {}
  /\ Advance("draining", "retired")

CommitDeletion == Advance("retired", "deleted")
Progress == CloseRuntime \/ (\E o \in Owners : Cancel(o)) \/ (\E o \in Owners : Settle(o)) \/ ReleaseWriter \/ CommitDeletion
Next == Load \/ Fence \/ (\E o \in Owners : Admit(o)) \/ Progress
Spec == Init /\ [][Next]_vars /\ WF_vars(Progress)

NoLoadAfterFence == [][(phase # "open" => UNCHANGED loaded)]_vars
AdmissionClosed == [][(phase \in {"draining", "retired", "deleted"} => UNCHANGED admitted)]_vars
PromotionRequiresLiveTurn ==
  [][(("bash" \in admitted' \ admitted) => "foreground" \in Pending)]_vars
AllOwnersJoined == phase \in {"retired", "deleted"} => admitted \subseteq joined
ChildJobRequiresOwner == "childJob" \in admitted => "workflowChild" \in admitted
RetirementProgress == (phase = "fenced") ~> (phase = "deleted")
=============================================================================
