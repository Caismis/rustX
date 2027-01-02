namespace WireDelta

variable {I M α : Type}

structure View (I M : Type) where
  items : List I
  meta : M
deriving DecidableEq

structure DeltaOp (I M : Type) where
  appended : List I
  metaPatch : Option M
  valid : Bool
deriving DecidableEq

inductive Frame (I M : Type) where
  | delta (reg target base cut : Nat) (op : DeltaOp I M)
  | checkpoint (reg target cut : Nat) (view : View I M)
  | unavailable (reg target : Nat)
deriving DecidableEq

structure Client (I M : Type) where
  target : Nat
  reg : Nat
  applied : Nat
  installed : View I M
  resyncing : Bool
deriving DecidableEq

structure Ring (α : Type) where
  capacity : Nat
  entries : List α

def lastWindow (win : Nat) (xs : List I) : List I :=
  xs.drop (xs.length - win)

def trueView (win : Nat) (log : List I) (metaAt : Nat → M) (cut : Nat) : View I M :=
  { items := lastWindow win (log.take cut), meta := metaAt cut }

def makeDelta [DecidableEq M] (log : List I) (metaAt : Nat → M) (base cut : Nat) : DeltaOp I M :=
  { appended := (log.drop base).take (cut - base),
    metaPatch := if metaAt cut = metaAt base then none else some (metaAt cut),
    valid := true }

def applyDelta (win : Nat) (v : View I M) (op : DeltaOp I M) : Option (View I M) :=
  if op.valid then
    some {
      items := lastWindow win (v.items ++ op.appended),
      meta := op.metaPatch.getD v.meta
    }
  else none

def handleFrame (apply : View I M → DeltaOp I M → Option (View I M))
    (c : Client I M) (f : Frame I M) : Client I M :=
  match f with
  | .delta r t base cut op =>
    if cut ≤ c.applied then c
    else if t ≠ c.target ∨ r ≠ c.reg then c
    else if c.resyncing then c
    else if base ≠ c.applied then { c with resyncing := true }
    else
      match apply c.installed op with
      | some next => { c with applied := cut, installed := next }
      | none => { c with resyncing := true }
  | .checkpoint r t cut view =>
    if cut < c.applied then c
    else if cut = c.applied ∧ !c.resyncing then c
    else if t ≠ c.target ∨ r ≠ c.reg then c
    else { c with applied := cut, installed := view, resyncing := false }
  | .unavailable r t =>
    if t ≠ c.target ∨ r ≠ c.reg then c
    else { c with resyncing := true }

def pushRing (r : Ring α) (seed : α) : Ring α :=
  let next := r.entries ++ [seed]
  { r with entries := next.drop (next.length - r.capacity) }

private theorem lastWindow_append (win : Nat) (a b : List I) :
    lastWindow win (lastWindow win a ++ b) = lastWindow win (a ++ b) := by
  simp only [lastWindow, List.length_append, List.length_drop]
  cases Nat.lt_or_ge b.length win with
  | inr hb =>
    have e1 : a.length - (a.length - win) + b.length - win =
        (a.drop (a.length - win)).length + (b.length - win) := by
      simp only [List.length_drop]; omega
    have e2 : a.length + b.length - win = a.length + (b.length - win) := by omega
    rw [e1, e2, List.drop_append, List.drop_append]
  | inl hb =>
    cases Nat.lt_or_ge win a.length with
    | inl ha =>
      have h1 : a.length - (a.length - win) + b.length - win = b.length := by omega
      have h2 : a.length + b.length - win ≤ a.length := by omega
      rw [List.drop_append_of_le_length (by simp only [List.length_drop]; omega),
          List.drop_append_of_le_length h2]
      simp only [h1, List.drop_drop]
      have hidx : a.length - win + b.length = a.length + b.length - win := by omega
      rw [hidx]
    | inr ha =>
      have h0 : a.length - win = 0 := by omega
      simp [h0]

theorem delta_exact [DecidableEq M] (win : Nat) (log : List I) (metaAt : Nat → M)
    (base cut : Nat) (h : base ≤ cut) :
    applyDelta win (trueView win log metaAt base) (makeDelta log metaAt base cut) =
      some (trueView win log metaAt cut) := by
  simp only [applyDelta, makeDelta, trueView, if_true]
  congr 1
  have hitems :
      lastWindow win (lastWindow win (log.take base) ++ (log.drop base).take (cut - base)) =
        lastWindow win (log.take cut) := by
    rw [lastWindow_append]
    congr 1
    have join := List.take_append_drop base (log.take cut)
    rw [List.take_take, Nat.min_eq_left h] at join
    simpa only [List.take_drop, Nat.add_sub_of_le h] using join
  have hmeta :
      (if metaAt cut = metaAt base then none else some (metaAt cut)).getD (metaAt base) =
        metaAt cut := by
    split
    · next heq => simpa [Option.getD] using heq.symm
    · rfl
  exact congr (congrArg View.mk hitems) hmeta

theorem stale_ignored (apply : View I M → DeltaOp I M → Option (View I M))
    (c : Client I M) (f : Frame I M)
    (h : match f with
         | .delta _ _ _ cut _ => cut ≤ c.applied
         | .checkpoint _ _ cut _ => cut < c.applied ∨ (cut = c.applied ∧ c.resyncing = false)
         | .unavailable _ _ => False) :
    handleFrame apply c f = c := by
  cases f with
  | delta r t base cut op =>
    simp [handleFrame, h]
  | checkpoint r t cut view =>
    rcases h with hlt | ⟨heq, hfollow⟩
    · simp [handleFrame, hlt]
    · simp [handleFrame, heq, hfollow]
  | unavailable _ _ =>
    contradiction

theorem wrong_identity_ignored (apply : View I M → DeltaOp I M → Option (View I M))
    (c : Client I M) (f : Frame I M)
    (h : match f with
         | .delta r t _ _ _ => t ≠ c.target ∨ r ≠ c.reg
         | .checkpoint r t _ _ => t ≠ c.target ∨ r ≠ c.reg
         | .unavailable r t => t ≠ c.target ∨ r ≠ c.reg) :
    handleFrame apply c f = c := by
  cases f <;> simp [handleFrame, h]

theorem gap_preserves_state (apply : View I M → DeltaOp I M → Option (View I M))
    (c : Client I M) (base cut : Nat) (op : DeltaOp I M)
    (hFollow : c.resyncing = false)
    (hFresh : c.applied < cut)
    (hGap : base ≠ c.applied) :
    handleFrame apply c (.delta c.reg c.target base cut op) = { c with resyncing := true } := by
  simp [handleFrame, hFollow, Nat.not_le.mpr hFresh, hGap]

theorem failed_apply_preserves_state (apply : View I M → DeltaOp I M → Option (View I M))
    (c : Client I M) (cut : Nat) (op : DeltaOp I M)
    (hFollow : c.resyncing = false)
    (hFresh : c.applied < cut)
    (hFail : apply c.installed op = none) :
    handleFrame apply c (.delta c.reg c.target c.applied cut op) = { c with resyncing := true } := by
  simp [handleFrame, hFollow, Nat.not_le.mpr hFresh, hFail]

theorem resync_restores_exact (apply : View I M → DeltaOp I M → Option (View I M))
    (win : Nat) (log : List I) (metaAt : Nat → M)
    (c : Client I M) (cut : Nat)
    (hResync : c.resyncing = true)
    (hAdvance : c.applied ≤ cut) :
    let next := handleFrame apply c (.checkpoint c.reg c.target cut (trueView win log metaAt cut))
    next.installed = trueView win log metaAt cut ∧
    next.applied = cut ∧
    c.applied ≤ next.applied ∧
    next.resyncing = false := by
  simp [handleFrame, hResync, Nat.not_lt.mpr hAdvance, hAdvance]

theorem ring_bounded (r : Ring α) (seed : α) :
    (pushRing r seed).entries.length ≤ r.capacity := by
  simp only [pushRing, List.length_drop]
  omega

#print axioms delta_exact
#print axioms stale_ignored
#print axioms wrong_identity_ignored
#print axioms gap_preserves_state
#print axioms failed_apply_preserves_state
#print axioms resync_restores_exact
#print axioms ring_bounded
end WireDelta
