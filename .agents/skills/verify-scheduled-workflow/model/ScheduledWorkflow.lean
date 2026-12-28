namespace ScheduledWorkflow

def accept (saved : Option Nat) (candidate : Nat) :=
  match saved with
  | some id => some id
  | none => some candidate

theorem stable_retry (saved : Option Nat) (first retry : Nat) :
    accept (accept saved first) retry = accept saved first := by
  cases saved <;> simp [accept]

def canSettle (finished unknown : Bool) (pending : Nat) :=
  (finished || unknown) && pending == 0

theorem missing_proof (finished unknown : Bool) (remaining : Nat) :
    canSettle finished unknown (remaining + 1) = false := by
  cases finished <;> cases unknown <;> simp [canSettle]

#print axioms stable_retry
#print axioms missing_proof
def claim (saved current : Nat) (accepted : Bool) :=
  accepted && saved == current

theorem stale_pin (saved current : Nat) (accepted : Bool) (h : saved ≠ current) :
    claim saved current accepted = false := by
  cases accepted <;> simp [claim, h]

#print axioms stale_pin
end ScheduledWorkflow
