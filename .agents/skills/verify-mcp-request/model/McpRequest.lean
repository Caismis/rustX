import Std

namespace McpRequest

inductive Evidence where
  | result | rpcError | localCancel | ended | absent
  deriving DecidableEq

inductive Outcome where
  | observed | unknown
  deriving DecidableEq

def classify : Evidence → Outcome
  | .result | .rpcError => .observed
  | _ => .unknown

theorem correlated_iff (fact : Evidence) :
    classify fact = .observed ↔ fact = .result ∨ fact = .rpcError := by
  cases fact <;> simp [classify]

-- The response check fixes the decision. A report is available only when
-- the request's own local ownership proof has been delivered.
def report (decision : Evidence) (released : Nat → Prop) (id : Nat)
    [Decidable (released id)] : Option Outcome :=
  if released id then some (classify decision) else none

theorem reported_iff (fact : Evidence) (released : Nat → Prop) (id : Nat)
    [Decidable (released id)] (outcome : Outcome) :
    report fact released id = some outcome ↔ released id ∧ classify fact = outcome := by
  by_cases h : released id <;> simp [report, h]

theorem unrelated_release (fact : Evidence) (released : Nat → Prop) (id other : Nat)
    [Decidable (released id)] (different : id ≠ other) :
    report fact (fun i => released i ∨ i = other) id = report fact released id := by
  simp [report, different]

#print axioms correlated_iff
#print axioms reported_iff
#print axioms unrelated_release
end McpRequest
