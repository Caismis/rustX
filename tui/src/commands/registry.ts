/**
 * The bounded rustX TUI command surface.
 *
 * Commands are *TUI interactions*, not an alternate runtime API. Each one
 * either renders state the projection already holds or invokes one canonical
 * App Server operation. None defines parallel agent semantics, and none
 * reads a file, spawns a shell, or talks to a provider.
 *
 * The command spelling is presentation. Changing `/tools` to `/capabilities`
 * would change nothing about rustX.
 */

export interface CommandSpec {
  name: string;
  description: string;
  argumentHint?: string;
}

/**
 * The command table.
 *
 * Deliberately small. There is no `!bash` escape, no `@file` attachment, and
 * no Skill invocation: Tool and Skill behaviour travel through
 * native capabilities. Explicit /attach uploads selected bytes to the Session.
 */
export const COMMANDS: readonly CommandSpec[] = [
  { name: '/workflow-recovery', description: 'Inspect native scheduled Workflow ownership and committed results.', argumentHint: '<start-id> [node-id] [after-effect-ordinal]' },
  { name: '/schedules', description: 'Manage durable schedules across Sessions. Use /schedules help for targets and payloads.', argumentHint: '[list|view|create|edit|pause|resume|delete|help]' },
  { name: '/context-model', description: 'Inspect the original native context model in bounded byte ranges.', argumentHint: '[byte-offset]' },
  { name: "/capabilities", description: "Inspect all native Agent capabilities in a scrollable view." },
  { name: "/attach", description: "Upload a selected local file to this Session.", argumentHint: "<local-path>" },
  { name: "/queue", description: "Edit, remove or steer queued messages." },
  { name: "/export", description: "Export this Session archive to a client-local file.", argumentHint: "[output-path]" },
  {
    name: "/settings",
    description: "Read, rescan, and edit User/Workspace configuration, or inspect its automatic repairs.",
    argumentHint: "[repairs | user … | workspace …] [tools help]",
  },
  { name: "/content", description: "List deferred content and read one bounded byte range.", argumentHint: "[range-number] [byte-offset]" },
  { name: "/help", description: "List the available commands." },
  { name: "/goal", description: "Manage a persistent Goal.", argumentHint: "[show|create|edit|pause|resume|complete|blocked <reason>|budget]" },
  {
    name: "/model",
    description:
      "Select a model while work runs; changing models resets primary overrides and preserves auxiliary policy. Existing attempts stay frozen.",
    argumentHint:
      "[show|provider/model|profile set <id>|profile clear|auxiliary clear|follow|set <provider/model>|profile lowest|model_default|set <id>|clear]",
  },
  { name: "/model-position", description: "Select native catalog defaults from an exact model binding revision and finite model/profile ordinals.", argumentHint: "<binding-revision> <model-position> [profile-position]" },
  { name: "/new", description: "Create a new independent local session." },
  {
    name: "/resume",
    description: "Search persisted sessions; Enter resumes, Ctrl+D previews permanent deletion.",
    argumentHint: "[session-id]",
  },
  {
    name: "/session",
    argumentHint: "[settings]",
    description: "Show Session metadata or inspect its configuration application.",
  },
  {
    name: "/name",
    description:
      "Show the active session's name, or give it one; a name is display metadata only.",
    argumentHint: "[text]",
  },
  {
    name: "/fork",
    description: "Select an earlier user message and open an editable fork.",
  },
  {
    name: "/tree",
    description: "Inspect session lineages or branch from a historical user message.",
  },
  {
    name: "/tools",
    description: "Show active tools or frozen Effective Tools for Root or a live Agent.",
    argumentHint: "[effective [agent-id]]",
  },
  { name: "/plugins", description: "Manage Agent Plugins for Global, Workspace, or Session scope" },
  {
    name: "/skills",
    description: "Show the active Skill catalog from the capability projection.",
  },
  {
    name: "/todos",
    description:
      "Show the complete task list the agent is tracking, grouped by status. The panel above the editor shows the same list, bounded.",
  },
  {
    name: "/status",
    description:
      "Show the latest runtime-composed Agent Status in full. Runtime and client diagnostics are in /debug.",
  },
  {
    name: "/context",
    argumentHint: "input [history | trace:<id>] | history [activation]",
    description: "View frozen input or projection history.",
  },
  {
    name: "/compact",
    description: "Manually compact canonical conversation context while the runtime is idle.",
    argumentHint: "[instructions]",
  },
  {
    name: "/debug",
    description:
      "Show bounded presentation, runtime, and protocol diagnostics.",
  },
  {
    name: "/show-reasoning",
    description:
      "Show or hide model reasoning. A client display preference; it never changes what rustX requests.",
    argumentHint: "[on|off]",
  },
  {
    name: "/expand",
    description:
      "Expand or collapse tool, background execution, interaction, or committed summary detail. Purely visual: nothing is re-executed or re-fetched.",
    argumentHint:
      "[latest|all|none|more <observation-domain>|compaction [checkpoint-id]|<tool-call-id>|job <job-id>|interaction <conversation-id>::<interaction-id>]",
  },
  {
    name: "/cancel",
    description:
      "Request cancellation of the current attempt.",
  },
  { name: "/live", description: "Read later live blocks or foreground calls.", argumentHint: "<blocks|calls> <page-offset> [item field byte-offset]" },
  { name: "/observation", description: "Inspect a bounded native domain or finite Trace head.", argumentHint: "[domain [page-offset] | trace <native-record-id>]" },
  { name: "/observation-value", description: "Read one byte range from a selected native domain value." },
  { name: "/agents", description: "Read one bounded Child Agent page; follow its displayed continuation." },
  { name: "/agent-answer", description: "Inspect the report for one exact Agent activation.", argumentHint: "<agent-id> <activation-id>" },
  { name: "/agent-read", description: "Observe one Child Agent by its exact id, including older Agent pages." },
  { name: "/send-message", description: "Send to an Agent; the runtime delivers or resumes atomically.", argumentHint: "<agent-id> <message>" },
  { name: "/wait-agent", description: "Wait for the Agent activation observed by the runtime.", argumentHint: "<agent-id>" },
  { name: "/interrupt-agent", description: "Interrupt the current activation; keep the Agent resumable.", argumentHint: "<agent-id>" },
  { name: "/jobs", description: "List background Jobs. /jobs active starts an active-only list, /jobs next continues either list. /jobs supervised [offset] includes descendant Jobs." },
  { name: "/job-output", description: "Read a supervised Job log. A wait timeout ends observation and the Job continues.", argumentHint: "<job-id> [wait [timeout-seconds]]" },
  { name: "/job-kill", description: "Stop a supervised Job and await settlement.", argumentHint: "<job-id> [reason]" },
  { name: "/job-status", description: "Read one Job without waiting.", argumentHint: "<job-id>" },
  { name: "/job-wait", description: "Wait for one exact Job to physically settle.", argumentHint: "<job-id>" },
  { name: "/job-cancel", description: "Request cancellation of a local Job.", argumentHint: "<job-id>" },
  {
    name: "/files",
    description:
      "Browse files delivered by `present` and Workflows in this Session's committed history; save or open them when this connection holds delivery access. Starts no model request.",
  },
  { name: "/quit", description: "Shut down the runtime and exit cleanly." },
];

/** Splits an input line into a command name and its raw argument text. */
export function parseCommandLine(
  line: string,
): { name: string; argument: string } | undefined {
  const trimmed = line.trim();
  if (!trimmed.startsWith("/")) {
    return undefined;
  }
  const space = trimmed.indexOf(" ");
  if (space === -1) {
    return { name: trimmed, argument: "" };
  }
  return {
    name: trimmed.slice(0, space),
    argument: trimmed.slice(space + 1).trim(),
  };
}
