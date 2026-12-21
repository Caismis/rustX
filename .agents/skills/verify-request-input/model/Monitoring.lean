namespace Monitoring

structure Observation where
  launch : Option Nat
  continuous : Bool
  output : Option Nat
  progress : Option Nat
  service : Bool
  waiting : Bool

inductive Reason where
  | age | quiet | unchanged

def elapsed (now threshold : Nat) : Option Nat → Bool
  | none => false
  | some t => decide (t + threshold ≤ now)

def baseline (o : Observation) : Option Nat :=
  o.output.orElse fun _ => if o.continuous then o.launch else none

def report (o : Observation) (now : Nat) (reason : Reason) : Bool :=
  !o.waiting && !o.service && match reason with
    | .age => elapsed now 600 o.launch
    | .quiet => elapsed now 300 (baseline o)
    | .unchanged => elapsed now 300 o.progress

theorem age (start now : Nat) (o : Observation) :
    report {o with launch := some start, service := false, waiting := false} now .age = true ↔
    now - start > 599 := by
  simp [report, elapsed]
  rw [← Nat.not_le, Nat.sub_le_iff_le_add, Nat.not_le, Nat.add_comm 599]
  rfl

theorem quiet (last now : Nat) (o : Observation) :
    report {o with output := some last, waiting := false, service := false} now .quiet = true ↔
    now - last > 299 := by
  simp [report, baseline, Option.orElse, elapsed]
  rw [← Nat.not_le, Nat.sub_le_iff_le_add, Nat.not_le, Nat.add_comm 299]
  rfl

theorem unknown (now : Nat) (o : Observation) :
    report {o with progress := none} now .unchanged = false ∧
    report {o with launch := none} now .age = false := by
  simp [report, elapsed]

theorem sinceLaunch (start now : Nat) (o : Observation) (continuous : Bool) :
    report {o with launch := some start, output := none, continuous, waiting := false, service := false}
      now .quiet = true ↔ continuous = true ∧ now - start > 299 := by
  cases continuous
  · simp [report, baseline, Option.orElse, elapsed]
  simp [report, baseline, Option.orElse, elapsed]
  rw [← Nat.not_le, Nat.sub_le_iff_le_add, Nat.not_le, Nat.add_comm 299]
  rfl

theorem measured (change now : Nat) (o : Observation) :
    report {o with progress := some change, waiting := false, service := false} now .unchanged = true ↔
    now - change > 299 := by
  simp [report, elapsed]
  rw [← Nat.not_le, Nat.sub_le_iff_le_add, Nat.not_le, Nat.add_comm 299]
  rfl

theorem suppress (now : Nat) (o : Observation) (r : Reason) :
    report {o with service := true} now r = false ∧
    report {o with waiting := true} now r = false := by
  simp [report]

def delay : Nat → Nat
  | 0 => 300
  | n + 1 => min 3600 (2 * delay n)

theorem backoff (n : Nat) :
    [0, 1, 2, 3].map delay = [300, 600, 1200, 2400] ∧ delay (n + 4) = 3600 := by
  refine ⟨rfl, ?_⟩
  induction n with
  | zero => rfl
  | succ n ih =>
    rw [Nat.succ_add, delay, ih]
    rfl

#print axioms backoff
#print axioms age
#print axioms quiet
#print axioms sinceLaunch
#print axioms measured
#print axioms unknown
#print axioms suppress
end Monitoring
