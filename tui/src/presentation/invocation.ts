import type { ToolInvocationId } from "../protocol/app-server.ts";

/** Caller correlation is descriptive; it never creates a canonical tool card. */
export function invocationLabel(id: ToolInvocationId): string {
  if (id.caller === "agent") return `call ${id.call_id}`;
  if (id.caller === "programmatic") return `Code Mode child ${id.child_sequence} · ${id.parent.assistant_message_id}/${id.parent.block_index}`;
  const { block, node, visit } = id.node;
  const path = [...block.definition.blocks, node].join("/");
  const instance = block.invocations.length ? ` [${block.invocations.join("/")}]` : "";
  return `workflow ${block.definition.workflow_id} · ${path}${instance} · ${block.run.invocation}:${visit}${id.retry ? ` · retry ${id.retry}` : ""}`;
}
