namespace Slots

-- Nat keys denote proposal occurrences, even if the tool name repeats.
-- A payload includes the exact result persisted by an early completion.
inductive Fact where
  | unstarted | started | completed (payload : Nat)

inductive Result where
  | cancelled | unknown | exact (payload : Nat)

abbrev Calls := List (Nat × Fact)
abbrev Rows := List (Nat × Result)

def interrupted (f : Fact) : Result :=
  match f with
  | .unstarted => .cancelled
  | .started => .unknown
  | .completed v => .exact v

def repair (calls : Calls) : Rows :=
  calls.map fun (i, f) => (i, interrupted f)

theorem sibling (a b : Calls) (i v : Nat) :
    repair (a ++ (i,.completed v) :: b) =
      repair a ++ (i,.exact v) :: repair b := by
  simp [repair, interrupted]

theorem missing (a b : Calls) (i : Nat) :
    repair (a ++ (i,.started) :: b) = repair a ++ (i,.unknown) :: repair b ∧
    repair (a ++ (i,.unstarted) :: b) = repair a ++ (i,.cancelled) :: repair b := by
  simp [repair, interrupted]

theorem ordered (calls : Calls) :
    (repair calls).map Prod.fst = calls.map Prod.fst := by
  simp [repair, List.map_map, Function.comp_def]

inductive Phase where
  | tools (pending : Calls) | attemptCancelled | attemptFailed

structure Store where
  task : Phase
  rows : Rows

-- Session.retire_tools publishes the ordered batch and the terminal in
-- one transaction. A cut before commit discards all private writes.
inductive Event where
  | cut | commit

def close (stop : Bool) (s : Store) : Store :=
  match s.task with
  | .tools xs =>
    ⟨if stop then .attemptCancelled else .attemptFailed, s.rows ++ repair xs⟩
  | _ => s

def applyEvent (stop : Bool) (s : Store) (e : Event) : Store :=
  match e with
  | .cut => s
  | .commit => close stop s

theorem stopped (xs : Calls) (rows : Rows) :
    close true ⟨.tools xs, rows⟩ = ⟨.attemptCancelled, rows ++ repair xs⟩ := by rfl

theorem displaced (xs : Calls) (rows : Rows) :
    close false ⟨.tools xs, rows⟩ = ⟨.attemptFailed, rows ++ repair xs⟩ := by rfl

theorem boundaries (stop : Bool) (s : Store) (events : List Event) :
    let t := events.foldl (applyEvent stop) s
    (t = s ∨ t = close stop s) ∧ close stop t = close stop s := by
  induction events generalizing s with
  | nil => exact ⟨Or.inl rfl, rfl⟩
  | cons e es ih =>
    simp only [List.foldl_cons]
    obtain ⟨h, done⟩ := ih (applyEvent stop s e)
    rw [done]
    rcases s with ⟨p, rows⟩
    rcases h with h | h <;> rw [h] <;>
      cases p <;> cases e <;> cases stop <;> simp [close, applyEvent]

#print axioms sibling
#print axioms missing
#print axioms ordered
#print axioms stopped
#print axioms displaced
#print axioms boundaries
end Slots
