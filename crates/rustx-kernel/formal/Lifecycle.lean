namespace Lifecycle

structure Frozen where
  input : Nat
  selection : Nat
  parent : Nat

inductive Phase where
  | fresh | armed | unknown | closed
  deriving DecidableEq
open Phase

structure State where
  roots : Nat → Option Frozen
  head : Nat
  phase : Phase
  sends : Nat

inductive Event where
  | branch (key : Nat) (payload : Frozen)
  | failedCommit | observe | crash | deliver | dispatch | recover | finish

def advance (s : State) : Event → State
  | .branch k v =>
    if (s.roots k).isNone && (s.roots v.parent).isSome then
      { s with roots := fun j => if j = k then some v else s.roots j, head := k }
    else s
  | .failedCommit | .observe => s
  | .deliver => if s.phase = fresh then { s with phase := armed } else s
  | .dispatch =>
    if s.phase = armed then { s with phase := unknown, sends := s.sends+1 } else s
  | .crash => if s.phase = armed then { s with phase := unknown } else s
  | .recover => if s.phase = unknown then { s with phase := closed } else s
  | .finish => { s with phase := closed }

def run (s : State) : List Event → State
  | [] => s
  | x :: xs => run (advance s x) xs

def visible (s : State) : Bool := s.phase != closed

theorem retained (s : State) (k : Nat) (v : Frozen) (h : s.roots k = some v)
    (xs : List Event) : (run s xs).roots k = some v := by
  induction xs generalizing s with
  | nil => exact h
  | cons x xs ih =>
    apply ih
    cases x <;> simp [advance, h] <;> split <;> simp [h]
    rename_i key value cond
    by_cases eq : k = key
    · subst key; simp [h] at cond
    · simp [eq, h]

theorem committed (s : State) (k : Nat) (v : Frozen) (free : s.roots k = none)
    (parent : (s.roots v.parent).isSome) (xs : List Event) :
    (run s (.branch k v :: xs)).roots k = some v := by
  exact retained (advance s (.branch k v)) k v (by simp [advance, free, parent]) xs

theorem failedAtomic (s : State) (xs : List Event) :
    run s (.failedCommit :: xs) = run s xs := by rfl

def safe (s : State) : Prop :=
  s.sends ≤ 1 ∧ ((s.phase = fresh ∨ s.phase = armed) → s.sends = 0)

theorem once (s : State) (h : safe s) (xs : List Event) : safe (run s xs) := by
  induction xs generalizing s with
  | nil => exact h
  | cons x xs ih =>
    apply ih
    cases x <;> simp only [advance] <;> try exact h
    all_goals
      cases p : s.phase <;> simp [safe, p] at h ⊢ <;> (try split) <;> simp_all

theorem invisible (s : State) (h : s.phase = closed) (xs : List Event) :
    visible (run s xs) = false := by
  induction xs generalizing s with
  | nil => simp [run, visible, h]
  | cons x xs ih =>
    apply ih
    cases x <;> simp [advance, h] <;> split <;> simp [h]

-- A logical row probe is one lookup or one write. History is behind a root.
structure Store where
  suffix : List Nat
  active : List Phase

inductive Probe where
  | parent | newRoot | head | active | settle

def recoverRows : List Phase → List Probe
  | [] => []
  | p :: ps => .active :: (if p = unknown then .settle :: recoverRows ps else recoverRows ps)

def work (db : Store) : List Probe := [.parent, .newRoot, .head] ++ recoverRows db.active

theorem bound (db : Store) : (work db).length ≤ 3 + 2 * db.active.length := by
  suffices aux : ∀ ps, (recoverRows ps).length ≤ 2 * ps.length by
    unfold work
    rw [List.length_append]
    exact Nat.add_le_add_left (aux db.active) 3
  intro ps
  induction ps with
  | nil => simp [recoverRows]
  | cons p ps ih =>
    cases p <;> simp [recoverRows, Nat.mul_succ] <;>
      first | exact ih | exact Nat.le_trans ih (Nat.le_succ _)

theorem suffixIndependent (db : Store) (other : List Nat) :
    work { db with suffix := other } = work db := by rfl

#print axioms retained
#print axioms committed
#print axioms failedAtomic
#print axioms once
#print axioms invisible
#print axioms bound
#print axioms suffixIndependent
end Lifecycle

namespace Lifecycle

structure Receipt where
  payload : Nat
  target : Nat
  deriving DecidableEq

abbrev Ledger := Nat → Option Receipt

-- Operation keys include the caller scope. Only a fresh key creates a fork.
def accept (l : Ledger) (key : Nat) (r : Receipt) : Ledger :=
  fun j => if j = key && (l key).isNone then some r else l j

def applyAll (l : Ledger) : List (Nat × Receipt) → Ledger
  | [] => l
  | (k,r) :: xs => applyAll (accept l k r) xs

theorem fixedReceipt (l : Ledger) (k : Nat) (r : Receipt) (hit : l k = some r)
    (xs : List (Nat × Receipt)) : applyAll l xs k = some r := by
  induction xs generalizing l with
  | nil => exact hit
  | cons entry xs ih =>
    obtain ⟨j,v⟩ := entry
    apply ih
    by_cases same : k = j
    · subst j; simp [accept, hit]
    · simp [accept, hit, same]

theorem singleFork (l : Ledger) (k : Nat) (r : Receipt) (fresh : l k = none)
    (xs : List (Nat × Receipt)) : applyAll (accept l k r) xs k = some r :=
  fixedReceipt _ k r (by simp [accept, fresh]) xs

def settle (owner caller : Nat) (old : Option Nat) (result : Nat) :=
  if owner = caller && old.isNone then some result else old

theorem fenced (owner caller result : Nat) (old : Option Nat) (stale : owner ≠ caller) :
    settle owner caller old result = old := by simp [settle, stale]

theorem firstWins (owner result : Nat) (xs : List (Nat × Nat)) :
    xs.foldl (fun old x => settle owner x.1 old x.2) (some result) = some result := by
  induction xs with
  | nil => rfl
  | cons x xs ih => simpa [settle] using ih

#print axioms fixedReceipt
#print axioms singleFork
#print axioms fenced
#print axioms firstWins
end Lifecycle
