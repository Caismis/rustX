import Checkpoint
open Checkpoint

def submit : List Action := [.stage (.submit 1), .commit]
def start := submit ++ [.stage (.start 1), .commit, .dispatch]
def call := start ++ [.stage (.intent 1), .commit]
def result := call ++ [.dispatch, .stage (.result 1), .commit]
def nextRequest := result ++ [.stage (.start 2), .commit, .dispatch]

def emit (scenario gate : String) (xs : List Action) (nth := 1) : IO Unit := do
  let h := run {} (xs ++ [.kill])
  let fs := h.row.ledger
  let count (p : Fact → Bool) := (fs.filter p).length
  let requests := count fun | .start _ | .retry _ => true | _ => false
  let results := count fun | .result _ => true | _ => false
  let done := count fun | .finish _ => true | _ => false
  let op := match select h.grant h.row.job with
    | .idle => if done > 0 then "Done" else "Empty"
    | .prepare _ => "Prepare"
    | .recover _ => "Recover"
    | .wait .. => "Wait"
    | .unknown _ => "Unknown"
    | .continueWith .. => "After"
    | _ => "Invalid"
  IO.println s!"    (child::{scenario}, \"{gate}\", {nth}, Cut::{op}, [{submissions fs}, {requests}, {allowance fs}, {h.started}, {results}, {done}]),"

def main : IO Unit := do
  IO.println "["
  for gate in ["during:commit_attempt_first_turn", "before:accept_inbound"] do
    emit "TEXT_TURN" gate [.stage (.submit 1)]
  emit "TEXT_TURN" "after:accept_inbound" submit
  emit "TEXT_TURN" "before:commit_model_turn_start" (submit ++ [.stage (.start 1)])
  emit "TEXT_TURN" "after:commit_model_turn_start" start
  for gate in ["during:model_settlement_provider", "during:model_settlement_canonical", "before:settle_model_turn"] do
    emit "TEXT_TURN" gate (start ++ [.stage (.finish 1)])
  emit "TEXT_TURN" "after:settle_model_turn" (start ++ [.stage (.finish 1), .commit])
  emit "INTERNAL_RETRY_SUCCESS" "before:model_retry_commit" (start ++ [.stage (.delay 1)])
  emit "INTERNAL_RETRY_SUCCESS" "after:model_retry_commit" (start ++ [.stage (.delay 1), .commit])
  emit "TOOL_EFFECT" "before:event:tool_execution_started" (start ++ [.stage (.intent 1)])
  emit "TOOL_EFFECT" "after:event:tool_execution_started" call
  emit "TOOL_EFFECT" "before:event:tool_execution_completed" (call ++ [.dispatch, .stage (.result 1)])
  emit "TOOL_EFFECT" "after:event:tool_execution_completed" result
  emit "TOOL_EFFECT" "after:post_tool_batch_marker" result
  emit "TOOL_EFFECT" "before:commit_model_turn_start" (result ++ [.stage (.start 2)]) 2
  emit "TOOL_EFFECT" "after:commit_model_turn_start" nextRequest 2
  emit "TOOL_EFFECT" "after:settle_model_turn" (nextRequest ++ [.stage (.finish 2), .commit]) 2
  IO.println "]"
