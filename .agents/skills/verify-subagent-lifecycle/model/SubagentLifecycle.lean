namespace SubagentLifecycle

universe u

structure Ledger (Activation : Type u) where
  nativeProof : Activation → Prop
  released : Activation → Prop
  predecessor : Activation → Activation → Prop

def empty : Ledger Activation :=
  ⟨fun _ => False, fun _ => False, fun _ _ => False⟩

inductive Event (Activation : Type u) where
  | acquireProof (id : Activation)
  | publishRelease (id : Activation)
  | reserve (prior next : Activation)

inductive Step : Ledger Activation → Event Activation → Ledger Activation → Prop where
  | acquireProof (before : Ledger Activation) (id : Activation) :
      Step before (.acquireProof id)
        { before with nativeProof := fun a => a = id ∨ before.nativeProof a }
  | publishRelease (before : Ledger Activation) (id : Activation)
      (proof : before.nativeProof id) :
      Step before (.publishRelease id)
        { before with released := fun a => a = id ∨ before.released a }
  | reserve (before : Ledger Activation) (prior next : Activation)
      (release : before.released prior) :
      Step before (.reserve prior next)
        { before with predecessor := fun p n => (p = prior ∧ n = next) ∨ before.predecessor p n }

inductive Execution : Ledger Activation → Prop where
  | initial : Execution empty
  | advance {before after : Ledger Activation} {event : Event Activation} :
      Execution before → Step before event after → Execution after

theorem release_requires_native_proof {after : Ledger Activation}
    (execution : Execution after) :
    ∀ a, after.released a → after.nativeProof a := by
  induction execution with
  | initial => simp [empty]
  | advance _ step ih =>
    cases step with
    | acquireProof => exact fun a released => Or.inr (ih a released)
    | publishRelease id proof =>
      intro a released
      rcases released with same | previous
      · subst a
        exact proof
      · exact ih a previous
    | reserve => exact ih

theorem reservation_preserves_exact_release {after : Ledger Activation}
    (execution : Execution after) :
    ∀ prior next, after.predecessor prior next → after.released prior := by
  induction execution with
  | initial => simp [empty]
  | advance _ step ih =>
    cases step with
    | acquireProof => exact ih
    | publishRelease => exact fun prior next reserved => Or.inr (ih prior next reserved)
    | reserve prior next release =>
      intro p n predecessor
      rcases predecessor with ⟨same, _⟩ | previous
      · subst p
        exact release
      · exact ih p n previous

theorem reservation_requires_exact_native_proof {after : Ledger Activation}
    (execution : Execution after) :
    ∀ prior next, after.predecessor prior next → after.nativeProof prior :=
  fun prior next predecessor =>
    release_requires_native_proof execution prior
      (reservation_preserves_exact_release execution prior next predecessor)

def claim (current : Option Child) (candidate : Child) : Option Child :=
  current.orElse (fun _ => some candidate)

theorem sibling_cannot_replace_winner (first second : Child) :
    claim (claim none first) second = some first := by
  rfl

#print axioms sibling_cannot_replace_winner
#print axioms release_requires_native_proof
#print axioms reservation_preserves_exact_release
#print axioms reservation_requires_exact_native_proof


structure Admission (Id : Type) where
  owned : Id → Prop
  waiter : Id → Prop

def commit {Id : Type} (s : Admission Id) (id : Id) : Admission Id :=
  ⟨fun a => s.owned a ∨ a = id, fun a => s.waiter a ∨ a = id⟩

theorem launch_has_exact_waiter {Id : Type} (s : Admission Id) (id target : Id)
    (prior : ∀ a, s.owned a → s.waiter a)
    (launch : (commit s id).owned target) : (commit s id).waiter target := by
  cases launch with
  | inl old => exact Or.inl (prior target old)
  | inr fresh => exact Or.inr fresh

#print axioms launch_has_exact_waiter
end SubagentLifecycle
