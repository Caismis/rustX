namespace McpLifecycle

structure Retirement where
  retired : Bool
  leases : Nat
  closeStarted : Bool

inductive RetirementStep : Retirement → Retirement → Prop where
  | retire (s : Retirement) :
      RetirementStep s { s with retired := true }
  | acquire (s : Retirement) (openGate : s.closeStarted = false) :
      RetirementStep s { s with leases := s.leases + 1 }
  | release (s : Retirement) (admitted : 0 < s.leases) :
      RetirementStep s { s with leases := s.leases - 1 }
  | schedule (s : Retirement) (retired : s.retired = true)
      (noLeases : s.leases = 0) (openGate : s.closeStarted = false) :
      RetirementStep s { s with closeStarted := true }

inductive RetirementTrace : Retirement → Retirement → Prop where
  | empty (s : Retirement) : RetirementTrace s s
  | append {first previous next : Retirement} :
      RetirementTrace first previous →
      RetirementStep previous next →
      RetirementTrace first next

def RetirementSafe (s : Retirement) : Prop :=
  s.closeStarted = true → s.retired = true ∧ s.leases = 0

theorem retirement_step_preserves_safety {start finish : Retirement}
    (safe : RetirementSafe start) (step : RetirementStep start finish) :
    RetirementSafe finish := by
  cases step with
  | retire =>
    intro started
    exact ⟨rfl, (safe started).2⟩
  | acquire openGate =>
    intro started
    simp [openGate] at started
  | release admitted =>
    intro started
    have facts := safe started
    simp [facts.2] at admitted
  | schedule retired noLeases _ =>
    intro _
    exact ⟨retired, noLeases⟩

theorem closing_requires_retirement_and_no_leases {first last : Retirement}
    (trace : RetirementTrace first last) (initial : first.closeStarted = false) :
    RetirementSafe last := by
  induction trace with
  | empty =>
    intro started
    simp [initial] at started
  | append _ step almost =>
    exact retirement_step_preserves_safety almost step

-- Each event that changes the invalidation epoch advances it once. This
-- projection includes notifications and replacement attempts.
inductive EpochStep : Nat → Nat → Prop where
  | unchanged (epoch : Nat) : EpochStep epoch epoch
  | invalidate (epoch : Nat) : EpochStep epoch (epoch + 1)

inductive EpochTrace : Nat → Nat → Nat → Prop where
  | empty (epoch : Nat) : EpochTrace epoch epoch 0
  | step {first before after count : Nat} :
      EpochTrace first before count →
      EpochStep before after →
      EpochTrace first after (count + (after - before))

theorem epoch_counts_invalidations {capture atEnqueue count : Nat}
    (trace : EpochTrace capture atEnqueue count) :
    atEnqueue = capture + count := by
  induction trace with
  | empty => simp
  | step _ step almost =>
    cases step <;> omega

theorem enqueue_epoch_equality_excludes_invalidation {capture atEnqueue count : Nat}
    (trace : EpochTrace capture atEnqueue count) (guard : capture = atEnqueue) :
    count = 0 := by
  have total := epoch_counts_invalidations trace
  omega

-- Follow one predecessor across any number of interrupted waits. Only
-- the first terminal poll can settle it, even if another caller retries.
inductive Settlement where
  | pending | failed | proven

inductive Poll where
  | interrupted | failure | success

def settle : Settlement → Poll → Settlement
  | .pending, .interrupted => .pending
  | .pending, .failure => .failed
  | .pending, .success => .proven
  | terminal, _ => terminal

theorem failure_survives_retries (polls : List Poll) :
    polls.foldl settle (settle .pending .failure) = .failed := by
  induction polls with
  | nil => rfl
  | cons _ _ ih => exact ih

theorem replacement_requires_proof (polls : List Poll)
    (ready : polls.foldl settle .pending = .proven) : Poll.success ∈ polls := by
  induction polls with
  | nil => contradiction
  | cons head tail ih =>
    cases head with
    | interrupted => exact List.mem_cons_of_mem _ (ih ready)
    | success => exact List.mem_cons_self
    | failure =>
      have failed := failure_survives_retries tail
      rw [List.foldl_cons, failed] at ready
      contradiction

#print axioms failure_survives_retries
#print axioms replacement_requires_proof
#print axioms retirement_step_preserves_safety
#print axioms closing_requires_retirement_and_no_leases
#print axioms epoch_counts_invalidations
#print axioms enqueue_epoch_equality_excludes_invalidation

end McpLifecycle
