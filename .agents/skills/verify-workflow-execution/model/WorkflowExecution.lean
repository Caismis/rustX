namespace WorkflowExecution

inductive Decision where
  | pending | cancelled | completed
  deriving DecidableEq

def decideOnce (current proposal : Decision) :=
  if current = .pending then proposal else current

theorem first_wins (current first later : Decision) (h : first ≠ .pending) :
    decideOnce (decideOnce current first) later = decideOnce current first := by
  cases current <;> simp [decideOnce, h]

def publish (live reports : Nat) :=
  if live = 0 ∧ reports = 0 then reports + 1 else reports

theorem publish_once (live reports : Nat) (h : reports ≤ 1) :
    publish live reports ≤ 1 ∧ (reports < publish live reports → live = 0) := by
  cases live <;> cases reports <;> simp_all [publish]

#print axioms first_wins
#print axioms publish_once
def correct (used : Nat) :=
  if used = 0 then used + 1 else used

theorem one_correction (used : Nat) :
    correct (correct used) = correct used := by
  cases used <;> simp [correct]

#print axioms one_correction
def correctionIfLive (remaining used : Nat) :=
  if remaining = 0 then used else correct used

theorem expiry_stops_correction (used : Nat) :
    correctionIfLive 0 used = used := by
  simp [correctionIfLive]

#print axioms expiry_stops_correction
end WorkflowExecution
