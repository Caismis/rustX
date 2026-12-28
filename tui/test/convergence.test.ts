import {applicationReceipt} from './support/fixtures.ts';
import {readCut} from './support/fixtures.ts';
import { registrationId, inputIdOf } from "./support/app-server-peer.ts";
import { checkpoint } from "./support/fixtures.ts";
import assert from "node:assert/strict";
import { test } from "node:test";
import { CURSOR_MARKER, TUI, visibleWidth } from "@earendil-works/pi-tui";
import { ComposerEditor, composerIntent } from "../src/ui/composer.ts";
import { PromptHistory } from "../src/ui/components/prompt-history.ts";
import { PendingInputView } from "../src/ui/components/pending-input.ts";
import { PopupFrame } from "../src/ui/components/popup-frame.ts";
import { renderResourceBanner } from "../src/ui/components/resources.ts";
import { renderFooter } from "../src/ui/components/status.ts";
import { editorSubmission } from "../src/app-server/editor.ts";
import { mergeTranscriptPage, replaceFromSnapshot } from "../src/presentation/projection.ts";
import { stateOf, transcriptString, plain } from "./support/render.ts";
import { harness, nextRequest } from "./support/app-server-harness.ts";
import { snapshot, attemptView, assistantMessage, userMessage } from "./support/fixtures.ts";
import type { RuntimeClientSnapshot, UserInputBlock, MethodParams } from "../src/protocol/app-server.ts";

function terminal(columns = 80, rows = 24): TUI {
  return new TUI({ columns, rows, write() {}, start() {}, stop() {}, hideCursor() {}, showCursor() {}, moveBy() {}, clearLine() {}, clearFromCursor() {}, clearScreen() {}, setTitle() {} } as unknown as ConstructorParameters<typeof TUI>[0]);
}
function pending(sequence: string, revision: string, text: string) {
  return { sequence, revision, message: { id: `m-${sequence}`, source: "human" as const, kind: "queued_message" as const, content: [{ type: "text" as const, text }] } };
}

test("Composer idle Enter, running Enter and running Tab issue exactly one native request each", async () => {
  for (const [running, key, method] of [[false, "\r", "turn/start"], [true, "\r", "turn/steer"], [true, "\t", "inbound/queue"]] as const) {
    const h = await harness(snapshot({ attempt: running ? attemptView() : undefined }));
    const editor = new ComposerEditor(terminal());
    editor.running = () => running;
    let done: Promise<unknown> | undefined;
    const submit = (text: string, queue: boolean) => {
      const intent = composerIntent(h.session.state, queue);
      done = intent === "send" ? h.session.startTurn([{ type: "text", text }]) : intent === "steer" ? h.session.steer([{ type: "text", text }]) : h.session.submitInbound([{ type: "text", text }]);
    };
    editor.onPrompt = text => submit(text, false);
    editor.onQueue = text => submit(text, true);
    editor.setText("draft"); editor.handleInput(key);
    const request = await nextRequest(h, method, 0);
    assert.deepEqual(request.params, {inputId: inputIdOf(request), ...(method==='turn/steer'?{expectedTurnId:'a1'}:{}), target: h.target, content: [{ type: "text", text: "draft" }] });
    h.transport.respond(request.id, method!=='inbound/queue' ? {type:"turn_input_accepted",turnId:"a1",disposition: method==='turn/start' ? 'started' : 'steered',message_id:"m",inbound_sequence:"10"} : { type: "inbound_accepted", message_id: "m", inbound_sequence: "10" });
    await done;
    assert.equal(h.transport.transportCount("turn/start") + h.transport.transportCount("inbound/queue") + h.transport.transportCount("turn/steer"), 1);
    assert.deepEqual(h.session.state.inbound.pending, []);
    h.client.close();
  }
});

test("native queue order survives reconnect reconstruction and is independent of transcript", async () => {
  const inbound = { pending: [pending("9", "2", "first"), pending("10", "9007199254740993", "second")] };
  const h = await harness(snapshot({ inbound }));
  const before = new PendingInputView(terminal(), h.session, () => {}, () => {}).render(80).join("\n");
  const repair = h.session.resync();
  const request = await nextRequest(h, "session/checkpoint", 0);
  h.transport.respond(request.id, {type:'checkpoint', checkpoint:checkpoint(snapshot({ inbound, transcript: { entries: [] } }),"42")});
  const subscribe = await nextRequest(h, "session/subscribe", 0);
  h.transport.respond(subscribe.id, { type: "subscribed", target:h.target,registration_id:"00000000-0000-4000-8000-000000000099", after_cursor: "42" });
  await repair;
  const after = new PendingInputView(terminal(), h.session, () => {}, () => {}).render(80).join("\n");
  assert.equal(before, after); assert.match(after, /first[\s\S]*second/);
  assert.equal(h.transport.transportCount("inbound/queue"), 0); h.client.close();
});

test("pending edit/remove use exact observed CAS once, including stale results", async () => {
  for (const method of ["inbound/edit", "inbound/remove"] as const) {
    for (const status of ["applied", "conflict", "not_pending", "durability_uncertain"] as const) {
      const item = pending("9007199254740994", "9007199254740995", "original");
      const h = await harness(snapshot({ inbound: { pending: [item] } }));
      const view = new PendingInputView(terminal(), h.session, () => {}, () => {});
      h.session.applyNotification({ jsonrpc: "2.0", method: "session/event", params: { registration_id: registrationId(h.target), target: h.target, cursor: "1", event: { type: "pending_inbound_changed", pending: [{ ...item, revision: "9007199254740996" }] } } });
      const work = view.mutate(method === "inbound/edit" ? "edited" : undefined);
      const request = await nextRequest(h, method, 0);
      assert.deepEqual((request.params as MethodParams<typeof method>).expected, { sequence: item.sequence, revision: item.revision });
      h.transport.respond(request.id, { type: "inbound_mutation", outcome: status==='applied'?{status,read_cut:readCut()}:{status} });
      await work; await view.mutate("replay");
      assert.equal(h.transport.transportCount(method), 1);
      assert.match(view.render(120).join("\n"), status === "applied" ? /Applied/ : new RegExp(status));
      h.client.close();
    }
  }
});

test("Welcome consumes native origins, complete tools, extensions and admitted definitions", () => {
  const state = stateOf();
  state.effectivePlugins = { todo: {}, goal: {} };
  const tool = state.capabilities.tools![0]!;
  state.capabilities.tools = [
    { ...tool, id: "b", name: "builtin_tool", origin: "builtin" },
    { ...tool, id: "m", name: "web_search", origin: { mcp: { server_id: "exa" } } },
    { ...tool, id: "p", name: "dataframe", origin: { managed_python: { package: "data-tools" } } },
  ];
  const controls = ["agent__spawn", "agent__list", "agent__send", "agent__answer", "agent__stop"]
    .map((name) => ({ id: `tool-${name}`, name, origin: "builtin" as const }));
  state.resources.inspection!.main = { identity: { kind: "main" }, terminal: "off", tools: [], agent_controls: controls, tool_selection: {}, routes: { native: {}, registered: {}, sources: {} }, skills: [], agents: ["researcher"], workflows: ["audit"], plugins: [], diagnostics: [] };
  const banner = plain(renderResourceBanner(state));
  for (const fact of ["Extensions", "Agents", "researcher", "Agent controls · derived", "agent__send, agent__answer", "Skills", "Tools", "Builtin", "builtin_tool", "MCP · exa", "web_search", "Managed Python · data-tools", "dataframe", "Workflows", "audit"]) assert.ok(banner.includes(fact), fact);
  state.transcript = [];
  assert.equal(plain(renderResourceBanner(state)), banner);
});

test("uncertain upload responses are not replayed", async () => {
  const u = await harness();
  const upload = u.session.upload("selected.txt", new TextEncoder().encode("bytes"));
  const rejected = assert.rejects(upload, /unknown/);
  await nextRequest(u, "session/uploadPrepare", 0); u.client.close(); await rejected;
  assert.equal(u.transport.transportCount("session/uploadPrepare"), 1);
});

test("upload returns native receipts, preserves ordered blocks, never submits a local path", async () => {
  const h = await harness();
  const work = h.session.upload("data.csv", new TextEncoder().encode("a,b"));
  const request = await nextRequest(h, "session/uploadPrepare", 0);
  assert.deepEqual((request.params as { files: unknown }).files, [{ name: "data.csv", size: 3 }]);
  const receipt = { session_id: h.session.sessionId, batch_id: "batch", name: 'data.csv', token: "opaque" };
  h.transport.respond(request.id, { type: "upload_prepared", transfer: { path: "/session-upload/" + "a".repeat(43), loopback_port: 1234, expires_in_seconds: 60 } });
  const status = await nextRequest(h, "session/uploadStatus", h.transport.transportCount("session/uploadStatus"));
  h.transport.respond(status.id, { type: "upload_status", outcome: { state: "ready", files: [{ receipt, file: { batch_id: "batch", name: "data.csv" }, path: "/server/uploads/data.csv" }] } });
  const blocks: UserInputBlock[] = [{ type: "text", text: "before" }, ...await work, { type: "text", text: "after" }];
  assert.deepEqual(editorSubmission(blocks, "beforeafter"), blocks);
  assert.throws(() => editorSubmission(blocks, "ambiguous edit"), /ordering/);
  const sending = h.session.submitInbound(blocks);
  const sent = await nextRequest(h, "inbound/queue", 0);
  assert.deepEqual(sent.params, {inputId: inputIdOf(sent), target: h.target, content: blocks });
  h.transport.respond(sent.id, { type: "inbound_accepted", message_id: "m", inbound_sequence: "1" }); await sending;
  assert.ok(!JSON.stringify(sent.params).includes("local-path"));
  h.client.close();
});

test("local prompt search previews, accepts and Esc leaves the exact draft untouched", () => {
  const draft = new ComposerEditor(terminal()); draft.setText("未送信 e\u0301👨‍👩‍👧‍👦\nexact draft");
  const before = draft.getExpandedText(); let closed = 0;
  const search = new PromptHistory(["first prompt", "second prompt"], text => draft.setText(text), () => closed++);
  search.handleInput("first");
  assert.match(search.render(80).join("\n"), /first prompt/);
  assert.equal(draft.getExpandedText(), before);
  search.handleInput("\x1b"); assert.equal(closed, 1); assert.equal(draft.getExpandedText(), before);
  search.handleInput("\r"); assert.equal(draft.getExpandedText(), "first prompt");
});

test("whole and fragmented bracketed paste cannot Send/Queue/dispatch a slash; large paste stays bounded", () => {
  for (const fragments of [["\x1b[200~/permissions\n\t中😀e\u0301\x1b[201~"], ["\x1b[200~", "/permissions", "\r", "\t", "中😀", "\x1b[201", "~"]]) {
    const editor = new ComposerEditor(terminal()); editor.running = () => true;
    const submitted: boolean[] = []; editor.onPrompt = (_text, commands) => submitted.push(commands); editor.onQueue = () => assert.fail("paste queued");
    for (const fragment of fragments) editor.handleInput(fragment);
    assert.deepEqual(submitted, []); editor.handleInput("\r"); assert.deepEqual(submitted, [false]);
  }
  const editor = new ComposerEditor(terminal()); const payload = "{\"中文\":\"👩‍💻\"}\n".repeat(10000);
  editor.handleInput(`\x1b[200~${payload}\x1b[201~`);
  assert.equal(editor.getExpandedText(), payload); assert.ok(editor.render(40).length < 24);
});

for (const reset of ['none', 'clear', 'replace', 'empty restore'] as const) {
  test(`literal restore editor: ${reset} preserves the intended command boundary`, () => {
    const editor = new ComposerEditor(terminal());
    const submitted: Array<{ text: string; commands: boolean }> = [];
    editor.onPrompt = (text, commands) => submitted.push({ text, commands });
    editor.handleInput('/can');
    editor.handleInput('\x1b[200~cel\x1b[201~');
    editor.restoreDraftText('/cancel', { literal: true });
    let text = '/cancel';
    if (reset === 'clear') {
      editor.setText('');
      editor.handleInput(text);
    } else if (reset === 'replace') {
      text = '/settings';
      editor.setText(text);
    } else if (reset === 'empty restore') {
      editor.restoreDraftText('', { literal: false });
      editor.handleInput(text);
    }
    assert.equal(editor.getExpandedText(), text);
    editor.handleInput('\r');
    assert.deepEqual(submitted, [{ text, commands: reset !== 'none' }]);
    assert.equal(editor.getExpandedText(), '');
  });
}

test('logical draft provenance: token-end paste survives A/B activation without entering the typed B command', () => {
  const editor = new ComposerEditor(terminal());
  const submitted: Array<{ text: string; commands: boolean }> = [];
  editor.onPrompt = (text, commands) => submitted.push({ text, commands });
  editor.handleInput('/can');
  editor.handleInput('\x1b[200~cel\x1b[201~');
  const textA = editor.getExpandedText();
  const provenanceA = editor.captureProvenance();
  assert.equal(provenanceA.literal, false);
  assert.equal(provenanceA.pasteAtTokenEnd, 4, 'classification remains pending until the next key');
  editor.setText('/settings');
  const textB = editor.getExpandedText();
  const provenanceB = editor.captureProvenance();
  assert.equal(provenanceB.literal, false);
  assert.equal(provenanceB.pasteAtTokenEnd, undefined);
  editor.restoreDraftText(textA, provenanceA);
  editor.handleInput('\r');
  editor.restoreDraftText(textB, provenanceB);
  editor.handleInput('\r');
  assert.deepEqual(submitted, [{ text: '/cancel', commands: false }, { text: '/settings', commands: true }]);
});

test("Pi grapheme cursor and deletion retain CJK, emoji and combining sequences", () => {
  const editor = new ComposerEditor(terminal()); editor.setText("中👨‍👩‍👧‍👦e\u0301");
  editor.handleInput("\x7f"); assert.equal(editor.getExpandedText(), "中👨‍👩‍👧‍👦");
  editor.handleInput("\x1b[D"); editor.handleInput("\x7f"); assert.equal(editor.getExpandedText(), "👨‍👩‍👧‍👦");
  for (const width of [160, 120, 80, 60, 40]) assert.ok(editor.render(width).every(line => visibleWidth(line) <= width));
});

test("all representative terminal sizes retain bounded Composer and actionable popup", () => {
  for (const [columns, rows] of [[160, 50], [120, 40], [80, 24], [60, 20], [40, 15]] as const) {
    const editor = new ComposerEditor(terminal(columns, rows)); editor.setText("中😀 e\u0301\n".repeat(100));
    const draft = editor.getExpandedText();
    const view = new PromptHistory(["preview"], () => {}, () => {});
    const frame = new PopupFrame(view); frame.setViewportHeight(Math.floor(rows * .75));
    const rendered = frame.render(columns);
    assert.ok(rendered.length <= rows); assert.ok(rendered.every(line => visibleWidth(line) <= columns));
    assert.match(plain(rendered.join("\n")), /preview/);
    assert.ok(editor.render(columns).length <= rows); assert.equal(editor.getExpandedText(), draft);
  }
});

test("exact historical completed_response drives tails and whole-conversation statistics survive paging", () => {
  const message = assistantMessage("answer", "historical response");
  const response = { closing_locator:{type:"by_message_id" as const,message_id:"answer"},deferred_fields:[],closing_message_id: "answer", origin: {attempt_id_source:null, conversation_id: "origin", attempt_id: "old", closing_message_id: "answer" }, completed_at: "2026-01-01T00:00:00Z", surface_revision: "4", usage: { input_tokens: "100", output_tokens: "20", total_tokens: "120" }, timing: { total_duration_ms: 18000 } };
  const statistics = { turns: "1", steps: "1", completed_responses: "50", model_requests: "100", requests_with_usage: "99", reported_usage: { input_tokens: "10000", output_tokens: "2000", total_tokens: "12000" } };
  const native: RuntimeClientSnapshot = snapshot({ transcript: { entries: [{ cursor: "4", item: { type: "message", message }, completed_response: response }], statistics }, attempt: attemptView({ last_usage: { input_tokens: "999", output_tokens: "999", total_tokens: "1998" } }) });
  const state = replaceFromSnapshot(native, "10");
  assert.match(transcriptString(state), /120 tok · 18.0s/); assert.doesNotMatch(transcriptString(state), /1,998 tok/);
  const paged = mergeTranscriptPage(state, { entries: [{ cursor: "1", item: { type: "message", message: userMessage("old", "older") } }], statistics: { ...statistics, model_requests: "1" } });
  assert.deepEqual(paged.statistics, statistics);
  assert.equal(renderFooter(state, "connected", 160), renderFooter(paged, "connected", 160));
  assert.match(transcriptString(replaceFromSnapshot(native, "20")), /120 tok · 18.0s/);
});

test("partial response usage shows observed fields without inventing a total", () => {
  const native = snapshot({ transcript: { entries: [{ cursor: "4", item: { type: "message", message: assistantMessage("answer", "partial usage") },
    completed_response: { closing_locator: { type: "by_message_id", message_id: "answer" }, deferred_fields: [], closing_message_id: "answer",
      origin: { attempt_id_source: null, conversation_id: "origin", attempt_id: "old", closing_message_id: "answer" },
      completed_at: "2026-01-01T00:00:00Z", surface_revision: "4", usage: { output_tokens: "0" } },
  }] } });
  const rendered = transcriptString(replaceFromSnapshot(native, "10"));
  assert.match(rendered, /↑\? ↓0 tok/);
  assert.doesNotMatch(rendered, /↑0|\n0 tok/);
});

test("T12/T16 native application notifications reject reorder", async () => {
  const h = await harness();
  const application = { scope: h.session.sessionId, sources: [{ kind: "user" as const }, { kind: "workspace" as const, directory: "/workspace/A" }], version: "9007199254740993", desired: { input_revision: "input", attempt: "4" },
    units: { execution_policy: { status: "applied" as const }, instructions: { status: "ready" as const } } };
  h.session.applyNotification({ jsonrpc: "2.0", method: "configuration/changed", params: { application:applicationReceipt(application) } });
  h.session.applyNotification({ jsonrpc: "2.0", method: "configuration/changed", params: { application: applicationReceipt({ ...application, version: "9", units: { execution_policy: { status: "applied" as const }, instructions: { status: "applied" as const } } }) } });
  assert.deepEqual(h.session.application, application);
  h.client.close();
});

test("settlement reads native response statistics instead of summing usage events", async () => {
  const h = await harness(snapshot({ attempt: attemptView() }));
  h.session.applyNotification({ jsonrpc: "2.0", method: "session/event", params: {registration_id:registrationId(h.target), target: h.target, cursor: "1", event: { type: "attempt_settled", attempt_id: "a1", outcome: { type: "completed", finish_reason: { type: "stop" } } } } });
  const statistics = { turns: "1", steps: "1", completed_responses: "2", model_requests: "5", requests_with_usage: "4" };
  h.session.applyNotification({ jsonrpc: "2.0", method: "session/event", params: {registration_id:registrationId(h.target), target: h.target, cursor: "2", event: { type: "read_domains_updated", trace: {records: []}, transcript: { statistics }, occupancy: null, todos: null } } });
  assert.equal(h.transport.transportCount("session/checkpoint"), 1);
  assert.equal(h.transport.transportCount("session/subscribe"), 1);
  assert.deepEqual(h.session.state.statistics, statistics); h.client.close();
});

test("40x15 through 160x50 keep HITL decisions actionable", async () => {
  const { HumanInteractionOverlay } = await import("../src/ui/components/hitl.ts");
  const { defaultPreferences } = await import("../src/ui/preferences.ts");
  const { approvalInteraction } = await import("./support/fixtures.ts");
  const { ComposerContext } = await import("../src/ui/components/composer-context.ts");
  const { ComposerDraft } = await import("../src/ui/composer-draft.ts");
  const h = await harness();
  for (const [columns, rows] of [[160, 50], [120, 40], [80, 24], [60, 20], [40, 15]]) {
    let decisions = 0;
    const hitl = new HumanInteractionOverlay({ onReview() {}, onDecision() { decisions++; }, onQuestionnaireSubmit() {}, onQuestionnaireDecline() {}, onDismiss() {}, onInterrupt() {}, onNavigate() {}, onToggleExpand() {} });
    const approval = approvalInteraction(); hitl.update([approval], approval.interaction, defaultPreferences());
    const frame = new PopupFrame(hitl); frame.setViewportHeight(Math.floor(rows! * .9));
    const content = frame.render(columns!);
    assert.ok(content.length <= rows!); assert.ok(content.every(row => visibleWidth(row) <= columns!));
    assert.match(plain(content.join("\n")), /Deny/); frame.handleInput("\r"); assert.equal(decisions, 1);
    const draft = new ComposerDraft(); draft.text = "中👩‍💻e\u0301".repeat(10000);
    const context = new ComposerContext(() => ({ state: h.session.state, draft }));
    assert.ok(context.render(columns!).length <= 4);
    assert.ok(context.render(columns!).every(row => visibleWidth(row) <= columns!));
  }
  h.client.close();
});

test("queue editor propagates popup focus to Pi IME cursor markers", async () => {
  const h = await harness(snapshot({ inbound: { pending: [pending("1", "0", "中文入力")] } }));
  const view = new PendingInputView(terminal(), h.session, () => {}, () => {});
  const frame = new PopupFrame(view);
  frame.focused = true; view.handleInput("\r");
  assert.ok(view.editor.render(80).join("\n").includes(CURSOR_MARKER));
  frame.focused = false;
  assert.ok(!view.editor.render(80).join("\n").includes(CURSOR_MARKER));
  h.client.close();
});

test("queued edit submits exact pre-submit whitespace and trailing newlines with observed CAS", async () => {
  for (const text of ["  hello  ", "  first\nsecond  \n", "first\n\n"]) {
    const item = pending("9007199254740994", "9007199254740995", text);
    const h = await harness(snapshot({ inbound: { pending: [item] } }));
    let applied!: () => void;
    const view = new PendingInputView(terminal(), h.session, () => {}, () => applied?.());
    view.handleInput("\r");
    assert.equal(view.editor.getExpandedText(), text);
    const completion = new Promise<void>(resolve => { applied = resolve; });
    view.handleInput("\r");
    const request = await nextRequest(h, "inbound/edit", 0);
    assert(request.method === "inbound/edit");
    const { editId, ...edit } = request.params;
    assert.match(editId, /^[0-9a-f-]{36}$/i);
    assert.deepEqual(edit, { target: h.target, expected: { sequence: item.sequence, revision: item.revision }, text });
    h.transport.respond(request.id, { type: "inbound_mutation", outcome: { status: "conflict" } });
    await completion;
    view.handleInput("\r");
    assert.equal(h.transport.transportCount("inbound/edit"), 1);
    assert.equal(h.transport.transportCount("session/checkpoint"), 1);
    h.client.close();
  }
});


test('T11 T15 a deferred queued Human input cannot be overwritten from its partial preview and remains removable', async () => {
  const item={...pending('9','2','partial'),deferred:true};
  const h=await harness(snapshot({inbound:{pending:[item]}}));
  const view=new PendingInputView(terminal(),h.session,()=>{},()=>{});
  view.handleInput('\r');
  assert.match(view.render(140).join('\n'),/Original input is deferred/);
  assert.match(view.render(140).join('\n'),/observation inbound.pending/);
  await view.mutate('partial');
  assert.equal(h.transport.transportCount('inbound/edit'),0);
  const removing=view.mutate();
  const request=await nextRequest(h,'inbound/remove');
  assert.deepEqual(request.params,{target:h.target,expected:{sequence:'9',revision:'2'}});
  h.transport.respond(request.id,{type:'inbound_mutation',outcome:{status:'applied',read_cut:readCut()}});
  await removing;
  assert.equal(h.transport.transportCount('inbound/remove'),1);
  assert.equal(h.session.state.inbound.pending?.[0]?.message.id,item.message.id);
  h.client.close();
});

test("Ctrl+S promotes only the selected queued row against the observed turn and revision", async () => {
  const item = pending("9", "2", "promote");
  const direct = { ...pending("8", "0", "already steering"), message: { ...item.message, kind: "message" as const } };
  const h = await harness(snapshot({ attempt: attemptView(), inbound: { pending: [direct, item] } }));
  const view = new PendingInputView(terminal(), h.session, () => {}, () => {});
  assert.deepEqual(view.items, [item]);
  assert.match(view.popupFooter().join(" "), /Ctrl\+S steer/);
  view.handleInput("\x13");
  view.handleInput("\x13");
  const request = await nextRequest(h, "inbound/steer", 0);
  assert.deepEqual(request.params, { target: h.target, expectedTurnId: "a1", scope: { kind: "row", expected: { sequence: "9", revision: "2" } } });
  h.transport.respond(request.id, { type: "inbound_mutation", outcome: { status: "conflict" } });
  await new Promise(resolve => setImmediate(resolve));
  assert.match(view.render(120).join("\n"), /conflict/);
  assert.equal(h.transport.transportCount("inbound/steer"), 1);
  h.client.close();
});
