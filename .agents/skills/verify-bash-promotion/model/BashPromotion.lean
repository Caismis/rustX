namespace BashPromotion

inductive Event where
  | attemptCancel | jobCancel | poll

def stopped (adopted : Bool) : List Event → Bool
  | [] => false
  | .attemptCancel :: tail => !adopted || stopped adopted tail
  | .jobCancel :: _ => true
  | .poll :: tail => stopped adopted tail

theorem onlyJobStops (events : List Event) :
    stopped true events = true ↔ Event.jobCancel ∈ events := by
  induction events with
  | nil => simp [stopped]
  | cons e tail ih => cases e <;> simp [stopped, ih]

inductive Entry where
  | direct | script | foreground | fixed
  deriving DecidableEq

def canTransfer (entry : Entry) (authorized expired : Bool) : Bool :=
  decide (entry = .direct) && authorized && !expired

theorem transferRequiresDirectGrant (entry : Entry) (authorized expired : Bool)
    (h : canTransfer entry authorized expired = true) :
    entry = .direct ∧ authorized = true ∧ expired = false := by
  simp [canTransfer] at h
  exact ⟨h.1.1, h.1.2, h.2⟩

#print axioms transferRequiresDirectGrant
#print axioms onlyJobStops
end BashPromotion
