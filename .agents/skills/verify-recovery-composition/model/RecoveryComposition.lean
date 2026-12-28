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

-- One reverse grant, with the target receipt independent of the caller's ACK.
inductive Grant where
  | available | writing | admitted | uncertain (receipt : Bool) | spent

inductive PeerEvent where
  | reserve | commit | loseWriter | reconcile

def advance (g : Grant) (live : Bool) (e : PeerEvent) : Grant :=
  match g, e with
  | .available, .reserve => if live then .writing else g
  | .writing, .commit => if live then .admitted else g
  | .writing, .loseWriter => .uncertain false
  | .admitted, .loseWriter => .uncertain true
  | .uncertain receipt, .reconcile => if receipt then .spent else .available
  | _, _ => g

def delivered : Grant → Bool
  | .admitted | .uncertain true | .spent => true
  | _ => false

theorem uncertainty_holds_reservation (receipt live : Bool) :
    advance (.uncertain receipt) live .reserve = .uncertain receipt := by
  rfl

theorem no_second_spend (events : List (Bool × PeerEvent)) (g : Grant)
    (accepted : delivered g = true) :
    delivered (events.foldl (fun state a => advance state a.1 a.2) g) = true := by
  induction events generalizing g with
  | nil => exact accepted
  | cons a rest ih =>
    apply ih
    obtain ⟨live, event⟩ := a
    cases g with
    | uncertain receipt => cases receipt <;> cases event <;> simp [advance, delivered] at *
    | _ => cases event <;> simp [advance, delivered] at *

theorem invalid_binding_blocks_commit :
    advance .writing false .commit = .writing := by
  rfl

def canRead (live openInbox : Bool) (_grant : Grant) := live && openInbox

theorem protected_answers (live : Bool) (g : Grant) :
    canRead live false g = false := by
  cases live <;> rfl

#print axioms uncertainty_holds_reservation
#print axioms no_second_spend
#print axioms invalid_binding_blocks_commit
#print axioms protected_answers
end RecoveryComposition
