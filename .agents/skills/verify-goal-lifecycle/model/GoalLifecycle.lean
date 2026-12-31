import Std

namespace GoalLifecycle

/-- Atomic admission records one fresh stable message ID. Replaying an
already accepted ID leaves the committed history intact. -/
inductive History : List Nat → Nat → Prop
  | empty : History [] 0
  | admit {ids used id} : History ids used → id ∉ ids → History (id :: ids) (used + 1)
  | replay {ids used id} : History ids used → id ∈ ids → History ids used

theorem distinct_consumption {ids used} (h : History ids used) :
    ids.Nodup ∧ used = ids.length := by
  induction h with
  | empty => simp
  | admit _ fresh ih => exact ⟨List.nodup_cons.mpr ⟨fresh, ih.1⟩, congrArg Nat.succ ih.2⟩
  | replay _ _ ih => exact ih

#print axioms distinct_consumption
end GoalLifecycle
