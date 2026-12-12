import Std

namespace Summary

abbrev Stream := List Char

def width (c : Char) : Nat := if c.toNat ≤ 65535 then 1 else 2

def units (xs : Stream) := (xs.map width).sum
def bytes (xs : Stream) := (xs.map Char.utf8Size).sum

def keep : Nat → Stream → Stream
  | _, [] => []
  | n, c :: xs => if width c ≤ n then c :: keep (n - width c) xs else []

def join (blocks : List Stream) := List.intercalate ['\n'] blocks
structure Preview where
  head : Stream
  tail : Stream

def splitBody (n : Nat) (xs : Stream) : Preview :=
  if units xs ≤ n + n then ⟨xs, []⟩
  else ⟨keep n xs, (keep n xs.reverse).reverse⟩

def preview (n : Nat) (blocks : List Stream) := splitBody n (join blocks)

theorem within_budget (n : Nat) (xs : Stream) : units (keep n xs) ≤ n := by
  induction xs generalizing n with
  | nil => simp [keep, units]
  | cons c xs ih =>
    rw [keep]
    split
    · have h := ih (n - width c)
      simp [units] at h ⊢
      omega
    · simp [units]

theorem is_prefix (n : Nat) (xs : Stream) : keep n xs <+: xs := by
  induction xs generalizing n with
  | nil => simp [keep]
  | cons c xs ih =>
    rw [keep]
    split
    · obtain ⟨tail, h⟩ := ih (n - width c)
      exact ⟨tail, by simp [h]⟩
    · exact ⟨c :: xs, rfl⟩

theorem fits (n : Nat) (xs : Stream) (h : units xs ≤ n) : keep n xs = xs := by
  induction xs generalizing n with
  | nil => rfl
  | cons c xs ih =>
    change width c + units xs ≤ n at h
    rw [keep, if_pos (by omega), ih _ (by omega)]

private theorem bytes_append (xs ys : Stream) : bytes (xs ++ ys) = bytes xs + bytes ys := by
  induction xs with
  | nil => simp [bytes]
  | cons c xs ih => simp [bytes, Nat.add_assoc] at ih ⊢; exact ih

private theorem units_append (xs ys : Stream) : units (xs ++ ys) = units xs + units ys := by
  induction xs with
  | nil => simp [units]
  | cons c xs ih => simp [units, Nat.add_assoc] at ih ⊢; exact ih

private theorem units_rev (xs : Stream) : units xs.reverse = units xs := by
  induction xs with
  | nil => rfl
  | cons c xs ih =>
    rw [List.reverse_cons, units_append, ih, Nat.add_comm]
    simp [units]

theorem shared_budget (n : Nat) (blocks : List Stream) :
    units (preview n blocks).head + units (preview n blocks).tail ≤ n + n := by
  unfold preview splitBody
  split
  · simp [units] at *; assumption
  · simp only [units_rev]
    exact Nat.add_le_add (within_budget n _) (within_budget n _)

theorem coverage (n : Nat) (xs : Stream) :
    ∃ middle, (splitBody n xs).head ++ middle ++ (splitBody n xs).tail = xs := by
  unfold splitBody
  split
  · exact ⟨[], by simp⟩
  · rename_i large
    obtain ⟨rest, h⟩ := is_prefix n xs
    obtain ⟨front, t⟩ := is_prefix n xs.reverse
    have back := congrArg List.reverse t
    simp only [List.reverse_append, List.reverse_reverse] at back
    have size := within_budget n xs
    have tailSize := within_budget n xs.reverse
    have a := congrArg units h
    have b := congrArg units back
    rw [units_append] at a
    rw [units_append, units_rev, units_rev] at b
    have sub : keep n xs <+: front.reverse := by
      have both : keep n xs ++ rest = front.reverse ++ (keep n xs.reverse).reverse := h.trans back.symm
      rcases List.append_eq_append_iff.mp both with ⟨m, hm, _⟩ | ⟨m, hm, _⟩
      · exact ⟨m, hm.symm⟩
      · rw [hm, units_append, units_rev] at size; omega
    obtain ⟨m, hm⟩ := sub
    exact ⟨m, by simp only [hm]; exact back⟩

def omitted (n : Nat) (xs : Stream) :=
  bytes xs - (bytes (splitBody n xs).head + bytes (splitBody n xs).tail)

theorem omitted_bytes (n : Nat) (xs : Stream) :
    ∃ middle, (splitBody n xs).head ++ middle ++ (splitBody n xs).tail = xs ∧
      omitted n xs = bytes middle := by
  obtain ⟨middle, h⟩ := coverage n xs
  refine ⟨middle, h, ?_⟩
  have total := congrArg bytes h
  simp only [bytes_append] at total
  unfold omitted
  omega

structure Rendered where
  wrapper : Stream
  body : Preview
  marker : Stream
  feedback : Stream

def render (n : Nat) (blocks : List Stream) (wrapper feedback : Stream) (notice : Nat → Stream) : Rendered :=
  let lost := omitted n (join blocks)
  ⟨wrapper, preview n blocks, if lost = 0 then [] else notice lost, feedback⟩

def material (r : Rendered) := r.wrapper ++ r.body.head ++ r.marker ++ r.body.tail ++ r.feedback

theorem feedback_preserved (n blocks wrapper feedback notice) :
    (render n blocks wrapper feedback notice).feedback = feedback := rfl

theorem marker_iff (n blocks wrapper feedback) (notice : Nat → Stream)
    (nonempty : ∀ k, 0 < k → notice k ≠ []) :
    (render n blocks wrapper feedback notice).marker ≠ [] ↔
      bytes (preview n blocks).head + bytes (preview n blocks).tail < bytes (join blocks) := by
  simp only [render, preview, omitted]
  split
  · simp; omega
  · exact iff_of_true (nonempty _ (by omega)) (by omega)

theorem charged (r : Rendered) : bytes (material r) =
    bytes r.wrapper + bytes r.body.head + bytes r.marker + bytes r.body.tail + bytes r.feedback := by
  simp only [material, bytes_append]

#print axioms coverage
#print axioms within_budget
#print axioms is_prefix
#print axioms fits
#print axioms omitted_bytes
#print axioms shared_budget
#print axioms feedback_preserved
#print axioms marker_iff
#print axioms charged

end Summary
