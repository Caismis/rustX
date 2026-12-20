namespace ProducerPolicy

inductive Intent where
  | monitorSuccess | passive | continuation | action | scheduled | workflow

inductive Lane where
  | silent | passive | inject | steer | followup | external

def route (busy : Bool) : Intent → Lane
  | .monitorSuccess => .silent
  | .passive => .passive
  | .workflow => .external
  | .scheduled => .followup
  | .continuation => if busy then .inject else .followup
  | .action => if busy then .steer else .followup

def settle : Lane → Lane
  | .inject | .steer => .followup
  | lane => lane

theorem silent (busy : Bool) : route busy .monitorSuccess = .silent := by rfl

theorem closing (intent : Intent) : settle (route true intent) = route false intent := by
  cases intent <;> rfl

inductive Event where
  | timeout | collect | notify | adopt

inductive Owner where
  | wait | mailbox

inductive Row where
  | absent | pending | consumed (winner : Owner)

def step (row : Row) (event : Event) : Row :=
  match row, event with
  | .absent, .notify => .pending
  | .pending, .collect => .consumed .wait
  | .pending, .adopt => .consumed .mailbox
  | _, _ => row

theorem publication :
    step .absent .collect = .absent ∧
    step (step .absent .notify) .collect = .consumed .wait ∧
    step (step .absent .notify) .adopt = .consumed .mailbox := by
  exact ⟨rfl, rfl, rfl⟩

theorem stable (winner : Owner) (events : List Event) :
    events.foldl step (.consumed winner) = .consumed winner := by
  induction events with
  | nil => rfl
  | cons event rest ih => cases event <;> exact ih

theorem timeout (row : Row) (events : List Event) :
    (Event.timeout :: events).foldl step row = events.foldl step row := by
  cases row <;> rfl

#print axioms silent
#print axioms closing
#print axioms publication
#print axioms stable
#print axioms timeout
end ProducerPolicy
