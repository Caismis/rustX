namespace Mailbox

def admit (direct : Bool) (queue : List Nat) : List Nat × List Nat :=
  if direct then ([], queue) else (queue.take 1, queue.drop 1)

theorem partition (direct : Bool) (queue : List Nat) :
    (admit direct queue).1 ++ (admit direct queue).2 = queue ∧
    (admit direct queue).1.length = (if direct then 0 else min 1 queue.length) := by
  cases queue <;> cases direct <;> simp [admit]

def settle (queue : List Nat) (owed : Option Nat) := queue ++ owed.toList

theorem wakeOnce (queue : List Nat) (id : Nat) (fresh : id ∉ queue) :
    (settle queue (some id)).count id = 1 := by
  simp [settle, List.count_eq_zero_of_not_mem fresh]

#print axioms partition
#print axioms wakeOnce
end Mailbox
