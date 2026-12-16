import Std

namespace AuxiliaryLifecycle

/-- Count native owners held by a scope. Close fences admission while
existing calls may still join and release their permits. -/
inductive Scope : Nat → Nat → Nat → Bool → Prop
  | initial : Scope 0 0 0 true
  | admit {started joined held} : Scope started joined held true →
      Scope (started + 1) joined (held + 1) true
  | close {started joined held} : Scope started joined held true →
      Scope started joined held false
  | release {started joined held accepting} :
      Scope started joined (held + 1) accepting →
      Scope started (joined + 1) held accepting

theorem owner_accounting {started joined held accepting}
    (history : Scope started joined held accepting) :
    started = joined + held := by
  induction history with
  | initial => rfl
  | admit _ ih => omega
  | close _ ih => exact ih
  | release _ ih => omega

#print axioms owner_accounting
end AuxiliaryLifecycle
