import Std

namespace AgentLoop

inductive Recovery
  | transient
  | overflow
  | corrective

structure Budget where
  transient : Nat
  overflow : Nat
  corrective : Nat

def Budget.get (budget : Budget) : Recovery → Nat
  | .transient => budget.transient
  | .overflow => budget.overflow
  | .corrective => budget.corrective

def Budget.consume (spent : Budget) : Recovery → Budget
  | .transient => { spent with transient := spent.transient + 1 }
  | .overflow => { spent with overflow := spent.overflow + 1 }
  | .corrective => { spent with corrective := spent.corrective + 1 }

def Budget.total (budget : Budget) : Nat :=
  budget.transient + budget.overflow + budget.corrective

/-- One logical step. A committed actual start consumes the pending launch.
A classified failure may enable one more launch only by consuming its own
recovery budget. The caller can stop at any history, including before a retry
wins arbitration. -/
inductive StepPrefix (limit : Budget) : Budget → Nat → Bool → Prop
  | begin : StepPrefix limit ⟨0, 0, 0⟩ 0 true
  | commit {spent starts} :
      StepPrefix limit spent starts true →
      StepPrefix limit spent (starts + 1) false
  | retry {spent starts} (kind : Recovery) :
      StepPrefix limit spent starts false →
      spent.get kind < limit.get kind →
      StepPrefix limit (spent.consume kind) starts true

/-- Every committed request is paid for by the initial launch or one charged
recovery. An authorized but uncommitted retry still owns its unused launch. -/
theorem request_accounting {limit spent starts pending}
    (history : StepPrefix limit spent starts pending) :
    starts + (if pending then 1 else 0) = 1 + spent.total := by
  induction history with
  | begin => rfl
  | commit _ ih =>
      simp only [Bool.false_eq_true, ↓reduceIte, Bool.true_eq, Nat.add_zero] at *
      omega
  | retry kind _ _ ih =>
      cases kind <;> simp [Budget.consume, Budget.total] at * <;> omega

/-- Interleaving the recovery classes never replenishes or exceeds any class. -/
theorem recovery_limits {limit spent starts pending}
    (history : StepPrefix limit spent starts pending) :
    spent.transient ≤ limit.transient ∧ spent.overflow ≤ limit.overflow ∧
      spent.corrective ≤ limit.corrective := by
  induction history with
  | begin => exact ⟨Nat.zero_le _, Nat.zero_le _, Nat.zero_le _⟩
  | commit _ ih => exact ih
  | retry kind _ guard ih =>
      obtain ⟨transient, overflow, corrective⟩ := ih
      cases kind with
      | transient => exact ⟨Nat.succ_le_of_lt guard, overflow, corrective⟩
      | overflow => exact ⟨transient, Nat.succ_le_of_lt guard, corrective⟩
      | corrective => exact ⟨transient, overflow, Nat.succ_le_of_lt guard⟩

/-- For any budgets and retry ordering, a logical step cannot commit more
actual model requests than its initial launch plus the sum of its caps. -/
theorem request_start_limit {limit spent starts pending}
    (history : StepPrefix limit spent starts pending) :
    starts ≤ 1 + limit.total := by
  have accounting := request_accounting history
  obtain ⟨transient, overflow, corrective⟩ := recovery_limits history
  have spentLe : spent.total ≤ limit.total :=
    Nat.add_le_add (Nat.add_le_add transient overflow) corrective
  calc
    starts ≤ starts + (if pending then 1 else 0) := Nat.le_add_right _ _
    _ = 1 + spent.total := accounting
    _ ≤ 1 + limit.total := Nat.add_le_add_left spentLe 1

#print axioms request_accounting
#print axioms recovery_limits
#print axioms request_start_limit

end AgentLoop
