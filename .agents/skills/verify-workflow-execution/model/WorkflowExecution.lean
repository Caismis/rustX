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
end WorkflowExecution
