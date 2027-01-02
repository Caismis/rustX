namespace Mixed

-- Direct unsafe calls in one validated, still-open attempt. Each occurrence
-- owns a wait. Resume computes the plan after a crash.
inductive Fact where
  | pending (id : Nat)
  | closed
  | granted | running
  | started
  | committed (result : Nat)

inductive Plan where
  | park (id : Nat)
  | cancel | unknown | launch
  | reuse (result : Nat)

def resume : Fact → Plan
  | .pending id => .park id
  | .closed => .cancel
  | .started => .unknown
  | .committed r => .reuse r
  | .granted => .cancel
  | .running => .unknown

-- Even splicing any partial pass into the next complete pass preserves every slot.
def rebuild (facts : List Fact) : List Nat → List Plan
  | [] => facts.map resume
  | n :: cuts => (facts.take n).map resume ++ (rebuild facts cuts).drop n

theorem restart (facts : List Fact) (cuts : List Nat) :
    rebuild facts cuts = facts.map resume := by
  induction cuts with
  | nil => rfl
  | cons n cuts ih =>
    simp [rebuild, ih, List.map_drop]

theorem occurrence (left right : List Fact) (f : Fact) (cuts : List Nat) :
    rebuild (left ++ f :: right) cuts =
      left.map resume ++ resume f :: right.map resume := by
  simp [restart]

theorem parked (id : Nat) : resume (.pending id) = .park id := by rfl
theorem closed : resume .closed = .cancel := by rfl
theorem interrupted : resume .started = .unknown := by rfl
theorem committed (r : Nat) : resume (.committed r) = .reuse r := by rfl

#print axioms restart
#print axioms occurrence
#print axioms parked
#print axioms closed
#print axioms interrupted
#print axioms committed

-- One fresh wait id per occurrence. Answer includes durable closure. Start
-- and finish represent committed events. A crash fences the old executor.
inductive Event where
  | answer (id : Nat) (allow : Bool)
  | start
  | finish (result : Nat)
  | crash

def advance : Fact → Event → Fact
  | .pending id, .answer token allow =>
    if token = id then (if allow then .granted else .closed) else .pending id
  | .granted, .start => .running
  | .running, .finish r => .committed r
  | .granted, .crash => .closed
  | .running, .crash => .started
  | f, _ => f

-- The batch reducer routes local events by validated occurrence.
abbrev Batch := Nat → Fact
abbrev Input := Nat × Event

def step (b : Batch) (a : Input) : Batch :=
  fun i => if a.2 matches .crash then advance (b i) .crash
           else if i = a.1 then advance (b i) a.2 else b i

def localEvents (i : Nat) (a : Input) : List Event :=
  match a.2 with
  | .crash => [.crash]
  | e => if i = a.1 then [e] else []

theorem isolation (i : Nat) (xs : List Input) (b : Batch) :
    xs.foldl step b i = (xs.flatMap (localEvents i)).foldl advance (b i) := by
  induction xs generalizing b with
  | nil => rfl
  | cons a xs ih =>
    rw [List.foldl_cons, ih, List.flatMap_cons, List.foldl_append]
    rcases a with ⟨j, e⟩
    cases e <;> by_cases h : i = j <;> simp [step, localEvents, h]

theorem decision (id token : Nat) (allow : Bool) :
    advance (.pending id) (.answer token allow) =
      if token = id then (if allow then .granted else .closed) else .pending id := by rfl

theorem dispatch : advance .granted .start = .running ∧
    advance .granted .crash = .closed ∧ advance .running .crash = .started := by
  exact ⟨rfl, rfl, rfl⟩

def sealed : Fact → Prop
  | .closed | .started | .committed _ => True
  | _ => False

theorem terminal (xs : List Event) (f : Fact) (h : sealed f) :
    xs.foldl advance f = f := by
  induction xs with
  | nil => rfl
  | cons e xs ih =>
    have fixed : advance f e = f := by cases f <;> cases e <;> simp_all [sealed, advance]
    rw [List.foldl_cons, fixed, ih]

theorem noRelaunch (b : Batch) (i : Nat) (xs : List Input) (h : sealed (b i)) :
    resume (xs.foldl step b i) = resume (b i) ∧ resume (b i) ≠ .launch := by
  rw [isolation, terminal _ _ h]
  cases hf : b i <;> simp_all [sealed, resume]

#print axioms noRelaunch
#print axioms isolation
#print axioms decision
#print axioms dispatch
#print axioms terminal
end Mixed
