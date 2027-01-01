namespace Released

variable {F S : Type} (step : S → F → S) (initial : S)

-- Extensional representation of version histories. Each update at i+1
-- changes only queries at that revision or later.
def extend : Nat → (Nat → S) → List F → Nat → S
  | _, h, [] => h
  | i, h, f :: fs =>
    extend (i+1) (fun c => if i < c then step (h c) f else h c) fs

theorem capped (fs : List F) (i c : Nat) (h : Nat → S) :
    extend step i h fs c = (fs.take (c-i)).foldl step (h c) := by
  induction fs generalizing i h with
  | nil => simp [extend]
  | cons f fs ih =>
    rw [extend, ih]
    by_cases lt : i < c
    · rw [show c-i = c-(i+1)+1 by omega]
      simp [lt]
    · simp [lt, show c-i = 0 by omega, show c-(i+1) = 0 by omega]

def eager (fs : List F) (c : Nat) := (fs.take c).foldl step initial

-- The shared index may already be ahead of this pinned receipt.
def read (pinned : List F) (i c : Nat) (h : Nat → S) :=
  extend step i h ((pinned.take c).drop i)

theorem materialize (pinned later : List F) (i c : Nat) (valid : c ≤ pinned.length)
    (h : Nat → S) (inv : ∀ q, h q = eager step initial ((pinned ++ later).take i) q) :
    ∀ q, read step pinned i c h q =
      eager step initial ((pinned ++ later).take (max i c)) q := by
  intro q
  rw [read, capped, inv]
  unfold eager
  rw [List.take_take, List.take_take, ← List.take_append_of_le_length (l₂ := later) valid,
      List.take_drop, List.take_take, ← List.foldl_append]
  rcases Nat.le_total i q with le | le
  · rw [Nat.min_eq_right le, Nat.add_sub_of_le le]
    rcases Nat.le_total i c with more | more
    · rw [Nat.max_eq_right more]
      have split := List.take_append_drop i ((pinned ++ later).take (min q c))
      rw [List.take_take, Nat.min_eq_left (Nat.le_min.mpr ⟨le, more⟩)] at split
      rw [split]
    · rw [Nat.max_eq_left more, Nat.min_eq_right le,
          List.drop_eq_nil_of_le (by rw [List.length_take]; exact Nat.le_trans (Nat.min_le_left _ _) (Nat.le_trans (Nat.min_le_right q c) more))]
      simp
  · rw [Nat.min_eq_left le, Nat.min_eq_left (Nat.le_trans le (Nat.le_max_left i c)),
        Nat.sub_eq_zero_of_le le, Nat.add_zero,
        List.drop_eq_nil_of_le (by rw [List.length_take]; exact Nat.le_trans (Nat.min_le_left _ _) (Nat.min_le_left i c))]
    simp

theorem pinnedRead (xs ys : List F) (i c : Nat) (ok : c ≤ xs.length)
    (h : Nat → S) (inv : ∀ q, h q = eager step initial ((xs ++ ys).take i) q) :
    read step xs i c h c = eager step initial xs c := by
  rw [materialize step initial xs ys i c ok h inv]
  simp [eager, List.take_take, Nat.min_eq_left (Nat.le_max_right i c), List.take_append_of_le_length ok]

-- Compare the writer plus index to a reader-free log with a durable copy.
inductive Event (F : Type)
  | release (batch : List F)
  | observe (cut : Nat)
  | checkpoint
  | failed

structure Live (F S : Type) where
  held : List F
  saved : Nat
  indexed : Nat
  history : Nat → S

def advance (s : Live F S) : Event F → Live F S
  | .release batch => { s with held := s.held ++ batch }
  | .observe c => if c ≤ s.held.length then
      { s with indexed := max s.indexed c, history := read step s.held s.indexed c s.history }
    else s
  | .checkpoint => { s with saved := s.held.length }
  | .failed => s

def writer (w : List F × List F) : Event F → List F × List F
  | .release batch => (w.1 ++ batch, w.2)
  | .checkpoint => (w.1, w.1)
  | _ => w

def inputs (s : Live F S) := (s.held, s.held.take s.saved)

-- Acceptance and live interruption use the first projection, recovery the second.
theorem passive (events : List (Event F)) (s : Live F S) (ok : s.saved ≤ s.held.length) :
    inputs (events.foldl (advance step) s) = events.foldl writer (inputs s) := by
  induction events generalizing s with
  | nil => rfl
  | cons e es ih =>
    rw [List.foldl_cons, List.foldl_cons, ih]
    · cases e with
      | observe c => by_cases valid : c ≤ s.held.length <;> simp [advance, valid, writer, inputs]
      | release batch => simp [advance, writer, inputs, List.take_append_of_le_length ok]
      | checkpoint => simp [advance, writer, inputs]
      | failed => rfl
    · cases e with
      | observe c => by_cases valid : c ≤ s.held.length <;> simp [advance, valid, ok]
      | release batch => simp [advance]; omega
      | checkpoint => exact Nat.le_refl _
      | failed => exact ok

def faithful (s : Live F S) : Prop :=
  s.indexed ≤ s.held.length ∧ ∀ q, s.history q = eager step initial (s.held.take s.indexed) q

theorem preserve (s : Live F S) (e : Event F) (ok : faithful step initial s) :
    faithful step initial (advance step s e) := by
  obtain ⟨bounded, inv⟩ := ok
  cases e with
  | release batch =>
    simp only [advance, faithful, List.length_append, List.take_append_of_le_length bounded]
    exact ⟨by omega, inv⟩
  | observe cut =>
    by_cases valid : cut ≤ s.held.length
    · simp only [advance, valid, if_true, faithful]
      exact ⟨by omega, by simpa using materialize step initial s.held [] s.indexed cut valid s.history (by simpa using inv)⟩
    · simp only [advance, valid, if_false]
      exact ⟨bounded, inv⟩
  | checkpoint => exact ⟨bounded, inv⟩
  | failed => exact ⟨bounded, inv⟩

def empty : Live F S := ⟨[], 0, 0, fun _ => initial⟩

theorem reachable (events : List (Event F)) :
    faithful step initial (events.foldl (advance step) (empty initial)) := by
  suffices ∀ s, faithful step initial s → faithful step initial (events.foldl (advance step) s) from
    this (empty initial) ⟨Nat.le_refl _, fun q => by simp [empty, eager]⟩
  induction events with
  | nil => exact fun _ ok => ok
  | cons e es ih => exact fun s ok => ih _ (preserve step initial s e ok)

#print axioms reachable
#print axioms preserve
#print axioms passive
#print axioms capped
#print axioms materialize
#print axioms pinnedRead
end Released
