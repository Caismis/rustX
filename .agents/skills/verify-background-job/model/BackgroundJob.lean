namespace BackgroundJob

-- Candidate, remaining retries, durable inbound count, terminal visibility.
inductive Publication : Nat → Nat → Nat → Bool → Prop
  | beginJob (result budget : Nat) : Publication result budget 0 false
  | retry {r n k} : Publication r (n+1) k false → Publication r n k false
  | commit {r n k} : Publication r n k false → Publication r n (k+1) true
  | observe {r n k b} : Publication r n k b → Publication r n k b

theorem atomicReceipt {r n k b} (h : Publication r n k b) :
    k = if b then 1 else 0 := by
  induction h with
  | beginJob => rfl
  | retry _ ih | observe _ ih => exact ih
  | commit _ ih => simp [ih]

#print axioms atomicReceipt
end BackgroundJob
