/**
 * Protocol-shaped fixtures for the deterministic client suites.
 *
 * These build well-formed Runtime Client values so tests read as protocol
 * scripts rather than as object literals. They are test data only: no fixture
 * here decides semantics, and the real-child integration test exercises the
 * same shapes against bytes the Rust runtime actually wrote.
 */

import type {
  AssistantContentBlock,
  AgentStatusGenerationMetadata,
  AgentStatusView,
  RuntimeClientStatusSection,
  AttemptModelView,
  CapabilityView,
  CatalogModelView,
  ForegroundToolExecution,
  MessageBlock,
  RuntimeClientAttempt,
  InteractionRequest,
  ModelInvocationView,
  RuntimeClientJob,
  RuntimeClientSnapshot,
  RuntimeClientAgent,
  RuntimeClientAgentObservation,
  RuntimeClientTranscriptCursor,
  RuntimeClientCursor,
  RuntimeClientTranscriptPage,
  SessionNodeView,
  SessionView,
  SessionModelView,
  ToolExecutionResult,
  UserMessageBlock,
  RoutedInteraction,
} from "../../src/protocol/app-server.ts";

/**
 * Test-only constructors for the two exact cursor domains.
 *
 * Cursors are `u64` on the wire and therefore canonical decimal **text**. The
 * constructors take a JavaScript number because that is what a fixture wants to
 * write, and produce the canonical spelling the protocol actually carries.
 */
export function runtimeCursor(value: number | bigint): RuntimeClientCursor {
  return value.toString();
}

export function transcriptCursor(
  value: number | bigint,
): RuntimeClientTranscriptCursor {
  return value.toString();
}

/** The next position in an exact cursor domain, without leaving that domain. */
export function nextCursor(cursor: RuntimeClientCursor): RuntimeClientCursor {
  return (BigInt(cursor) + 1n).toString();
}

/** An exact `u64` domain value, spelled the way the wire spells it. */
export function exact(value: number | bigint): string {
  return value.toString();
}

export function approvalInteraction(
  id = "attempt-1-interaction-1",
): RoutedInteraction {
  const request: InteractionRequest = {
    id,
    conversation_id: "conv_01900000-0000-7000-8000-000000000002",
    execution:{type:"attempt",attempt_id:"attempt-1",turn:2},
    kind: {
      type: "approval",
      invocation_id: { caller: "agent", call_id: "call-1" },
      tool_id: "tool-bash",
      tool_name: "bash",
      origin: "builtin",
      mode: "foreground",
      approval_mode: "automatic",
      arguments: { command: "printf original" },
      reason: "native policy requires approval",
    },
  };
  return {
    interaction: { conversation_id: request.conversation_id, interaction_id: request.id },
    source: { type: "primary" },
    request,
  };
}

export function reviewInteraction(id = "review"): RoutedInteraction {
  const base = approvalInteraction();
  const instance = { block: { run: { conversation_id: base.request.conversation_id, origin: {type:'tool' as const,attempt_id:base.request.execution.type==="attempt"?base.request.execution.attempt_id:"unexpected-scheduled"}, invocation: "1" }, definition: { workflow_id: "review-plan", blocks: [] }, invocations: [0] }, node: "review", visit: 0 };
  const questionnaire = { questions: [{ question: "Ship the bounded plan?", header: "review", answer: { type: "single_choice" as const, options: [{ label: "Approve", description: "" }, { label: "Revise", description: "" }], allow_custom: false } }] };
  return { ...base, interaction: { ...base.interaction, interaction_id: id }, request: { ...base.request, id, kind: { type: "review", subject_digest: "a".repeat(64), review: { instance, questionnaire } } } };
}

export function questionnaireInteraction(
  id = "attempt-1-interaction-question-1",
): RoutedInteraction {
  const request: InteractionRequest = {
    id,
    conversation_id: "conv_01900000-0000-7000-8000-000000000002",
    execution:{type:"attempt",attempt_id:"attempt-1",turn:3},
    kind: {
      type: "questionnaire",
      invocation_id: { caller: "agent", call_id: "questionnaire-call" },
      requester: {
        tool_id: "tool-ask-user",
        tool_name: "ask_user_question",
        origin: "builtin",
      },
      questionnaire: {
        questions: [
          {
            question: "Which environment should I use?",
            header: "Environment",
            answer: {
              type: "single_choice",
              options: [
                { label: "staging", description: "A safe test environment." },
                { label: "production", description: "The live environment." },
              ],
              allow_custom: true,
            },
          },
        ],
      },
    },
  };
  return {
    interaction: { conversation_id: request.conversation_id, interaction_id: request.id },
    source: { type: "primary" },
    request,
  };
}

/**
 * Re-sources an interaction to a supervised subagent (Issue #184 routed
 * projection): the routed identity moves to the child conversation and the
 * source metadata names the agent. Presentation metadata only.
 */
function fromSubagent(
  routed: RoutedInteraction,
  agent = "reviewer",
  childConversationId = "conv_01900000-0000-7000-8000-000000000001",
): RoutedInteraction {
  return {
    ...routed,
    interaction: {
      conversation_id: childConversationId,
      interaction_id: routed.interaction.interaction_id,
    },
    source: {
      type: "subagent",
      subagent_id: "conv_57d68983-5497-771e-baaa-5f1356061697",
      child_conversation_id: childConversationId,
      agent_name: agent,
    },
    request: { ...routed.request, conversation_id: childConversationId },
  };
}

/** An Approval routed from a supervised subagent. */
export function childApprovalInteraction(
  id = "attempt-1-interaction-approval-1",
  agent = "reviewer",
): RoutedInteraction {
  return fromSubagent(approvalInteraction(id), agent);
}

/** A Questionnaire routed from a supervised subagent. */
export function childQuestionnaireInteraction(
  id = "attempt-1-interaction-question-1",
  agent = "reviewer",
): RoutedInteraction {
  return fromSubagent(questionnaireInteraction(id), agent);
}

export function invocation(
  model: string,
  overrides: Partial<ModelInvocationView> = {},
): ModelInvocationView {
  return {
    model,
    protocol: "openai_chat_completions",
    contextWindow: 128_000,
    modelMaxOutputTokens: 4_096,
    maxOutputTokens: 4_096,
    requestParams: {},
    capabilities: {
      inputModalities: ["text"],
      outputModalities: ["text"],
      jsonSchemaOutput: false,
    },
    declaredCapabilities: {
      inputModalities: ["text"],
      outputModalities: ["text"],
      jsonSchemaOutput: false,
    },
    ...overrides,
  };
}

export function attemptModel(
  model: string,
  overrides: Partial<ModelInvocationView> = {},
): AttemptModelView {
  const primary = invocation(model, overrides);
  return {
    primary,
    summary: { mode: "session", effective: primary },
  };
}

export function sessionModel(
  model: string,
  overrides: Partial<ModelInvocationView> = {},
): SessionModelView {
  const effective = invocation(model, overrides);
  return {
    configured: { model },
    effective,
    auxiliary: { mode: "session", effective },
  };
}

export function capabilities(revision: number): CapabilityView {
  const tools = [
    {
      id: "tool-bash",
      name: "bash",
      description: "Run a shell command in the workspace.",
      input_schema: { type: "object" },
      execution_policy: "foreground_only" as const,
      replay_policy: "never" as const,
      origin: "builtin" as const,
    },
    {
      id: "tool-mcp-search",
      name: "search",
      description: "Search an indexed corpus.",
      input_schema: { type: "object" },
      execution_policy: "foreground_only" as const,
      replay_policy: "idempotent" as const,
      origin: { mcp: { server_id: "corpus" } },
    },
  ];
  return {
    revision: revision.toString(),
    configured_tools: tools,
    tools,
    available_tools: tools,
    skills: [
      {
        id: "skill-review",
        version_id: "skill-review@1",
        name: "review",
        description: "Review a change set.",
        location: ".agents/skills/review/SKILL.md",
      },
    ],
  };
}

export function snapshot(
  overrides: Omit<Partial<RuntimeClientSnapshot>, "pending_interactions"> & {pending_interactions?: Array<RoutedInteraction | import('../../../protocol/app-server/v108.ts').RuntimeClientInteractionHeader>} = {},
): RuntimeClientSnapshot {
  const messages = overrides.messages ?? [];
  const transcript: RuntimeClientTranscriptPage =
    overrides.transcript ?? {
      entries: messages.map((message, index) => ({
        cursor: transcriptCursor(index + 1),
        item: { type: "message" as const, message },
      })),
    };
  return {
    trace_updates: [], trace: { records: [] }, message_descriptors:[],
    goal: null,
    // Plugins are absent unless explicitly authored.
    effective_plugins: { goal: null, agent_status: null, todo: null },
    settings_evidence: "live_session",
    workflows: { revision: "0", runs: [], omitted_runs: 0 },
    conversation_id: "conv_01900000-0000-7000-8000-000000000002",
    shutting_down: false,
    effective_approval_mode: "plan",
    messages,
    transcript,
    inbound: { pending: [] },
    jobs: [],
    context: { compaction_in_progress: false, compaction_count: 0 },
    capabilities: capabilities(1),
    model: sessionModel("alpha/model-a"),
    ...overrides,
    pending_interactions: (overrides.pending_interactions ?? []).map(nativeInteraction),
  };
}

/**
 * One composed Agent Status, with the runtime facts that place it.
 *
 * Placement lives on the opportunity, exactly as the runtime publishes it:
 * `opportunities.fresh_inbound.target_message_id` for a `FreshInbound`
 * composition, `opportunities.post_tool_batch.transcript_anchor` for a
 * `PostToolBatch` one. A composition with neither is unplaced and draws
 * nothing.
 */
export function agentStatus(
  overrides: Partial<AgentStatusView> & ({ status_message_id: string } | {source_locator: import("../../../protocol/app-server/v108.ts").CanonicalContentLocator}),
): AgentStatusView {
  return {
    attempt_id: "a1",
    turn: 1,
    opportunities: {},
    sections: [],
    rendered: "<system-reminder>\n</system-reminder>",
    ...overrides,
  };
}

/** The `temporal` section, as the runtime publishes it. */
export function temporalSection(
  currentTime = "2026-08-14T15:42:00Z",
  timezone?: string,
): RuntimeClientStatusSection {
  return {
    type: "temporal",
    reasons: ["first_request"],
    current_time: currentTime,
    timezone,
  };
}

/** The `todo` section, with the runtime's own committed counts. */
export function todoSection(
  overrides: Partial<Extract<RuntimeClientStatusSection, { type: "todo" }>> = {},
): RuntimeClientStatusSection {
  return {
    type: "todo",
    reason: "stale",
    tasks: [],
    active_count: 0,
    completed_count: 0,
    omitted_count: 0,
    ...overrides,
  };
}

/** The `background_executions` section, in registry allocation order. */
export function backgroundSection(
  executions: RuntimeClientJob[],
  omittedCount = 0,
): RuntimeClientStatusSection {
  return {
    type: "background_executions",
    evidence: { jobs: [], delegates: [] },
    executions,
    omitted_count: omittedCount,
  };
}

export function sessionView(
  overrides: Partial<SessionView> = {},
): SessionView {
  return {
    id: "ses_84097828-fc31-78c8-9292-10df48901a85",
    created_at: "2026-08-21T00:00:00Z",
    updated_at: "2026-08-21T00:00:00Z",
    active_node: "node_35971be6-e9bb-724a-8955-82fe0e42e048",
    active_conversation_id: "conv_01900000-0000-7000-8000-000000000002",
    node_count: 1,
    ...overrides,
  };
}

/**
 * A bare `UserMessageBlock`.
 *
 * The mailbox events (`inbound_enqueued`) and the pending-inbound view carry
 * this shape, which has no `role` tag: only the canonical `MessageBlock` enum
 * is role-tagged.
 */
export function inboundBlock(id: string, text: string): UserMessageBlock {
  return {
    id,
    content: [{ type: "text", text }],
    source: "human",
    kind: "message",
  };
}

export function userMessage(id: string, text: string) {
  return { role: "user" as const, ...inboundBlock(id, text) };
}

export function runtimeInbound(id: string, text: string) {
  return {
    role: "user" as const,
    id,
    content: [{ type: "text" as const, text }],
    source: "runtime" as const,
    kind: "message" as const,
  };
}

export function contextUserMessage(
  id: string,
  text: string,
  context:
    | "runtime_tool_observation"
    | "extension_environment"
    | { agent_status: AgentStatusGenerationMetadata } = {
    agent_status: {
      generated_at: "1970-01-01T00:00:00Z",
      modules: ["time"],
      compaction_generation: "0",
      time_reasons: ["first_request"],
      timezone: "UTC",
    },
  },
) {
  return {
    role: "user" as const,
    id,
    content: [{ type: "text" as const, text }],
    source: "runtime" as const,
    kind: { context } as const,
  };
}

export function assistantMessage(id: string, text: string) {
  return {
    role: "assistant" as const,
    id,
    content: [{ type: "text" as const, text }],
  };
}

export function toolResult(
  overrides: Partial<ToolExecutionResult> = {},
): ToolExecutionResult {
  return {
    status: { type: "success" },
    content: [{ type: "text", text: "ok" }],
    duration_ms: "12",
    ...overrides,
  };
}

export function backgroundExecution(
  executionId: string,
  state: RuntimeClientJob["state"],
  overrides: Partial<RuntimeClientJob> = {},
): RuntimeClientJob {
  return {
    handle: '1000', job_id: executionId,
    tool_id: "tool-background",
    tool_name: "bash",
    state,
    ...overrides,
  };
}

/** The neutral live-activity projection of one subagent child (Issue #178). */
export function subagentObservation(
  activity: RuntimeClientAgentObservation["activity"] = {
    type: "awaiting_activity",
  },
  overrides: Partial<RuntimeClientAgentObservation> = {},
): RuntimeClientAgentObservation {
  return {
    revision: "0",
    activity,
    counters: { model_requests: 0, model_retries: 0, tool_executions: 0 },
    ...overrides,
  };
}

/** One subagent child with named-agent identity and live observation. */
export function subagent(
  agent: string,
  definitionDigest: string,
  state: RuntimeClientAgent["state"] = "active",
  overrides: Partial<RuntimeClientAgent> = {},
): RuntimeClientAgent {
  return { title: agent,
    activation_id: "activation-one",
    current_activation: state === "inactive" ? null : "activation-one",
    activation_state: state === "inactive" ? "succeeded" : state === "stopping" ? "stopping" : "running",
    agent_id: "agent-child",
    parent_agent_id: "agent-parent",
    child_conversation_id: "conv_57d68983-5497-771e-baaa-5f1356061697",
    agent,
    definition_digest: definitionDigest,
    // The effective execution-profile identity is always projected, on live
    // and recovery-projected children alike (Issue #258).
    profile_digest: `${definitionDigest}-profile`,
    state,
    observation: subagentObservation(),
    started_at: "2026-09-02T10:00:00Z",
    workspace: "/shared-workspace",
    ...overrides,
  };
}

/** One canonical assistant tool-call block. */
export function toolCallBlock(
  callId: string,
  toolId: string,
  name: string,
  args: Record<string, unknown>,
) {
  return {
    type: "tool_call" as const,
    id: callId,
    tool_id: toolId,
    name,
    arguments: args,
  };
}

/** One committed assistant message with arbitrary canonical blocks. */
export function assistantBlocks(
  id: string,
  content: AssistantContentBlock[],
): MessageBlock {
  return { role: "assistant", id, content };
}

/** One committed canonical tool result message. */
export function toolMessage(
  id: string,
  callId: string,
  toolId: string,
  result: ToolExecutionResult = toolResult(),
): MessageBlock {
  return {
    role: "tool",
    occurrence: { assistant_message_id: "m1", block_index: 0 },
    id,
    tool_call_id: callId,
    tool_id: toolId,
    result,
  };
}

/** One attempt view with a foreground execution list. */
export function attemptView(
  overrides: Partial<RuntimeClientAttempt> = {},
): RuntimeClientAttempt {
  return {
    attempt_id: "a1",
    phase: { type: "running" },
    turn: 1,
    execution_settings: null,
    model: attemptModel("alpha/model-a"),
    foreground: [],
    ...overrides,
  };
}

/** One foreground execution slot. */
export function foreground(
  callId: string,
  toolId: string,
  name: string,
  state: ForegroundToolExecution["state"],
): ForegroundToolExecution {
  return {committed_result_deferred:false, result_metadata_ref:undefined, result_source:undefined, occurrence:{locator:{type:"by_message_id",message_id:"assistant-1"},block_index:0},assembly_complete:true, metadata_ref:undefined, message_id: "assistant-1", block_index: 0, call_id: callId, tool_id: toolId, name, state };
}

/** One catalog entry. */
export function catalogModel(
  model: string,
  overrides: Partial<CatalogModelView> = {},
): CatalogModelView {
  return {
    model,
    protocol: "openai_chat_completions",
    contextWindow: 128_000,
    maxOutputTokens: 8_192,
    declaredCapabilities: {
      inputModalities: ["text"],
      outputModalities: ["text"],
      jsonSchemaOutput: false,
    },
    effectiveCapabilities: {
      inputModalities: ["text"],
      outputModalities: ["text"],
      jsonSchemaOutput: false,
    },
    credentialSource: { type: "environment", variable: "RUSTX_KEY" },
    ...overrides,
  };
}

export function checkpoint(value: RuntimeClientSnapshot, cursor: string = '0'): import('../../../protocol/app-server/v108.ts').RuntimeClientCheckpoint {
  return {snapshot:value,cursor,read_cut:{conversation_id:value.conversation_id,revision:cursor,through:cursor,domain_revisions:{},collection_cuts:{}},content:[],collections:[]};
}

export function boundedSettings(value:import('../../../protocol/app-server/v108.ts').SourceSettings):Extract<import('../../../protocol/app-server/v108.ts').MethodResult,{type:'source_settings'}>['projection'] {
 return {target:value.target,revision:'fixture-native-source',inline:value,fields:[],collections:[]};
}

export const utf8Length = (text: string) => new TextEncoder().encode(text).length;
export function contentAdvance(input: {attempt_id:string;message_id:string;block_index:number;kind:'text'|'reasoning'|'refusal'|'tool_call_arguments';delta:string}, base=0, revision=1, conversation=snapshot().conversation_id): Extract<import('../../../protocol/app-server/v108.ts').RuntimeClientEvent,{type:'block_content_advanced'}> {
 const end=base+utf8Length(input.delta);
 return {type:'block_content_advanced',position:input.block_index,attempt_id:input.attempt_id,message_id:input.message_id,block_index:input.block_index,kind:input.kind,base_length:String(base),end_length:String(end),content_revision:String(revision),inline_delta:input.delta,
   content_ref:{conversation_id:conversation,source:{type:'live_publication_prefix',component:'payload',stream_id:`stream-${input.attempt_id}`,message_id:input.message_id,attempt_id:input.attempt_id,turn_id:`turn-${input.attempt_id}`,publication_request_id:`request-${input.attempt_id}`,block_index:input.block_index},representation:input.kind==='tool_call_arguments'?'raw_json_utf8':'utf8_text',content_revision:revision,readable_end:end}};
}

export function settingsReceipt(settings: import('../../../protocol/app-server/v108.ts').SessionPersistentState,revision='0'): Extract<import('../../../protocol/app-server/v108.ts').MethodResult,{type:'settings'}> {return {type:'settings',projection:{revision,cwd:settings.cwd,inline:settings,reference:null}};}

export function domainReceipt(domain:string,items:unknown[],options:{total?:number;next?:number|null}={}):Extract<import('../../../protocol/app-server/v108.ts').MethodResult,{type:'domain_page'}>{const cut=checkpoint(snapshot()).read_cut;return {type:'domain_page',page:{domain,cursor:'0',read_cut:cut,total:String(options.total??items.length),items:items.map((value,index)=>({offset:String(index),identity:String(index),value,content:[],deferred:false})),next_offset:options.next==null?null:String(options.next)}};}
export function jobReceipt(job:Pick<import('../../../protocol/app-server/v108.ts').RuntimeClientJob,'job_id'|'state'> & Partial<Omit<import('../../../protocol/app-server/v108.ts').RuntimeClientJob,'job_id'|'state'>>):Extract<import('../../../protocol/app-server/v108.ts').MethodResult,{type:'job_outcome'}>{return {type:'job_outcome',job_id:job.job_id,state:job.state};}
export function goalReceipt(view:import('../../../protocol/app-server/v108.ts').RuntimeClientGoalView):Extract<import('../../../protocol/app-server/v108.ts').MethodResult,{type:'goal_mutation'}>{return {type:'goal_mutation',reference:view.current?.reference??null};}
export function compactReceipt(context:Partial<import('../../../protocol/app-server/v108.ts').RuntimeClientContextView>):Extract<import('../../../protocol/app-server/v108.ts').MethodResult,{type:'context_compacted'}>{return {type:'context_compacted',compaction:context.latest_compaction??null};}

export function readCut(conversation_id=snapshot().conversation_id):import('../../../protocol/app-server/v108.ts').ConversationReadCut {return {conversation_id,through:'0', journal:'0',transcript:'0',mutation_revision:'0',ledger_through:'0',surface_revision:'0',transcript_total:'0',pending_through:'0',pending_total:'0'};}

export function applicationReceipt(value:import('../../../protocol/app-server/v108.ts').ConfigurationApplication):import('../../../protocol/app-server/v108.ts').BoundedSessionApplication;
export function applicationReceipt(value:null|undefined):null;
export function applicationReceipt(value:import('../../../protocol/app-server/v108.ts').ConfigurationApplication|null|undefined):import('../../../protocol/app-server/v108.ts').BoundedSessionApplication|null;
export function applicationReceipt(value:import('../../../protocol/app-server/v108.ts').ConfigurationApplication|null|undefined):import('../../../protocol/app-server/v108.ts').BoundedSessionApplication|null{return value==null?null:{scope:value.scope,sources:value.sources,version:value.version,inline:value,reference:null};}

export function nativeInteraction(value: RoutedInteraction | import('../../../protocol/app-server/v108.ts').RuntimeClientInteractionHeader): import('../../../protocol/app-server/v108.ts').RuntimeClientInteractionHeader {
 if(!('request' in value)) return value;
 return {source_offset:0,interaction:value.interaction,source:value.source,request_id:value.request.id,conversation_id:value.request.conversation_id,execution:value.request.execution,kind:value.request.kind.type,body:value.request,body_complete:true,workflow_node_deferred:false,workflow_node_path:null,workflow_node:value.request.kind.type==='review'?value.request.kind.review.instance:null};
}
