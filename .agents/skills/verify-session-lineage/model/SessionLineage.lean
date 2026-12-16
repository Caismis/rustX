import Std

namespace SessionLineage

/-- Remapping a retained prefix cannot introduce references from later
messages, even if the source subsequently grows. -/
def materialize {α β : Type} (copy : α → β) (records : List α) (cut : Nat) :=
  (records.take cut).map copy

theorem frozen_prefix {α β : Type} (copy : α → β) (kept later : List α) :
    materialize copy (kept ++ later) kept.length = kept.map copy := by
  unfold materialize
  induction kept with
  | nil => simp
  | cons _ _ ih => simp [ih]

#print axioms frozen_prefix
end SessionLineage
