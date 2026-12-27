namespace ExecutionOwnership

inductive Access (owner : Nat) : Nat → Option Nat → Prop
  | root (epoch) : Access owner epoch none
  | own (epoch) : Access owner epoch (some owner)
  | resume {epoch caller} : Access owner epoch caller → Access owner (epoch+1) caller

theorem isolation {owner epoch caller} (h : Access owner epoch caller) :
    caller = none ∨ caller = some owner := by
  induction h with
  | root => exact Or.inl rfl
  | own => exact Or.inr rfl
  | resume _ ih => exact ih

inductive Run : Bool → Bool → Prop
  | direct (background) : Run background false
  | dispatch : Run true true

theorem privateShell {job} (h : Run false job) : job = false := by
  cases h
  rfl

#print axioms privateShell
#print axioms isolation
end ExecutionOwnership
