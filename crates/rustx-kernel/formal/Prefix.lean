namespace Prefix

-- fork_chain walks from a child toward an owner. Entry ids and ledger
-- ordinals are comparable across edges. Journal numbers are owner-local.
structure Edge where
  owner : Nat
  through : Nat
  ledger : Nat
  observed : Nat
  journal : Nat

def cap (child parent : Edge) : Edge :=
  { parent with through := min child.through parent.through,
                ledger := min child.ledger parent.ledger,
                observed := min child.observed parent.observed }

def segment (parent : Edge) (children : List Edge) := children.foldr cap parent

def fits (pos ordinal observed : Nat) (edge : Edge) :=
  pos ≤ edge.through ∧ ordinal ≤ edge.ledger ∧ observed ≤ edge.observed

theorem intersection (parent : Edge) (children : List Edge) (p n o : Nat) :
    fits p n o (segment parent children) ↔
      fits p n o parent ∧ ∀ edge ∈ children, fits p n o edge := by
  induction children with
  | nil => simp [segment]
  | cons e es ih =>
    change fits p n o (cap e (segment parent es)) ↔ _
    have pair : ∀ a b, fits p n o (cap a b) ↔ fits p n o a ∧ fits p n o b := by
      intro a b
      simp only [fits, cap, Nat.le_min]
      exact ⟨fun ⟨⟨a,b⟩,⟨c,d⟩,⟨e,f⟩⟩ => ⟨⟨a,c,e⟩,b,d,f⟩,
             fun ⟨⟨a,c,e⟩,b,d,f⟩ => ⟨⟨a,b⟩,⟨c,d⟩,e,f⟩⟩
    rw [pair, ih]
    simp [and_assoc, and_left_comm, and_comm]

theorem ownerLocal (parent : Edge) (children : List Edge) :
    (segment parent children).owner = parent.owner ∧
    (segment parent children).journal = parent.journal := by
  induction children with
  | nil => exact ⟨rfl, rfl⟩
  | cons _ _ ih => exact ih

-- fork_entries joins by owner and physical position. The caller supplies
-- completion evidence and the beginning of the whole adoption batch.
def anchor (chain : List Edge) (owner pos ordinal revision head : Nat)
    (after completed : Bool) (whole : Nat → Nat) : Option Nat :=
  if revision ≤ head ∧ ordinal ≤ revision ∧
      (chain.any fun e => e.owner == owner && pos ≤ e.through) ∧
      (after → completed ∧ ordinal = revision) then
    some (whole (if after then ordinal else ordinal - 1))
  else none

theorem sibling (chain : List Edge) (owner p n r h : Nat) (a c : Bool) (whole)
    (absent : ∀ e ∈ chain, e.owner ≠ owner) :
    anchor chain owner p n r h a c whole = none := by
  unfold anchor
  split
  · rename_i h
    obtain ⟨e, mem, hit⟩ := List.any_eq_true.mp h.2.2.1
    exact False.elim (absent e mem (beq_iff_eq.mp (Bool.and_eq_true_iff.mp hit).1))
  · rfl

theorem future (chain : List Edge) (owner p n r h : Nat) (a c : Bool) (whole)
    (late : h < r ∨ r < n) : anchor chain owner p n r h a c whole = none := by
  unfold anchor
  split <;> first | rfl | omega

theorem boundaries (chain : List Edge) (owner p n r h k : Nat) (a c : Bool) (whole)
    (accepted : anchor chain owner p n r h a c whole = some k) :
    (a = true → c = true ∧ n = r ∧ k = whole n) ∧
    (a = false → k = whole (n - 1)) := by
  cases a <;> simp [anchor] at accepted ⊢
  · exact accepted.2.symm
  · exact ⟨accepted.1.2.2.2.1, accepted.1.2.2.2.2, accepted.2.symm⟩

#print axioms intersection
#print axioms ownerLocal
#print axioms sibling
#print axioms future
#print axioms boundaries
end Prefix
