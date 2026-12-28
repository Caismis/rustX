namespace WorkflowComposition

def ready (checked total : Nat) (missing : Bool) :=
  decide (checked = total) && !missing

theorem whole_graph (checked total : Nat) (missing : Bool)
    (h : ready checked total missing = true) :
    checked = total ∧ missing = false := by
  simpa [ready] using h

#print axioms whole_graph

def admit (steps agents maxSteps maxAgents : Nat) (agent : Bool) :=
  if steps < maxSteps ∧ (agent = false ∨ agents < maxAgents) then
    (steps + 1, if agent then agents + 1 else agents)
  else (steps, agents)

theorem exhausted_sibling (s a limit : Nat) :
    admit s a limit a true = (s, a) := by
  simp [admit]

theorem leaf_charge (s a limit cap : Nat) (h : s < limit) :
    admit s a limit cap false = (s + 1, a) := by
  simp [admit, h]

inductive Status where
  | success | timeout | unknown

def resolve (saved : Option Status) (unknown deadline : Bool) : Status :=
  match saved with
  | some result => result
  | none => if unknown then .unknown else if deadline then .timeout else .success

theorem guard_failure (deadline : Bool) :
    resolve none true deadline = .unknown := by
  cases deadline <;> rfl

#print axioms exhausted_sibling
#print axioms leaf_charge
#print axioms guard_failure
end WorkflowComposition
