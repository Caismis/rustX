namespace Recovery

inductive Input where
  | model (attempt budget : Nat) (poll : Bool)
  | tool (done recorded current permitted : Bool)
  | crash (previous limit : Nat)
  | dueClaim (previous limit : Nat)
  | tick (ready waiting : Bool) (atTime : Option Int) (now : Int)
  | observe

inductive Action where
  | retry | poll | interrupt | cancelAndInterrupt
  | reuse | replay | stop | resume (count : Nat)
  | idle | wait | run | sleepUntil (time : Int)
  deriving DecidableEq
open Action

-- Reference decisions. A denied tool is unavailable to the recovery handler.
def pi : Input → Action
  | .model n k deferred =>
    if n = 0 ∨ k < n then (if deferred then cancelAndInterrupt else interrupt)
    else if deferred then poll else retry
  | .tool done recorded current allowed =>
    if done then reuse else if !allowed then interrupt
    else if !current then interrupt else if recorded then replay else interrupt
  | .crash n limit => if n + 1 < limit then resume (n+1) else stop
  | .dueClaim n limit => if limit ≤ n then stop else resume (n+1)
  | .tick ready waiting due now =>
    if ready || due.any (· ≤ now) then run
    else due.elim (if waiting then wait else idle) sleepUntil
  | .observe => idle

def kernel : Input → Action
  | .model n k d =>
    match (decide (n ≠ 0) && decide (n ≤ k)), d with
    | true, false => retry
    | true, true => poll
    | false, false => interrupt
    | false, true => cancelAndInterrupt
  | .tool done recorded current allowed =>
    if done then reuse else if recorded && current && allowed then replay else interrupt
  | .crash n limit =>
    let next := min (n+1) 4294967295
    if next ≥ limit then stop else resume next
  | .dueClaim n limit => if n < limit then resume (n+1) else stop
  | .tick ready waiting due now =>
    if ready then run else
    match due with
    | some t => if t ≤ now then run else sleepUntil t
    | none => if waiting then wait else idle
  | .observe => idle

def valid : Input → Prop
  | .crash _ limit => limit ≤ 4294967295
  | _ => True

theorem refines (i : Input) (h : valid i) : kernel i = pi i := by
  cases i with
  | model n k d =>
    cases d <;> by_cases z : n = 0 <;> by_cases b : n ≤ k <;>
      simp [kernel, pi, z, b, ← Nat.not_le] <;> simp_all
  | tool a b c d => cases a <;> cases b <;> cases c <;> cases d <;> rfl
  | crash n limit =>
    simp only [valid] at h
    simp only [kernel, pi]
    by_cases lt : n+1 < limit
    · simp [Nat.min_eq_left (Nat.le_trans (Nat.le_of_lt lt) h), lt, Nat.not_le.mpr lt]
    · have ge := Nat.le_min.mpr ⟨Nat.le_of_not_lt lt, h⟩
      simp [lt, ge]
  | dueClaim n limit =>
    by_cases lt : n < limit <;> simp [kernel, pi, ← Nat.not_lt, lt]
  | tick r w d now =>
    cases r <;> cases d <;> simp [pi, kernel, Option.any, Option.elim]
  | observe => rfl

-- The trace retains only effect decisions. Observations do not consume a decision.
def effects (step : Input → Action) : List Input → List Action
  | [] => []
  | .observe :: xs => if step .observe = idle then effects step xs else step .observe :: effects step xs
  | x :: xs => step x :: effects step xs

theorem traceRefines (xs : List Input) (ok : ∀ x ∈ xs, valid x) :
    effects kernel xs = effects pi xs := by
  induction xs with
  | nil => rfl
  | cons x xs ih =>
    have eq := refines x (ok x (by simp))
    have tailEq := ih (fun y hy => ok y (by simp [hy]))
    cases x <;> simp [effects, eq, tailEq] <;> rfl

theorem readOnly (before after : List Input) :
    effects kernel (before ++ .observe :: after) = effects kernel (before ++ after) := by
  induction before with
  | nil => rfl
  | cons x xs ih => cases x <;> simp [effects, ih] <;> rfl

#print axioms refines
#print axioms traceRefines
#print axioms readOnly
end Recovery

namespace Recovery

def backoff (n : Nat) (hint : Option Nat) : Nat :=
  min (hint.getD (2000 * 2 ^ min (n-1) 2)) 60000

-- Independent schedule for Pi configured with base 2000 and maximum 8000.
def schedule (n : Nat) (hint : Option Nat) : Nat :=
  match hint with
  | some t => min t 60000
  | none => if n ≤ 1 then 2000 else if n = 2 then 4000 else 8000

theorem delayMatches (n : Nat) (hint : Option Nat) : backoff n hint = schedule n hint := by
  cases hint with
  | some => rfl
  | none =>
    match n with
    | 0 | 1 | 2 => rfl
    | n+3 =>
      have ge : 2 ≤ n+2 := Nat.le_add_left _ _
      simp [backoff, schedule, Nat.min_eq_right ge]
      rfl

theorem capped (n : Nat) (hint : Option Nat) : backoff n hint ≤ 60000 :=
  Nat.min_le_right _ _

-- Indexed by the original deferred handle. Successful retries carry that exact value.
inductive Phase where
  | request | sleep (due : Int) | claimed (due : Int) | closed (cancel : Option Nat)

structure Job where
  attempt : Nat
  claims : Nat
  handle : Option Nat
  phase : Phase

inductive Step (budget : Nat) : Job → Job → Prop where
  | idle (s) : Step budget s s
  | scheduleRetry (a h now hint) (allowed : a ≤ budget) :
      Step budget ⟨a,0,h,.request⟩
        ⟨a,0,h,.sleep (min (now + Int.ofNat (backoff a hint)) 9223372036854775807)⟩
  | claim (a c h due now) (ready : due ≤ now) (room : c < 5) :
      Step budget ⟨a,c,h,.sleep due⟩ ⟨a,c+1,h,.claimed due⟩
  | timer (a c h due now) (ready : due ≤ now) (room : c < 5) :
      Step budget ⟨a,c,h,.sleep due⟩ ⟨a+1,0,h,.request⟩
  | lost (a c h due) : Step budget ⟨a,c,h,.claimed due⟩ ⟨a,c,h,.sleep due⟩
  | send (a c h due) : Step budget ⟨a,c,h,.claimed due⟩ ⟨a+1,0,h,.request⟩
  | stop (a c h p) : Step budget ⟨a,c,h,p⟩ ⟨a,c,h,.closed h⟩

def bounded (budget : Nat) (h : Option Nat) (s : Job) : Prop :=
  s.handle = h ∧ s.claims ≤ 5 ∧ (s.attempt ≤ budget ∨ s.claims = 0) ∧ (s.phase = .request → s.claims = 0) ∧ s.attempt ≤ budget+1 ∧
    match s.phase with
    | .sleep _ | .claimed _ => s.attempt ≤ budget
    | .closed target => target = h
    | .request => True

inductive Trace (budget : Nat) (h : Option Nat) : Job → Prop where
  | start : Trace budget h ⟨1,0,h,.request⟩
  | next {s t} : Trace budget h s → Step budget s t → Trace budget h t

theorem retryInvariant {budget h s} (trace : Trace budget h s) : bounded budget h s := by
  induction trace with
  | start => simp [bounded]
  | next prev step ih =>
    cases step <;> simp [bounded] at ih ⊢ <;> simp_all [Nat.succ_le_succ] <;> omega

theorem lostClaim {budget a c h due nextDue b d k}
    (step : Step budget ⟨a,c,h,.claimed due⟩ ⟨b,d,k,.sleep nextDue⟩) :
    due = nextDue ∧ a = b ∧ c = d ∧ h = k := by
  cases step
  simp

theorem interruptedWait {budget a c h due nextDue b d k}
    (step : Step budget ⟨a,c,h,.sleep due⟩ ⟨b,d,k,.sleep nextDue⟩) :
    due = nextDue ∧ a = b ∧ c = d ∧ h = k := by
  cases step
  simp

theorem earlyWake (due now : Int) (early : now < due) :
    kernel (.tick false true (some due) now) = .sleepUntil due := by
  simp [kernel, Int.not_le.mpr early]

theorem fifthClaim : kernel (.dueClaim 4 5) = .resume 5 := by rfl

theorem exhausted : kernel (.dueClaim 5 5) = .stop := by rfl

theorem fifthCut : kernel (.crash 4 5) = .stop := by rfl

#print axioms delayMatches
#print axioms capped
#print axioms retryInvariant
#print axioms lostClaim
#print axioms interruptedWait
#print axioms earlyWake
#print axioms fifthClaim
#print axioms exhausted
#print axioms fifthCut
end Recovery

namespace Recovery

-- Count each durable claim and each new request, even across lost claims.
def work (s t : Job) : Nat :=
  match s.phase, t.phase with
  | .sleep _, .claimed _ | .sleep _, .request | .claimed _, .request => 1
  | _, _ => 0

def rank (s : Job) := 6 * s.attempt + s.claims

theorem charge {budget h s t} (trace : Trace budget h s) (step : Step budget s t) :
    rank s + work s t ≤ rank t := by
  have bound := (retryInvariant trace).2.1
  cases step <;> simp [rank, work] at bound ⊢
  case idle => cases s.phase <;> simp
  all_goals omega

inductive Path (budget : Nat) (h : Option Nat) : Job → Nat → Prop where
  | start : Path budget h ⟨1,0,h,.request⟩ 0
  | next {s t n} : Path budget h s n → Step budget s t → Path budget h t (n + work s t)

theorem cumulative {budget h s n} (p : Path budget h s n) :
    Trace budget h s ∧ n + 6 ≤ rank s := by
  induction p with
  | start => exact ⟨.start, by simp [rank]⟩
  | next _ step ih =>
    have cost := charge ih.1 step
    exact ⟨.next ih.1 step, by omega⟩

theorem totalWork {budget h s n} (p : Path budget h s n) : n ≤ 6 * budget := by
  obtain ⟨trace, cost⟩ := cumulative p
  have b := retryInvariant trace
  simp only [rank] at cost
  cases s with
  | mk a c k phase => cases phase <;> simp [bounded] at b cost <;> omega

#print axioms charge
#print axioms cumulative
#print axioms totalWork
end Recovery

namespace Recovery

-- Post-handle recovery only. A parked provider poll is distinct from retry backoff.
inductive Effect where
  | sleep (handle : Nat) (due : Int) (claims : Nat)
  | fetch (handle claims : Nat)
  | reserve (handle claims : Nat)
  | cancel (handle claims : Nat)
  | interrupted
  deriving DecidableEq

def park (returned claims : Nat) (due now : Int) : Effect :=
  if now < due then .sleep returned due claims else .fetch returned claims

def recoverPoll (a budget h c : Nat) (due now : Int) : Effect :=
  if kernel (.model a budget true) = .poll ∧ kernel (.dueClaim c 5) ≠ .stop then
    if now < due then .sleep h due c else .reserve h (c+1)
  else
    match kernel (.dueClaim c 6) with
    | .resume n => .cancel h n
    | _ => .interrupted

theorem rotated (returned c : Nat) (due now later : Int)
    (early : now < due) (ready : due ≤ later) :
    park returned c due now = .sleep returned due c ∧
    park returned c due later = .fetch returned c := by
  simp [park, early, Int.not_lt.mpr ready]

theorem reservationBound {a budget h c n k due now}
    (r : recoverPoll a budget h c due now = .reserve k n) :
    h = k ∧ n = c + 1 ∧ n ≤ 5 ∧ due ≤ now := by
  unfold recoverPoll at r
  by_cases ok : kernel (.model a budget true) = .poll ∧ kernel (.dueClaim c 5) ≠ .stop
  · rw [if_pos ok] at r
    by_cases early : now < due <;> simp [early] at r
    simp [kernel] at ok
    exact ⟨r.1, by omega, by omega, by omega⟩
  · rw [if_neg ok] at r
    by_cases room : c < 6 <;> simp [kernel, room] at r

theorem cleanupRoom (a budget h c : Nat) (due now : Int)
    (denied : kernel (.model a budget true) ≠ .poll ∨ 5 ≤ c) (room : c < 6) :
    recoverPoll a budget h c due now = .cancel h (c+1) := by
  unfold recoverPoll
  split
  · rename_i ok
    have bound := ok.2
    simp [kernel] at bound
    exact False.elim (denied.elim (fun no => no ok.1) (by omega))
  · simp [kernel, room]

theorem lastCut (a budget h : Nat) (due now later : Int) :
    recoverPoll a budget h 5 due now = .cancel h 6 ∧
    recoverPoll a budget h 6 due later = .interrupted := by
  constructor
  · exact cleanupRoom a budget h 5 due now (.inr (by decide)) (by decide)
  · simp [recoverPoll, kernel]

-- A retry checkpoint is parked. In a running phase one execution is
-- already interrupted, which leaves one less reservation for cleanup.
theorem cleanupBudget (prior : Nat) (parked : Bool) :
    let bound := 5 + (if parked then 1 else 0)
    let interrupted := prior + (if parked then 0 else 1)
    kernel (.dueClaim prior bound) =
      (if interrupted ≤ 5 then .resume (prior+1) else .stop) := by
  cases parked <;> simp [kernel] <;> split <;> split <;> first | rfl | omega

#print axioms cleanupBudget
#print axioms rotated
#print axioms reservationBound
#print axioms cleanupRoom
#print axioms lastCut
end Recovery
