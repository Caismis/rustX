namespace FinalSettlement

inductive Branch where
  | terminal | adopted | stageForRequest | pendingHooks | tools
  deriving DecidableEq

structure Durable where
  boundary : Option Branch
  terminals : Nat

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
inductive Write where
  | checkpoint | provider | accept | rollback

structure Facts where
  saved : Bool
  known : Bool
  canonical : Bool

def write (workflow : Bool) (s : Facts) : Write → Facts
  | .checkpoint => if s.known then s else {s with saved := true}
  | .provider => if workflow then {s with known := true} else s
  | .accept => if workflow && !s.known then s else {s with known := true, canonical := true}
  | .rollback => s

theorem normal_atomic (xs : List Write) (s : Facts) (h : s.known = s.canonical) :
    let result := xs.foldl (write false) s
    result.known = result.canonical := by
  induction xs generalizing s with
  | nil => exact h
  | cons x xs ih =>
    apply ih
    cases x <;> simp [write, h]
    split <;> simp [h]

theorem workflow_requires_outcome (p : Bool) :
    write true ⟨p, false, false⟩ .accept = ⟨p, false, false⟩ := by rfl

theorem known_survives (xs : List Write) (s : Facts) (h : s.known = true) :
    (xs.foldl (write true) s).known = true := by
  induction xs generalizing s with
  | nil => exact h
  | cons x xs ih =>
    apply ih
    cases x <;> simp [write, h]

#print axioms normal_atomic
#print axioms workflow_requires_outcome
#print axioms known_survives
end FinalSettlement
