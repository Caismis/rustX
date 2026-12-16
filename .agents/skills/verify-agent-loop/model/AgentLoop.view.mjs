export const title = "Agent Loop request and tool settlement";

const phases = {
  Idle: "Attempt admitted",
  Between: "Ready for next logical step",
  Prepare: "Request prepared or retry pending",
  StartCommitted: "Request start recorded",
  Running: "Provider stream active",
  TextReady: "Text awaits cancellation check",
  TextCommit: "Text cleared to settle",
  Tools: "Tool calls accepted",
  PostTools: "Canonical tool results committed",
  ToolBoundary: "Tool turn ready to close",
  Selected: "Attempt outcome selected",
  Settled: "Execution machine settled",
  Published: "Attempt terminal event recorded",
};

const labels = {
  AdmitAttempt: "activate execution",
  BeginLogicalStep: "prepare the next request",
  CancelAtCheckpoint: "observe cancellation",
  CommitRequestStart: "win start arbitration",
  DispatchProvider: "invoke the provider",
  SelectModelFailure: "select model or preparation failure",
  ReceiveText: "accept a text-only stream outcome",
  PassTextCancellationCheck: "pass the cancellation checkpoint",
  CommitFinalOutput: "commit final output with an empty inbox",
  CommitTextWithInbound: "accept output and adopt pending inbound",
  CommitToolBatch: "commit every result in call order",
  FinishTools: "finish post-tool observations",
  FinishToolTurn: "close tool turn",
  SettleMachine: "settle the execution machine",
  PublishTerminal: "record or confirm the terminal event",
};

export const state = ({ s }) => {
  const label = phases[s.phase];
  return s.outcome === "None" ? label : `${label} (${s.outcome.toLowerCase()})`;
};

export function step(action, from, to) {
  if (from.s.phase === "Running" && to.s.phase === "Prepare") return "charge a recovery budget";
  if (from.s.phase === "Running" && to.s.phase === "Tools") return "commit the tool calls";
  return labels[action] ?? action;
}
