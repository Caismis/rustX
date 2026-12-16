namespace FinalSettlement

inductive Branch where
  | terminal | adopted | pendingHooks | tools
  deriving DecidableEq

structure Durable where
  boundary : Option Branch
  terminals : Nat

-- Project each transaction to its durable effect. None represents a
-- rollback or a reopen before commit. A retry sees the prior boundary.
def applyAttempt (s : Durable) (attempt : Option Branch) : Durable :=
  match s.boundary, attempt with
  | none, some b => ⟨some b, s.terminals + (if b = .terminal then 1 else 0)⟩
  | _, _ => s

theorem committed_boundary_survives (b : Branch) (n : Nat) (attempts : List (Option Branch)) :
    attempts.foldl applyAttempt ⟨some b, n⟩ = ⟨some b, n⟩ := by
  induction attempts with
  | nil => rfl
  | cons _ _ ih => exact ih

theorem terminal_count_matches_boundary (attempts : List (Option Branch)) :
    let s := attempts.foldl applyAttempt ⟨none, 0⟩
    s.terminals = if s.boundary = some .terminal then 1 else 0 := by
  induction attempts with
  | nil => rfl
  | cons attempt _ ih =>
    cases attempt with
    | none => exact ih
    | some b =>
      simp only [List.foldl_cons, applyAttempt, committed_boundary_survives]
      cases b <;> rfl

#print axioms committed_boundary_survives
#print axioms terminal_count_matches_boundary
end FinalSettlement
