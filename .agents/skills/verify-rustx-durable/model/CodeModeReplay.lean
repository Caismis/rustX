namespace CodeModeReplay

structure Cursor where
  frontier : Nat
  started : Nat
  atStop : Option Nat

inductive Step : Cursor → Cursor → Prop where
  | checkpoint (s : Cursor) (n : Nat) (monotone : s.frontier ≤ n) :
      Step s { s with frontier := n }
  | dispatch (s : Cursor) (live : s.atStop = none) (ready : s.started < s.frontier) :
      Step s { s with started := s.started + 1 }
  | stop (s : Cursor) (live : s.atStop = none) :
      Step s { s with atStop := some s.started }
  | reopen (s : Cursor) : Step s s

inductive Reachable : Cursor → Prop where
  | initial : Reachable ⟨0, 0, none⟩
  | advance {s t : Cursor} : Reachable s → Step s t → Reachable t

theorem dispatch_requires_checkpoint {s : Cursor} (trace : Reachable s) :
    s.started ≤ s.frontier := by
  induction trace with
  | initial => exact Nat.le_refl _
  | advance _ step ih =>
    cases step with
    | checkpoint _ monotone => exact Nat.le_trans ih monotone
    | dispatch _ ready => exact ready
    | stop | reopen => exact ih

theorem no_start_after_stop {s : Cursor} (trace : Reachable s) (n : Nat)
    (stopped : s.atStop = some n) : s.started = n := by
  induction trace with
  | initial => contradiction
  | advance _ step ih =>
    cases step with
    | checkpoint | reopen => exact ih stopped
    | dispatch live _ => simp [live] at stopped
    | stop => exact Option.some.inj stopped

#print axioms dispatch_requires_checkpoint
#print axioms no_start_after_stop
end CodeModeReplay
