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

def charge (used limit : Nat) (expired retry : Bool) : Option Nat :=
  if expired then none else if retry then some used
  else if used < limit then some (used + 1) else none

theorem bounded_charge (used limit : Nat) (retry : Bool) (h : used ≤ limit) :
    (charge used limit false retry).getD used ≤ limit := by
  cases retry
  · simp [charge]
    split <;> simp <;> omega
  · exact h

theorem retry_preserves_charge (used limit : Nat) :
    charge used limit false true = some used := by rfl

theorem expiry_refuses_charge (used limit : Nat) (retry : Bool) :
    charge used limit true retry = none := by rfl

def executable (used limit : Nat) (expired : Bool) : Prop :=
  expired = false ∧ used < limit

theorem final_report_only (limit : Nat) (expired : Bool) :
    ¬ executable limit limit expired := by
  simp [executable]

#print axioms bounded_charge
#print axioms retry_preserves_charge
#print axioms expiry_refuses_charge
#print axioms final_report_only
end ExecutionOwnership
