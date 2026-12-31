namespace CodeModeReplay

inductive Approval where
  | ordinary | waiting | approved | lost
  deriving DecidableEq

def Approval.reopen : Approval → Approval
  | .ordinary => .ordinary
  | _ => .lost

structure Cursor where
  frontier : Nat
  started : Nat
  atStop : Option Nat
  approval : Approval

inductive Step : Cursor → Cursor → Prop where
  | checkpoint (s : Cursor) (n : Nat) (monotone : s.frontier ≤ n) :
      Step s { s with frontier := n }
  | request (s : Cursor) (clear : s.approval = .ordinary) :
      Step s { s with approval := .waiting }
  | allow (s : Cursor) (pending : s.approval = .waiting) :
      Step s { s with approval := .approved }
  | dispatch (s : Cursor) (live : s.atStop = none) (ready : s.started < s.frontier)
      (authorized : s.approval = .ordinary ∨ s.approval = .approved) :
      Step s { s with started := s.started + 1, approval := .ordinary }
  | stop (s : Cursor) (live : s.atStop = none) :
      Step s { s with atStop := some s.started }
  | reopen (s : Cursor) : Step s { s with approval := s.approval.reopen }

inductive Reachable : Cursor → Prop where
  | initial : Reachable ⟨0, 0, none, .ordinary⟩
  | advance {s t : Cursor} : Reachable s → Step s t → Reachable t

theorem dispatch_requires_checkpoint {s : Cursor} (trace : Reachable s) :
    s.started ≤ s.frontier := by
  induction trace with
  | initial => exact Nat.le_refl _
  | advance _ step ih =>
    cases step with
    | checkpoint _ monotone => exact Nat.le_trans ih monotone
    | dispatch _ ready _ => exact ready
    | stop | reopen | request | allow => exact ih

theorem no_start_after_stop {s : Cursor} (trace : Reachable s) (n : Nat)
    (stopped : s.atStop = some n) : s.started = n := by
  induction trace with
  | initial => contradiction
  | advance _ step ih =>
    cases step with
    | checkpoint | reopen | request | allow => exact ih stopped
    | dispatch live _ _ => simp [live] at stopped
    | stop => exact Option.some.inj stopped

theorem no_approval_after_crash (a : Approval) (asked : a ≠ .ordinary) :
    a.reopen = .lost := by
  cases a <;> first | contradiction | rfl

theorem lost_approval_cannot_start {s t : Cursor} (step : Step s t)
    (lost : s.approval = .lost) : t.approval = .lost ∧ t.started = s.started := by
  cases step with
  | checkpoint | stop => exact ⟨lost, rfl⟩
  | request clear => simp [lost] at clear
  | allow pending => simp [lost] at pending
  | dispatch _ _ authorized => simp [lost] at authorized
  | reopen => simp [lost, Approval.reopen]

#print axioms no_approval_after_crash
#print axioms lost_approval_cannot_start
#print axioms dispatch_requires_checkpoint
#print axioms no_start_after_stop
end CodeModeReplay
