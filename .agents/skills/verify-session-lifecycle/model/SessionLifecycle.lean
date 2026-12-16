import Std

namespace SessionLifecycle

/-- A frozen workset tracks distinct removals. A retry of an absent
allocation leaves both counters unchanged. -/
inductive Cleanup (size : Nat) : Nat → Nat → Bool → Prop
  | pending : Cleanup size size 0 false
  | confirm {left done} : Cleanup size left done false → Cleanup size left done true
  | unlink {left done} : Cleanup size (left + 1) done true →
      Cleanup size left (done + 1) true
  | retry {left done} : Cleanup size left done true → Cleanup size left done true

theorem frozen_work {size left done confirmed}
    (h : Cleanup size left done confirmed) :
    left + done = size ∧ (confirmed = false → done = 0) := by
  induction h with
  | pending => simp
  | confirm _ ih => exact ⟨ih.1, by simp⟩
  | unlink _ ih => exact ⟨by omega, by simp⟩
  | retry _ ih => exact ih

#print axioms frozen_work
end SessionLifecycle
