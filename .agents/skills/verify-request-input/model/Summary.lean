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
def preview (n : Nat) (blocks : List Stream) := keep n (join blocks)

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

def omitted (n : Nat) (xs : Stream) := bytes xs - bytes (keep n xs)

private theorem bytes_append (xs ys : Stream) : bytes (xs ++ ys) = bytes xs + bytes ys := by
  induction xs with
  | nil => simp [bytes]
  | cons c xs ih => simp [bytes, Nat.add_assoc] at ih ⊢; exact ih

theorem omitted_bytes (n : Nat) (xs : Stream) :
    ∃ suffix, keep n xs ++ suffix = xs ∧ omitted n xs = bytes suffix := by
  obtain ⟨suffix, h⟩ := is_prefix n xs
  refine ⟨suffix, h, ?_⟩
  have total := congrArg bytes h
  rw [bytes_append] at total
  unfold omitted
  omega

theorem shared_budget (n : Nat) (blocks : List Stream) :
    units (preview n blocks) ≤ n ∧ preview n blocks <+: join blocks :=
  ⟨within_budget n _, is_prefix n _⟩

structure Rendered where
  wrapper : Stream
  body : Stream
  marker : Stream
  feedback : Stream

def render (n : Nat) (blocks : List Stream) (wrapper feedback : Stream) (notice : Nat → Stream) : Rendered :=
  let lost := omitted n (join blocks)
  ⟨wrapper, preview n blocks, if lost = 0 then [] else notice lost, feedback⟩

def material (r : Rendered) := r.wrapper ++ r.body ++ r.marker ++ r.feedback

theorem feedback_preserved (n blocks wrapper feedback notice) :
    (render n blocks wrapper feedback notice).feedback = feedback := rfl

theorem marker_iff (n blocks wrapper feedback) (notice : Nat → Stream)
    (nonempty : ∀ k, 0 < k → notice k ≠ []) :
    (render n blocks wrapper feedback notice).marker ≠ [] ↔
      bytes (preview n blocks) < bytes (join blocks) := by
  simp only [render, preview, omitted]
  split
  · simp; omega
  · exact iff_of_true (nonempty _ (by omega)) (by omega)

theorem charged (r : Rendered) : bytes (material r) =
    bytes r.wrapper + bytes r.body + bytes r.marker + bytes r.feedback := by
  simp only [material, bytes_append]

#print axioms within_budget
#print axioms is_prefix
#print axioms fits
#print axioms omitted_bytes
#print axioms shared_budget
#print axioms feedback_preserved
#print axioms marker_iff
#print axioms charged

end Summary
