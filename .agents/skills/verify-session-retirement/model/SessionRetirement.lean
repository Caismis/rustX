namespace SessionRetirement

universe u

inductive Owner (Id : Type u) where
  | foreground (turn : Id)
  | bash (job : Id)
  | workflowChild (activation : Id)
  | childJob (agent job : Id)
  | auxiliary (call : Id)
  deriving DecidableEq

inductive Event (Id : Type u) where
  | cancel (owner : Owner Id)
  | join (owner : Owner Id)
  deriving DecidableEq

variable {Id : Type u}

def remaining [DecidableEq Id] (pending : List (Owner Id)) : Event Id → List (Owner Id)
  | .cancel _ => pending
  | .join settled => pending.filter (· != settled)

theorem pending_exact [DecidableEq Id] (events : List (Event Id))
    (pending : List (Owner Id)) (owner : Owner Id) :
    owner ∈ events.foldl remaining pending ↔ owner ∈ pending ∧ Event.join owner ∉ events := by
  induction events generalizing pending with
  | nil => simp
  | cons event events ih =>
    cases event with
    | cancel other => simp [remaining, ih]
    | join other => simp [remaining, ih, and_assoc]

theorem retire_requires_every_join [DecidableEq Id] (events : List (Event Id))
    (pending : List (Owner Id)) (retired : events.foldl remaining pending = []) :
    ∀ owner ∈ pending, Event.join owner ∈ events := by
  intro owner admitted
  have clear : events.foldl remaining pending = [] := retired
  apply Decidable.byContradiction
  intro missing
  have still := (pending_exact events pending owner).mpr ⟨admitted, missing⟩
  simp [clear] at still

#print axioms pending_exact
#print axioms retire_requires_every_join
end SessionRetirement
