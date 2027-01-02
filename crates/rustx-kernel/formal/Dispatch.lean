namespace Dispatch

inductive Foreground where
  | vacant | runnable | cancelled
  deriving DecidableEq
inductive Job where
  | none | ready | claimed
  deriving DecidableEq
inductive Choice where
  | idle | schedule | run | inbox | goal | cleanup
  deriving DecidableEq

-- Eligibility is expressed separately for each outcome.
def eligible (stop queued : Bool) (p : Foreground) (j : Job) : Choice → Bool :=
  let free := j != .claimed
  let live := free && !stop
  let fresh := live && p == .vacant
  fun
    | .idle => free && stop && p == .vacant
    | .cleanup => free && (p == .cancelled || (stop && p != .vacant))
    | .schedule => j == .claimed || (fresh && !queued && j == .ready)
    | .run => live && p == .runnable
    | .inbox => fresh && queued
    | .goal => fresh && !queued && j == .none

def choices := [Choice.idle, .schedule, .run, .inbox, .goal, .cleanup]

theorem owner (s q : Bool) (p : Foreground) :
    choices.filter (eligible s q p .claimed) = [.schedule] := by
  cases s <;> cases q <;> cases p <;> rfl

theorem stopOnlyCloses (q : Bool) (p : Foreground) (j : Job) :
    choices.filter (eligible true q p j) =
      if j = .claimed then [.schedule] else if p ≠ .vacant then [.cleanup] else [.idle] := by
  cases q <;> cases p <;> cases j <;> rfl

theorem aborted (s q : Bool) (j : Job) :
    choices.filter (eligible s q .cancelled j) =
      if j = .claimed then [.schedule] else [.cleanup] := by
  cases s <;> cases q <;> cases j <;> rfl

theorem single (s q : Bool) (p : Foreground) (j : Job) :
    (choices.filter (eligible s q p j)).length = 1 := by
  cases s <;> cases q <;> cases p <;> cases j <;> decide

-- A committed Begin without an attempt still occupies the foreground.
def project (task : Option (Option Nat)) (abortedAttempt : Option Nat) : Foreground :=
  match task with
  | none => .vacant
  | some attempt =>
    if attempt.isSome && attempt == abortedAttempt then .cancelled
    else .runnable

theorem detached (a : Option Nat) (s q : Bool) (j : Job) :
    choices.filter (eligible s q (project (some none) a) j) =
      if j = .claimed then [.schedule] else if s then [.cleanup]
      else [.run] := by
  cases s <;> cases q <;> cases j <;> rfl

theorem cancelledOwner (a : Nat) :
    project (some (some a)) (some a) = .cancelled := by
  simp [project]

theorem staleAbort (a old : Nat) (different : a ≠ old) :
    project (some (some a)) (some old) = .runnable := by
  simp [project, different]

def ready (q : Bool) (j : Job) (abortedAttempt : Option Nat)
    (slot : Option (Option Nat × α)) : Option α :=
  if eligible false q (project (slot.map Prod.fst) abortedAttempt) j .run
  then slot.map Prod.snd else none

theorem completed (q : Bool) (j : Job) (a : Option Nat) :
    ready q j a (α := α) none = none := by
  simp [ready]

theorem restart (task : α) (q : Bool) (j : Job) (a : Option Nat) (owner : Option Nat)
    (free : j ≠ .claimed) (live : owner.isSome = true → owner ≠ a) :
    ready q j a (some (owner, task)) = some task := by
  cases owner <;> cases j <;> simp_all [ready, project, eligible]

inductive Hold where
  | open | preparation | user
  deriving DecidableEq

def lift (h : Hold) (human : Bool) : Bool :=
  match h with
  | .open | .preparation => false
  | .user => !human

def direct (h : Hold) (human occupied claimed : Bool) : Bool :=
  let p := if occupied then Foreground.runnable else .vacant
  let j := if claimed then Job.claimed else .none
  eligible (h == .user && !human) true p j .inbox

theorem arrival (h : Hold) (human : Bool) (p : Foreground) (j : Job) :
    direct h human (p != .vacant) (j == .claimed) =
    eligible (lift h human) true p j .inbox := by
  cases h <;> cases human <;> cases p <;> cases j <;> rfl

#print axioms arrival
#print axioms restart
#print axioms single
#print axioms stopOnlyCloses
#print axioms owner
#print axioms aborted
#print axioms detached
#print axioms cancelledOwner
#print axioms staleAbort
#print axioms completed
end Dispatch
