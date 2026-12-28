import Std

namespace ExecutionTransport

structure Pair where
  data : Nat
  control : Nat
  generation : Nat

inductive Action where
  | dispatch | detach | confirm

def Authorized (caller owner : Pair) : Action → Prop
  | .dispatch | .detach => caller.data = owner.data
  | .confirm => caller.control = owner.control

theorem displaced_cannot_authorize (old current : Pair)
    (dataFresh : old.data ≠ current.data) (controlFresh : old.control ≠ current.control)
    (action : Action) : ¬ Authorized old current action := by
  cases action with
  | dispatch => exact dataFresh
  | detach => exact dataFresh
  | confirm => exact controlFresh

#print axioms displaced_cannot_authorize
end ExecutionTransport
