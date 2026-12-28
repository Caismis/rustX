namespace SettingsReset

inductive Outcome where
  | done | rejected | unknown | conflict
  deriving DecidableEq

def retry (xs : List (Nat × Outcome)) : List Nat :=
  xs.filterMap fun (id, result) => if result = .rejected then some id else none

theorem retry_exact (id : Nat) (xs : List (Nat × Outcome)) :
    id ∈ retry xs ↔ (id, .rejected) ∈ xs := by
  simp [retry]
  constructor
  · rintro ⟨a, b, h, rfl, rfl⟩
    exact h
  · intro h
    exact ⟨id, .rejected, h, rfl, rfl⟩

#print axioms retry_exact

inductive Definition where
  | absent | invalid | paused | ready | unreadable
  deriving DecidableEq

inductive Effective where
  | user | workspace | unavailable
  deriving DecidableEq

def resolve : Definition → Effective
  | .absent => .user
  | .ready => .workspace
  | _ => .unavailable

theorem shadow_safety (project : Definition) :
    resolve project = .user ↔ project = .absent := by
  cases project <;> simp [resolve]

#print axioms shadow_safety
end SettingsReset
