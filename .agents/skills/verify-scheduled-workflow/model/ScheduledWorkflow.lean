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

inductive Admission where
  | wait | prepare | recover

def onWake (claimed : Bool) (retryAfter : Option Nat) (now : Nat) : Admission :=
  if claimed then .recover
  else match retryAfter with
    | none => .prepare
    | some deadline => if deadline ≤ now then .prepare else .wait

theorem recovery_only (retryAfter : Option Nat) (now : Nat) :
    onWake true retryAfter now = .recover := by
  rfl

theorem retry_eligibility (deadline now : Nat) :
    onWake false (some deadline) now = if now < deadline then .wait else .prepare := by
  by_cases h : now < deadline
  · simp [onWake, h, Nat.not_le.mpr h]
  · simp [onWake, h, Nat.le_of_not_lt h]

#print axioms recovery_only
#print axioms retry_eligibility
end ScheduledWorkflow
