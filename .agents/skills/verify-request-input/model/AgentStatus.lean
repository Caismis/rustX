namespace AgentStatus

inductive Event where
  | text | toolCalls | toolResult | fragment | retry | status | compact | cancel

def credit : Event → Nat
  | .text | .toolCalls => 1
  | _ => 0

theorem countedOnce (age : Nat) (events : List Event) :
    events.foldl (fun n e => n + credit e) age = age + (events.map credit).sum := by
  induction events generalizing age with
  | nil => rfl
  | cons event events ih => simp [ih, Nat.add_assoc]

theorem substantive :
    credit .text = 1 ∧ credit .toolCalls = 1 ∧
    ([Event.toolResult, .fragment, .retry, .status, .compact, .cancel].map credit).sum = 0 :=
  ⟨rfl, rfl, rfl⟩

structure History where
  age : Nat
  warned : Bool

def write (old new : List Nat) (h : History) : History :=
  if new ≠ [] ∧ old = new then h else ⟨0, false⟩

theorem rewrite (item : Nat) (rest : List Nat) (h : History) :
    write (item :: rest) (item :: rest) h = h := by simp [write]

theorem reset (old new : List Nat) (h : History) (changed : old ≠ new ∨ new = []) :
    write old new h = ⟨0, false⟩ := by
  rcases changed with diff | empty
  · simp [write, diff]
  · simp [write, empty]

def due (done : Bool) (h : History) : Bool :=
  if done then !h.warned || decide (16 ≤ h.age) else decide (8 ≤ h.age)

theorem cadence (age : Nat) (warned : Bool) :
    (due false ⟨age, warned⟩ = true ↔ age > 7) ∧
    (due true ⟨age, true⟩ = true ↔ age > 15) ∧
    due true ⟨age, false⟩ = true := by
  simp [due]
  exact ⟨Iff.rfl, Iff.rfl⟩

structure Clock where
  minute : Nat
  date : Nat
  zone : Nat

def refresh (last now : Clock) : Bool :=
  decide (last.minute + 30 ≤ now.minute ∨ last.date ≠ now.date ∨ last.zone ≠ now.zone)

theorem elapsed (m d z age : Nat) :
    refresh ⟨m,d,z⟩ ⟨m + age,d,z⟩ = true ↔ age > 29 := by
  simp [refresh] <;> rfl

theorem localChange (last now : Clock) (change : last.date ≠ now.date ∨ last.zone ≠ now.zone) :
    refresh last now = true := by
  exact decide_eq_true (Or.inr change)

def retry (oldWindow newWindow : Nat) (hasTodo : Bool) (previous : Bool × Bool) :=
  if oldWindow = newWindow then previous else (true, hasTodo)

theorem replaceWindow (window : Nat) (hasTodo : Bool) (previous : Bool × Bool) :
    retry window window hasTodo previous = previous ∧
    retry window (window + 1) hasTodo previous = (true, hasTodo) := by
  exact ⟨if_pos rfl, if_neg (Nat.ne_of_lt (Nat.lt_succ_self window))⟩

#print axioms replaceWindow
#print axioms countedOnce
#print axioms substantive
#print axioms rewrite
#print axioms reset
#print axioms cadence
#print axioms elapsed
#print axioms localChange
end AgentStatus
