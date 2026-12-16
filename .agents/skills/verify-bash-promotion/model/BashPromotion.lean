namespace BashPromotion

-- A parked first poll can resume after arbitrarily many attempt signals.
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

#print axioms onlyJobStops
end BashPromotion
