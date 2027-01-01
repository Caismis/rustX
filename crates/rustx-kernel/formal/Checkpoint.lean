namespace Checkpoint

inductive Job where
  | empty
  | prepare (input : Nat)
  | request (frozen : Nat)
  | sleep (frozen due : Nat)
  | tools (assistant : Nat)
  | after (assistant result : Nat)
  | stop (boundary : Nat)
  | done
  deriving DecidableEq, Repr

inductive Fact where
  | submit (input : Nat)
  | start (snapshot : Nat)
  | delay (due : Nat)
  | retry (snapshot : Nat)
  | intent (assistant : Nat)
  | result (payload : Nat)
  | boundary (plan : Nat)
  | steer (input : Nat)
  | finish (answer : Nat)
  | interrupt
  deriving DecidableEq, Repr

-- One ordinary submission, any number of tool rounds. A snapshot names a
-- released request. A result may report an interrupted external effect.
inductive Pi : Job → Fact → Job → Prop
  | submit : Pi .empty (.submit i) (.prepare i)
  | start : Pi (.prepare i) (.start k) (.request k)
  | postpone : Pi (.request k) (.delay t) (.sleep k t)
  | retry : Pi (.sleep k t) (.retry n) (.request n)
  | launch : Pi (.request k) (.intent a) (.tools a)
  | join : Pi (.tools a) (.result r) (.after a r)
  | follow : Pi (.after a r) (.start k) (.request k)
  | stop : Pi (.request k) (.boundary p) (.stop p)
  | steer : Pi (.request k) (.steer i) (.prepare i)
  | wake : Pi (.stop p) (.steer i) (.prepare i)
  | finish : Pi (.request k) (.finish a) .done
  | accept : Pi (.stop p) (.finish a) .done
  | cancel : j ≠ .empty → j ≠ .done → Pi j .interrupt .done

def write : Job → Fact → Option Job
  | .empty, .submit i => some (.prepare i)
  | .prepare _, .start n | .after .., .start n | .sleep .., .retry n => some (.request n)
  | .request k, .delay t => some (.sleep k t)
  | .request _, .intent a => some (.tools a)
  | .tools a, .result r => some (.after a r)
  | .request _, .boundary p => some (.stop p)
  | .stop _, .steer i | .request _, .steer i => some (.prepare i)
  | .request _, .finish _ | .stop _, .finish _ => some .done
  | .empty, _ | .done, _ => none
  | _, .interrupt => some .done
  | _, _ => none

theorem total (h : Pi old f new) : write old f = some new := by
  cases h with
  | cancel a b => cases old <;> simp_all [write]
  | _ => rfl

theorem refines (old new : Job) (f : Fact) (h : write old f = some new) :
    Pi old f new := by
  cases f <;> cases old <;> simp [write] at h <;> subst new <;> constructor <;> simp

structure Row where
  job : Job := .empty
  ledger : List Fact := []
  deriving Repr

inductive Published : Row → Prop
  | empty : Published {}
  | append : Published s → Pi s.job f j → Published ⟨j, f :: s.ledger⟩

inductive Operation where
  | idle | prepare (id : Nat)
  | send (snapshot : Nat) | recover (snapshot : Nat) | wait (snapshot due : Nat)
  | execute (assistant : Nat) | unknown (assistant : Nat)
  | continueWith (assistant result : Nat) | stop (plan : Nat)
  deriving DecidableEq, Repr

def select (grant : Bool) : Job → Operation
  | .empty | .done => .idle
  | .prepare i => .prepare i
  | .request n => if grant then .send n else .recover n
  | .sleep k t => .wait k t
  | .tools a => if grant then .execute a else .unknown a
  | .after a r => .continueWith a r
  | .stop p => .stop p

structure Host where
  row : Row := {}
  draft : Option Fact := none
  grant : Bool := false
  started : Nat := 0
  deriving Repr

inductive Action where
  | stage (f : Fact)
  | commit | rollback | kill | dispatch | read | fork
  deriving Repr

def step (s : Host) : Action → Host
  | .stage f => if s.draft.isNone then { s with draft := some f } else s
  | .commit =>
    match s.draft with
    | none => s
    | some f =>
      match write s.row.job f with
      | none => { s with draft := none }
      | some j => { s with row := ⟨j, f :: s.row.ledger⟩, draft := none, grant := true }
  | .kill => { s with draft := none, grant := false }
  | .rollback => { s with draft := none }
  | .dispatch =>
    match select s.grant s.row.job with
    | .execute _ => { s with grant := false, started := s.started + 1 }
    | .send _ => { s with grant := false }
    | _ => s
  | .read | .fork => s

def run : Host → List Action → Host
  | s, [] => s
  | s, a :: xs => run (step s a) xs

theorem validStep (s : Host) (a : Action) (h : Published s.row) :
    Published (step s a).row := by
  cases a <;> simp only [step] <;> try exact h
  · split <;> exact h
  · split <;> try exact h
    split <;> try exact h
    exact .append h (refines _ _ _ (by assumption))
  · split <;> exact h

theorem valid (s : Host) (as : List Action) (h : Published s.row) :
    Published (run s as).row := by
  induction as generalizing s with
  | nil => exact h
  | cons a _ ih => exact ih _ (validStep s a h)

theorem retained (s : Host) (as : List Action) :
    ∃ added, (run s as).row.ledger = added ++ s.row.ledger := by
  induction as generalizing s with
  | nil => exact ⟨[], rfl⟩
  | cons a as ih =>
    obtain ⟨added, eq⟩ := ih (step s a)
    simp only [run, eq]
    cases a <;> simp only [step] <;> try exact ⟨added, rfl⟩
    · split <;> exact ⟨added, rfl⟩
    · split <;> try exact ⟨added, rfl⟩
      split <;> try exact ⟨added, rfl⟩
      rename_i f _ _ _ _
      exact ⟨added ++ [f], by simp⟩
    · split <;> exact ⟨added, rfl⟩

theorem passive (s : Host) (as : List Action) :
    run s (.read :: .fork :: as) = run s as := by rfl

theorem rollback (s : Host) (f : Fact) (h : s.draft = none) :
    run s [.stage f, .rollback] = s := by cases s; simp_all [run, step]

theorem cutBefore (s : Host) (f : Fact) :
    run s [.stage f, .kill] = step s .kill := by
  simp only [run, step]
  split <;> rfl

theorem cutAfter (s : Host) (f : Fact) (j : Job) (free : s.draft = none)
    (h : write s.row.job f = some j) :
    run s [.stage f, .commit, .kill] = ⟨⟨j, f :: s.row.ledger⟩, none, false, s.started⟩ := by
  simp [run, step, free, h]

theorem noResubmit (s : Host) (i : Nat) (free : s.draft = none)
    (busy : s.row.job ≠ .empty) : run s [.stage (.submit i), .commit] = s := by
  have h : write s.row.job (.submit i) = none := by cases j : s.row.job <;> simp_all [write]
  cases s; simp_all [run, step]

theorem sameInput (i : Nat) :
    let s := run {} [.stage (.submit i), .commit]
    select s.grant s.row.job = .prepare i ∧
      select (step s .kill).grant (step s .kill).row.job = .prepare i := by
  exact ⟨rfl, rfl⟩

theorem follow (s : Host) (a r : Nat) (free : s.draft = none) (old : s.row.job = .tools a) :
    let s' := run s [.stage (.result r), .commit]
    select s'.grant s'.row.job = .continueWith a r ∧
      select (step s' .kill).grant (step s' .kill).row.job = .continueWith a r := by
  simp [run, step, free, old, write, select]

theorem noReplay (s : Host) (a : Nat) (h : s.row.job = .tools a) :
    select (step s .kill).grant (step s .kill).row.job = .unknown a := by
  simp [step, select, h]

theorem frozen (s : Host) (k : Nat) (h : s.row.job = .request k) :
    select (step s .kill).grant (step s .kill).row.job = .recover k := by
  simp [step, select, h]


def allowance : List Fact → Nat
  | [] => 0
  | .intent _ :: tail => allowance tail + 1
  | _ :: tail => allowance tail

def credit : Job → Bool → Nat
  | .tools _, true => 1
  | _, _ => 0

def funded (s : Host) : Prop :=
  s.started + credit s.row.job s.grant ≤ allowance s.row.ledger

theorem release (h : Pi old f new) (fs : List Fact) :
    allowance (f :: fs) = allowance fs + credit new true := by
  cases h <;> rfl

theorem charge (s : Host) (a : Action) (h : funded s) : funded (step s a) := by
  unfold funded at h ⊢
  cases a <;> simp only [step] <;> try exact h
  · split <;> exact h
  · split <;> try exact h
    split <;> try exact h
    rename_i f _ _ j written
    rw [release (refines _ _ _ written)]
    exact Nat.add_le_add_right (Nat.le_of_add_right_le h) _
  · cases s.row.job <;> simp [credit] <;> exact Nat.le_of_add_right_le h
  · cases e : s.row.job <;> cases g : s.grant <;> simp [e, g, select, credit] at h ⊢ <;> exact h

theorem limited (as : List Action) :
    let s := run {} as
    s.started ≤ allowance s.row.ledger := by
  suffices aux : ∀ (s : Host) (xs : List Action), funded s → funded (run s xs) by
    exact Nat.le_of_add_right_le (aux {} as (Nat.le_refl 0))
  intro s xs h
  induction xs generalizing s with
  | nil => exact h
  | cons a _ ih => exact ih _ (charge s a h)

def submissions : List Fact → Nat
  | [] => 0
  | .submit _ :: fs => submissions fs + 1
  | _ :: fs => submissions fs

def opened : Job → Nat
  | .empty => 0
  | _ => 1

theorem unique (p : Published s) : submissions s.ledger = opened s.job := by
  induction p with
  | empty => rfl
  | @append s f j prev arrow ih =>
    generalize eq : s.job = k at arrow ih
    cases arrow <;> simp_all [opened, submissions]

theorem noDuplicate (xs : List Action) :
    submissions (run {} xs).row.ledger ≤ 1 := by
  rw [unique (valid _ _ .empty)]
  cases (run {} xs).row.job <;> simp [opened]

theorem direct (s : Host) (others : List Fact) :
    select s.grant {s.row with ledger := others}.job = select s.grant s.row.job := by rfl


theorem finalStep (s : Host) (a : Action) (h : s.row.job = .done) :
    (step s a).row = s.row := by
  cases a <;> simp only [step, h, select] <;> try rfl
  · split <;> rfl
  · split <;> try rfl
    rename_i f _
    cases f <;> rfl

theorem finalRun (s : Host) (xs : List Action) (h : s.row.job = .done) :
    (run s xs).row = s.row := by
  induction xs generalizing s with
  | nil => rfl
  | cons a _ ih =>
    have head := finalStep s a h
    exact (ih _ (by rw [head, h])).trans head

theorem coldCuts (s : Host) (n : Nat) :
    run (step s .kill) (List.replicate n .kill) = step s .kill := by
  induction n with
  | zero => rfl
  | succ n ih => rw [List.replicate_succ]; exact ih

#print axioms finalStep
#print axioms finalRun
#print axioms coldCuts
#print axioms refines
#print axioms total
#print axioms validStep
#print axioms valid
#print axioms retained
#print axioms passive
#print axioms rollback
#print axioms cutBefore
#print axioms cutAfter
#print axioms noResubmit
#print axioms sameInput
#print axioms follow
#print axioms noReplay
#print axioms frozen
#print axioms release
#print axioms charge
#print axioms limited
#print axioms unique
#print axioms noDuplicate
#print axioms direct
end Checkpoint
