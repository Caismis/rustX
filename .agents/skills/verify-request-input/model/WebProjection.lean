namespace WebProjection

inductive Lane where
  | followup | steer | passive | status

structure Entry where
  id : Nat
  lane : Lane

def queued (adopted : Nat → Bool) (e : Entry) : Bool :=
  match e.lane with
  | .followup => !adopted e.id
  | _ => false

def queue (a : Nat → Bool) (xs : List Entry) := xs.filter (queued a)

theorem fifo (a : Nat → Bool) (xs : List Entry) :
    (queue a xs).Sublist xs := List.filter_sublist

theorem headRule (a : Nat → Bool) (id : Nat) (l : Lane) (xs : List Entry) :
    queue a (⟨id, l⟩ :: xs) =
      match l with
      | .followup => if a id then queue a xs else ⟨id, l⟩ :: queue a xs
      | _ => queue a xs := by
  cases l <;> cases h : a id <;> simp [queue, queued, h]

theorem replay (a : Nat → Bool) (xs : List Entry) :
    queue a (xs.filter fun e => !a e.id) = queue a xs := by
  induction xs with
  | nil => rfl
  | cons e xs ih =>
    obtain ⟨id, l⟩ := e
    cases l <;> cases h : a id <;> simp [List.filter_cons, headRule, h, ih]

theorem pageOrder (a : Nat → Bool) (earlier rows : List Entry) (limit : Nat)
    (passive : queue a earlier = []) :
    (queue a (earlier ++ rows)).take limit ++ (queue a rows).drop limit = queue a rows := by
  have head : queue a (earlier ++ rows) = queue a rows := by
    unfold queue at *
    rw [List.filter_append, passive, List.nil_append]
  rw [head]
  exact List.take_append_drop limit (queue a rows)

def steer (id : Nat) (pending adopted : Bool) :=
  (if pending && !adopted then [id] else []) ++ (if adopted then [id] else [])

theorem reconcile (id : Nat) (p : Bool) :
    steer id true false = [id] ∧ steer id p true = [id] := by
  cases p <;> exact ⟨rfl, rfl⟩

def settle (page echoes : List Nat) :=
  echoes.filter fun id => !(page.contains id)

theorem pageReceipt (id : Nat) (page echoes later : List Nat) :
    id ∈ settle later (settle page echoes) ↔
      id ∈ echoes ∧ id ∉ page ∧ id ∉ later := by
  simp [settle, and_assoc, and_comm, and_left_comm]

#print axioms pageReceipt
#print axioms fifo
#print axioms headRule
#print axioms replay
#print axioms pageOrder
#print axioms reconcile
end WebProjection
