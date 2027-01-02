namespace Rebuild

-- One logical turn. The ordinal of its failed request identifies the immutable
-- correction source. Counts observe committed facts, never drive dispatch.
inductive Phase where
  | request | corrective | compact | activate | prepared | retry | failed | done
  deriving DecidableEq, Repr

structure Row where
  phase : Phase := .request
  source : Option Nat := none
  lost : Nat := 0
  -- Last committed primary snapshot, including the first request.
  requests : Nat := 1
  transient : Nat := 0
  overflow : Nat := 0
  hint : Option Nat := none
  -- Ghost journal counters for the same turn.
  failures : Nat := 0
  corrections : Nat := 0
  compactions : Nat := 0
  schedules : Nat := 0
  waits : Nat := 0
  deriving Repr

inductive Event where
  | anomaly | overflow | transient | success | compacted | schedule | start | reclaim
  deriving Repr

def closed (s : Row) := s.phase = Phase.failed ∨ s.phase = Phase.done

def reject (s : Row) : Row := { s with phase := .failed, failures := s.failures + 1 }

-- An invalid delivery does nothing. Failed generation and its immediate
-- disposition are one write. A summary installation and its later schedule
-- are two writes separated by the replayable Activate checkpoint.
def write (s : Row) : Event → Row
  | .anomaly =>
    if s.phase = .request then
      if s.source = none then
        { s with
          phase := .corrective, source := some s.requests,
          failures := s.failures + 1, corrections := s.corrections + 1 }
      else reject s
    else s
  | .overflow =>
    if s.phase = .request then
      if s.overflow = 0 then { s with phase := .compact, failures := s.failures + 1 }
      else reject s
    else s
  | .transient =>
    if s.phase = .request then
      if s.transient < 2 then
        { s with phase := .retry, waits := s.waits + 1, failures := s.failures + 1 }
      else reject s
    else s
  | .success => if s.phase = .request then { s with phase := .done } else s
  | .compacted =>
    if s.phase = .compact then
      { s with phase := .activate, compactions := s.compactions + 1 }
    else s
  | .schedule =>
    if s.phase = .activate then
      { s with phase := .prepared, schedules := s.schedules + 1 }
    else s
  | .start =>
    if s.phase = .corrective ∨ s.phase = .prepared ∨ s.phase = .retry then
      { s with
        phase := .request, requests := s.requests + 1, lost := 0,
        hint := s.source, transient := s.transient + (if s.phase = .retry then 1 else 0),
        overflow := s.overflow + (if s.phase = .prepared then 1 else 0) }
    else s
  | .reclaim =>
    if s.phase = .request ∨ s.phase = .failed ∨ s.phase = .done then s
    else if s.lost + (if s.phase = .retry then 0 else 1) < 5 then
      { s with lost := s.lost + 1 }
    else { s with phase := .failed }

def Safe (s : Row) : Prop :=
  s.corrections = (if s.source = none then 0 else 1) ∧
  s.compactions ≤ 1 ∧ s.schedules ≤ s.compactions ∧
  (s.phase = .compact → s.compactions = 0 ∧ s.overflow = 0) ∧
  (s.phase = .activate → s.compactions = 1 ∧ s.schedules = 0 ∧ s.overflow = 0) ∧
  (s.phase = .prepared → s.compactions = 1 ∧ s.schedules = 1 ∧ s.overflow = 0) ∧
  (s.phase = .request ∨ s.phase = .retry ∨ s.phase = .corrective →
    s.compactions = s.overflow ∧ s.schedules = s.overflow) ∧
  (s.phase = .request → s.hint = s.source) ∧
  (s.phase = .retry → s.transient < 2 ∧ s.waits = s.transient + 1) ∧
  (s.phase ≠ .retry → s.phase ≠ .failed → s.waits = s.transient) ∧ s.transient ≤ 2 ∧
  (s.phase = .request → s.requests = s.failures + 1) ∧
  (s.phase = .compact ∨ s.phase = .activate ∨ s.phase = .prepared ∨
   s.phase = .retry ∨ s.phase = .corrective → s.requests = s.failures)

theorem initial : Safe {} := by simp [Safe]

set_option maxHeartbeats 1600000 in
theorem preserves (s : Row) (e : Event) (h : Safe s) : Safe (write s e) := by
  unfold Safe at h
  cases e <;> cases p : s.phase <;> simp [write, p] <;> try exact h
  all_goals repeat' split
  all_goals rcases h with ⟨a,b,c,d,f,g,i,j,k,l,m,n,o⟩
  -- Keep arithmetic constructive for the runner's axiom audit.
  all_goals simp_all [Safe, reject, -Nat.add_right_eq_self, -Nat.add_left_eq_self,
    -Nat.self_eq_add_right, -Nat.self_eq_add_left] <;> omega

#print axioms initial
#print axioms preserves

-- A crash discards an unpublished transaction. A cold request already
-- started, so its sole disposition is interrupted backoff or exhaustion.
structure Host where
  row : Row := {}
  pending : Option Event := none
  cold : Bool := false

inductive Action where
  | stage (e : Event) | commit | rollback | kill | reopen

def recover (r : Row) : Row :=
  if r.phase = .request then write r .transient else write r .reclaim

def tick (h : Host) : Action → Host
  | .stage e => if h.cold then h else { h with pending := some e }
  | .commit => match h.pending with
    | none => h
    | some e => { h with row := write h.row e, pending := none }
  | .rollback => { h with pending := none }
  | .kill => { row := h.row, cold := true }
  | .reopen => if h.cold then { row := recover h.row } else h

theorem atomic (h : Host) (e : Event) :
    (tick (tick h (.stage e)) .kill).row = h.row ∧
    (tick (tick h (.stage e)) .rollback).row = h.row := by
  cases c : h.cold <;> simp [tick, c]

theorem replay (h : Host) :
    (tick (tick h .kill) .reopen).row = recover h.row := by rfl

theorem remains (h : Host) (a : Action) (ok : Safe h.row) : Safe (tick h a).row := by
  cases a <;> simp only [tick] <;> repeat' split
  all_goals first | exact ok | exact preserves _ _ ok | skip
  change Safe (recover h.row)
  unfold recover
  split <;> exact preserves _ _ ok

def run (h : Host) (xs : List Action) := xs.foldl tick h

theorem inductiveTrace (xs : List Action) : Safe (run {} xs).row := by
  suffices ∀ h : Host, Safe h.row → Safe (run h xs).row from this {} initial
  induction xs with
  | nil => exact fun _ h => h
  | cons a _ ih => exact fun h ok => ih (tick h a) (remains h a ok)

theorem stable (s : Row) (e : Event) (i : Nat) (h : s.source = some i) :
    (write s e).source = some i := by
  cases e <;> simp only [write, h] <;> repeat' split
  all_goals simp_all [reject]

theorem exhausted (s : Row) (p : s.phase = .request) (spent : s.source ≠ none) :
    (write s .anomaly).phase = .failed := by simp [write, reject, p, spent]

theorem activation (s : Row) (p : s.phase = .activate) :
    (write s .schedule).phase = .prepared ∧
    (write s .schedule).compactions = s.compactions := by simp [write, p]

theorem terminal (s : Row) (e : Event) (p : closed s) : write s e = s := by
  rcases p with p | p <;> cases e <;> simp [write, p]

#print axioms atomic
#print axioms replay
#print axioms remains
#print axioms inductiveTrace
#print axioms stable
#print axioms exhausted
#print axioms activation
#print axioms terminal

def tx (e : Event) : List Action := [.stage e, .commit]
def cut : List Action := [.kill, .reopen]
def emit (label : String) (actions : List Action) : IO Unit := do
  let r := (run {} actions).row
  let phase := (reprStr r.phase).splitOn "." |>.getLast!
  let counts := [r.requests, r.failures, r.corrections, r.compactions, r.schedules,
                 r.waits, r.transient, r.overflow, r.hint.isSome.toNat]
  IO.println (String.intercalate "\t" (label :: phase :: counts.map toString))

end Rebuild

open Rebuild
def main : IO Unit := do
  let correction := tx .anomaly
  let compact := tx .overflow
  let activate := compact ++ cut ++ tx .compacted
  let prepared := activate ++ cut ++ tx .schedule
  let corrected := correction ++ cut ++ tx .start
  let compacted := prepared ++ cut ++ tx .start
  emit "corrective" correction
  emit "compact" compact
  emit "activate" activate
  emit "prepared" prepared
  emit "corrected" corrected
  emit "compacted" compacted
  emit "exhausted" (corrected ++ tx .anomaly)
  emit "interrupted" (corrected ++ cut)
  emit "repeated" (corrected ++ cut ++ cut ++ tx .start ++ tx .anomaly)
  emit "combined" (corrected ++ prepared ++ cut ++ tx .start ++ tx .success)
  emit "rollback" [.stage .anomaly, .kill]
  emit "limit" (activate ++ cut ++ cut ++ cut ++ cut)
