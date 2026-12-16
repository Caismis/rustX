import Std

namespace RequestInput

structure Frozen where
  header : Nat
  keys : List Nat
  media : Nat → Option Nat

inductive Action where
  | first | unconfirmed | changed | reuse | append (start : Nat)
  deriving DecidableEq, Repr

def classify (old cur : Frozen) : Action :=
  if old.header ≠ cur.header ∨ cur.keys.length < old.keys.length then .changed
  else if old.keys <+: cur.keys ∧ (∀ k ∈ old.keys, old.media k = cur.media k) then
    if cur.keys.length = old.keys.length then .reuse else .append old.keys.length
  else .unconfirmed

def relation (hasPredecessor : Bool) (matchingCache : Option Frozen) (cur : Frozen) : Action :=
  if !hasPredecessor then .first else matchingCache.elim .unconfirmed (classify · cur)

variable {α β : Type} (headValue : Nat → β) (item : Nat → Option Nat → α)

def normalize (s : Frozen) : β × List α :=
  (headValue s.header, s.keys.map fun k => item k (s.media k))

-- A start owns the presentation only at retry zero. A checkpoint replaces
-- both declarations and directory, even if its adopter is a retry.
inductive ToolEvent where
  | start (retry : Nat) (snapshot : Nat)
  | install (checkpoint : Nat)
  deriving DecidableEq

def publishTools (active : Option ToolEvent) : ToolEvent → Option ToolEvent
  | .start (_ + 1) _ => active
  | event => some event

private theorem shared_prefix (old cur : Frozen) (p : old.keys <+: cur.keys)
    (m : ∀ k ∈ old.keys, old.media k = cur.media k) :
    (normalize headValue item old).2 ++ ((normalize headValue item cur).2.drop old.keys.length) =
    (normalize headValue item cur).2 := by
  obtain ⟨tail, h⟩ := p
  simp only [normalize, ← List.map_drop]
  rw [← h, List.drop_left, List.map_append]
  congr 1
  exact List.map_congr_left fun k hk => congrArg (item k) (m k hk)

theorem reuse_sound (old cur : Frozen) (r : classify old cur = .reuse) :
    normalize headValue item old = normalize headValue item cur := by
  unfold classify at r
  split at r <;> try contradiction
  rename_i headers
  split at r <;> try contradiction
  rename_i evidence
  split at r <;> try contradiction
  rename_i lengths
  have h := shared_prefix headValue item old cur evidence.1 evidence.2
  have head : old.header = cur.header := by simpa using (not_or.mp headers).1
  rw [← lengths] at h
  simpa [normalize, head, ← List.map_drop] using h

theorem append_sound (old cur : Frozen) (i : Nat) (r : classify old cur = .append i) :
    (normalize headValue item old).1 = (normalize headValue item cur).1 ∧
    i = old.keys.length ∧ i < cur.keys.length ∧
    (normalize headValue item old).2 ++ (normalize headValue item cur).2.drop i =
    (normalize headValue item cur).2 := by
  unfold classify at r
  split at r <;> try contradiction
  rename_i headers
  split at r <;> try contradiction
  rename_i evidence
  split at r <;> try contradiction
  rename_i lengths
  injection r with ri
  subst i
  have head : old.header = cur.header := by simpa using (not_or.mp headers).1
  have bound := (not_or.mp headers).2
  exact ⟨congrArg headValue head, rfl, by omega, shared_prefix headValue item old cur evidence.1 evidence.2⟩

theorem cold_independent (cur : Frozen) : relation true none cur = .unconfirmed := rfl

theorem duplicate_occurrences (s : Frozen) (k : Nat) (tail : List Nat) (h : s.keys = k :: k :: tail) :
    (normalize headValue item s).2 = item k (s.media k) :: item k (s.media k) :: tail.map (fun j => item j (s.media j)) := by
  simp [normalize, h]

inductive Read (γ : Type) where
  | unloaded | incomplete | unavailable | complete (value : γ)
  deriving Repr

def replay (r : Action) (prior : Read (β × List α)) (cur : Read (β × List α)) : Read (β × List α) :=
  match prior, cur, r with
  | .complete p, .complete _, .reuse => .complete p
  | .complete p, .complete c, .append i => .complete (p.1, p.2 ++ c.2.drop i)
  | _, current, _ => current

theorem replay_complete (old cur : Frozen) :
    replay (classify old cur) (.complete (normalize headValue item old)) (.complete (normalize headValue item cur)) =
    .complete (normalize headValue item cur) := by
  cases r : classify old cur <;> simp [replay]
  · exact reuse_sound headValue item old cur r
  · obtain ⟨head, _, _, entries⟩ := append_sound headValue item old cur _ r
    exact Prod.ext head entries

def Read.isIncomplete {γ : Type} : Read γ → Bool
  | .complete _ => false
  | _ => true

theorem missing_prior_reads_current (r : Action) (prior v : Read (β × List α)) (h : prior.isIncomplete) :
    replay r prior v = v := by
  cases prior <;> cases v <;> cases r <;> simp_all [Read.isIncomplete, replay]

theorem incomplete_stays_incomplete (r : Action) (prior v : Read (β × List α)) (h : v.isIncomplete) :
    replay r prior v = v := by
  cases prior <;> cases v <;> cases r <;> simp_all [Read.isIncomplete, replay]

theorem retries_preserve_owner (events : List ToolEvent) (active : Option ToolEvent)
    (h : ∀ e ∈ events, ∃ n id, e = .start (n + 1) id) :
    events.foldl publishTools active = active := by
  induction events with
  | nil => rfl
  | cons e es ih =>
    obtain ⟨n, id, rfl⟩ := h e (by simp)
    exact ih fun x hx => h x (List.mem_cons_of_mem _ hx)

theorem checkpoint_survives_retries (before after : List ToolEvent) (id : Nat)
    (h : ∀ e ∈ after, ∃ n key, e = .start (n + 1) key) :
    (before ++ .install id :: after).foldl publishTools none = some (.install id) := by
  rw [List.foldl_append, List.foldl_cons]
  exact retries_preserve_owner after (some (.install id)) h

theorem fresh_start_replaces_owner (before : List ToolEvent) (id : Nat) :
    (before ++ [ToolEvent.start 0 id]).foldl publishTools none = some (.start 0 id) := by
  rw [List.foldl_append]
  rfl

#print axioms retries_preserve_owner
#print axioms checkpoint_survives_retries
#print axioms fresh_start_replaces_owner

#print axioms reuse_sound
#print axioms append_sound
#print axioms cold_independent
#print axioms duplicate_occurrences
#print axioms replay_complete
#print axioms missing_prior_reads_current
#print axioms incomplete_stays_incomplete

end RequestInput
