namespace RecoveryComposition

inductive Event (Key : Type) where
  | reopen
  | confirm (key : Key)
  | cleanup (key : Key)

structure Plan (Key : Type) where
  key : Key
  durable : Bool
  cleaned : Bool

def replay [DecidableEq Key] (p : Plan Key) : Event Key → Plan Key
  | .reopen => p
  | .confirm k => { p with durable := p.durable || k == p.key }
  | .cleanup k => { p with cleaned := p.cleaned || (p.durable && k == p.key) }

theorem exact_confirmation [DecidableEq Key] (events : List (Event Key)) (p : Plan Key)
    (safe : p.cleaned = true → p.durable = true) :
    (events.foldl replay p).cleaned = true → (events.foldl replay p).durable = true := by
  induction events generalizing p with
  | nil => exact safe
  | cons e es ih =>
    apply ih
    cases e with
    | reopen => exact safe
    | confirm k => simp [replay] <;> exact fun h => Or.inl (safe h)
    | cleanup k =>
      simp [replay]
      rintro (prior | current)
      · exact safe prior
      · exact current.1

theorem foreign_events_ignored [DecidableEq Key] (p : Plan Key) (other : Key)
    (different : other ≠ p.key) :
    replay p (.confirm other) = p ∧ replay p (.cleanup other) = p := by
  have mismatch : (other == p.key) = false := by simp [different]
  simp [replay, mismatch]

theorem duplicate_replay [DecidableEq Key] (p : Plan Key) (e : Event Key) :
    replay (replay p e) e = replay p e := by
  cases e <;> simp [replay, Bool.or_assoc]

#print axioms exact_confirmation
#print axioms foreign_events_ignored
#print axioms duplicate_replay

inductive Route where
  | waiting | detached | inlineResult | notice

def finish : Route → Route
  | .waiting => .inlineResult
  | .detached => .notice
  | settled => settled

def detach : Route → Route
  | .waiting => .detached
  | other => other

theorem delivery_survives_reopen (r : Route) :
    finish (detach (finish r)) = finish r := by
  cases r <;> rfl

theorem detach_selects_notice :
    finish (detach .waiting) = .notice ∧ finish .waiting = .inlineResult := by
  exact ⟨rfl, rfl⟩

#print axioms delivery_survives_reopen
#print axioms detach_selects_notice
structure Activation where
  charged : Nat
  expires : Nat
  route : Route

def reopen (a : Activation) : Activation := { a with route := finish a.route }

theorem reopen_preserves_budget (a : Activation) :
    (reopen a).charged = a.charged ∧ (reopen a).expires = a.expires := by
  exact ⟨rfl, rfl⟩

#print axioms reopen_preserves_budget
end RecoveryComposition
