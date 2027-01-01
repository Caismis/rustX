namespace Publication

-- One operation key. A reserved child can be admitted only by its live preparer.
structure State where
  child : Option Nat
  live : Bool
  first : Option Nat
  active : Nat
  fork : Option (Nat × Nat)

inductive Action where
  | reserve (child : Nat)
  | submit (child message : Nat)
  | select (node : Nat)
  | publish (source target : Nat)
  | crash

def step (s : State) : Action → State
  | .reserve c => if s.child.isNone then { s with child := some c, live := true } else s
  | .submit c m =>
    if s.child.isNone || (s.live && s.child == some c) then
      { s with child := some c, first := some m, active := c, live := false }
    else s
  | .select n => { s with active := n }
  | .publish q t => if s.fork.isNone then { s with fork := some (q,t) } else s
  | .crash => { s with live := false }

def branch (s : State) := do
  let c ← s.child
  let m ← s.first
  pure (c,m)

def lookup (s : State) (q : Nat) :=
  s.fork.bind fun (source,target) => if source = q then some target else none

-- Even after selection changes, a private key stays spent and an accepted key
-- still names the original child and first message. Fork publication is disjoint.
theorem spent (xs : List Action) (s : State) (c : Nat) (h : s.child = some c) :
    let r := xs.foldl step (step s .crash)
    r.child = some c ∧ r.live = false ∧ branch r = branch s := by
  induction xs generalizing s with
  | nil => exact ⟨h, rfl, rfl⟩
  | cons a xs ih =>
    let u := step (step s .crash) a
    have facts : u.child = some c ∧ step u .crash = u ∧ branch u = branch s := by
      cases a <;> simp [u, step, h, branch] <;> split <;> simp [branch, h]
    have result := ih u facts.1
    rw [facts.2.1, facts.2.2] at result
    exact result

theorem retry (xs : List Action) (s : State) (src dst q : Nat)
    (h : s.fork = some (src,dst)) :
    lookup (xs.foldl step s) q = if src = q then some dst else none := by
  induction xs generalizing s with
  | nil => simp [lookup, h]
  | cons a xs ih =>
    apply ih
    cases a <;> simp [step, h] <;> split <;> simp [h]

#print axioms spent
#print axioms retry
end Publication
