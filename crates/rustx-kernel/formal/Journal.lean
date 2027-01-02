namespace Journal

variable {α : Type}

def publish (accepted committed : Bool) (batch : List α) : List α :=
  if accepted && committed then batch else []

theorem discarded (a c : Bool) (batch : List α) (h : a = false ∨ c = false) :
    publish a c batch = [] := by
  rcases h with h | h <;> simp [publish, h]

-- hit i records the matching front header at the time slot i is requested.
def page (row : Nat → α) (hit : Nat → Option α) (after : Nat) : Nat → List α × Nat
  | 0 => ([], 0)
  | n+1 =>
    let rest := page row hit (after+1) n
    match hit (after+1) with
    | some header => (header :: rest.1, rest.2)
    | none => (row (after+1) :: rest.1, rest.2 + 1)

theorem ordered (row : Nat → α) (hit : Nat → Option α)
    (valid : ∀ i x, hit i = some x → x = row i) (after n : Nat) :
    page row hit after n =
      ((List.range' (after+1) n).map row,
       ((List.range' (after+1) n).filter fun i => (hit i).isNone).length) := by
  induction n generalizing after with
  | zero => rfl
  | succ n ih =>
    cases h : hit (after+1) with
    | none => simp [page, List.range', ih, h]
    | some x => simp [page, List.range', ih, h, valid _ _ h]

-- Sources are in journal order after filtering. The snapshot fixes all
-- dependencies (including WAL lookups). Count row visits and declared
-- dependency visits, excluding index selection, decoding cost and byte size.
variable {β γ : Type}

def render (project : β → γ) (deps : β → Nat) : List β → List γ × Nat
  | [] => ([], 0)
  | x :: xs =>
    let tail := render project deps xs
    (project x :: tail.1, tail.2 + 1 + deps x)

theorem visits (project : β → γ) (deps : β → Nat) (xs : List β) :
    render project deps xs = (xs.map project, xs.length + (xs.map deps).sum) := by
  induction xs with
  | nil => rfl
  | cons x xs ih => simp [render, ih, Nat.add_assoc, Nat.add_comm, Nat.add_left_comm]

def selectRows (xs : List β) (cut limit : Nat) :=
  (xs.take cut).drop (cut - limit)

-- Compact capture must preserve each eager result at this snapshot.
theorem snapshot (compact : α → β) (project : β → γ) (eager : α → γ)
    (faithful : ∀ x, project (compact x) = eager x) (deps : β → Nat)
    (history later : List α) (cut limit : Nat) (valid : cut ≤ history.length) :
    let rows := selectRows ((history ++ later).map compact) cut limit
    (render project deps rows).1 = selectRows (history.map eager) cut limit ∧
    (render project deps rows).2 ≤ limit + (rows.map deps).sum := by
  dsimp only
  rw [visits]
  constructor
  · simp [selectRows, List.map_drop, List.map_take, List.map_map,
      Function.comp_def, faithful, List.take_append_of_le_length
        (show cut ≤ (history.map eager).length by simpa using valid)]
  · apply Nat.add_le_add_right
    simp [selectRows]
    omega

#print axioms discarded
#print axioms ordered
#print axioms visits
#print axioms snapshot
end Journal
