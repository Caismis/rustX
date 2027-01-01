namespace Follow

variable {F S : Type}

structure Feed (F : Type) where
  committed : List F
  base : Nat
  tail : List F

def exact (f : Feed F) : Prop :=
  f.base ≤ f.committed.length ∧ f.tail = f.committed.drop f.base

def release (f : Feed F) (writes : List F) (success : Bool) (capacity : Nat) :=
  if success then
    let pending := f.tail ++ writes
    let evict := pending.length - capacity
    Feed.mk (f.committed ++ writes) (f.base + evict) (pending.drop evict)
  else f

def reattach (f : Feed F) :=
  Feed.mk f.committed f.committed.length []

theorem noLeak (f : Feed F) (writes : List F) (k : Nat) :
    release f writes false k = f := by rfl

theorem committedOnce (f : Feed F) (writes : List F) (k : Nat) :
    (release f writes true k).committed = f.committed ++ writes := by rfl

theorem suffix (f : Feed F) (writes : List F) (k : Nat) (ok : exact f) :
    exact (release f writes true k) := by
  rcases ok with ⟨bound, eq⟩
  simp only [exact, release, if_true, List.length_append, eq, List.length_drop]
  constructor
  · omega
  · rw [← List.drop_append_of_le_length bound, List.drop_drop]

theorem bounded (f : Feed F) (writes : List F) (k : Nat) :
    (release f writes true k).tail.length ≤ k := by
  simp only [release, if_true, List.length_drop]
  omega

theorem reconnect (f : Feed F) :
    exact (reattach f) ∧ (reattach f).committed = f.committed := by
  simp [exact, reattach]

variable (step : S → F → S) (empty : S)

def cold (log : List F) (cut : Nat) :=
  (log.take cut).foldl step empty

def advance (f : Feed F) (seen cut : Nat) (prior : S) :=
  if f.base ≤ seen ∧ seen ≤ cut then
    (((f.tail.drop (seen - f.base)).take (cut - seen)).foldl step prior, false)
  else (cold step empty f.committed cut, true)

theorem incremental (f : Feed F) (seen cut : Nat) (prior : S)
    (hit : f.base ≤ seen ∧ seen ≤ cut) :
    (advance step empty f seen cut prior).2 = false := by
  simp [advance, hit]

theorem catchUp (f : Feed F) (seen cut : Nat) (prior : S)
    (miss : seen < f.base) :
    advance step empty f seen cut prior = (cold step empty f.committed cut, true) := by
  simp [advance, Nat.not_le.mpr miss]

theorem materialize (f : Feed F) (seen cut : Nat) (prior : S)
    (ok : exact f) (seed : prior = cold step empty f.committed seen) :
    (advance step empty f seen cut prior).1 = cold step empty f.committed cut := by
  unfold advance
  rcases Decidable.em (f.base ≤ seen ∧ seen ≤ cut) with hit | miss
  · rw [if_pos hit]
    have join := List.take_append_drop seen (f.committed.take cut)
    rw [List.take_take, Nat.min_eq_left hit.2] at join
    simp only [seed, cold, ok.2, List.drop_drop, Nat.add_sub_of_le hit.1]
    simpa only [List.take_drop, Nat.add_sub_of_le hit.2, List.foldl_append] using
      congrArg (List.foldl step empty) join
  · rw [if_neg miss]

theorem stable (f : Feed F) (seen cut : Nat) (prior : S) (later : List F)
    (ok : exact f) (seed : prior = cold step empty f.committed seen)
    (valid : cut ≤ f.committed.length) :
    (advance step empty f seen cut prior).1 = cold step empty (f.committed ++ later) cut := by
  rw [materialize step empty f seen cut prior ok seed]
  simp [cold, List.take_append_of_le_length valid]

#print axioms noLeak
#print axioms committedOnce
#print axioms suffix
#print axioms bounded
#print axioms reconnect
#print axioms incremental
#print axioms catchUp
#print axioms materialize
#print axioms stable
end Follow
