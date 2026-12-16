import {summaryFor} from '../../protocol/app-server/testing.ts';
import {threadFor} from '../../protocol/app-server/testing.ts';
import {readCut} from './support/fixtures.ts';
import { checkpoint, domainReceipt, goalReceipt, compactReceipt, jobReceipt } from './support/fixtures.ts';
import { boundedSettings } from "./support/fixtures.ts";
/**
 * The command layer, tested without a terminal.
 *
 * Every command either renders projection state or invokes exactly one
 * canonical App Server operation. These cases assert both halves: what the user
 * sees, and which protocol request (if any) reached the wire.
 *
 * Nothing here sleeps: each case awaits the exact request it expects.
 */

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { SlashCommandAutocompleteProvider, commandPrefix } from "../src/commands/autocomplete.ts";
import { CommandDispatcher } from "../src/commands/dispatcher.ts";
import { ComposerDraft } from "../src/ui/composer-draft.ts";
import { renderModel, renderTools } from "../src/commands/presentation.ts";
import { COMMANDS, parseCommandLine } from "../src/commands/registry.ts";
import { emptyPresentationState } from "../src/presentation/projection.ts";
import { TransientFeedbackSurface } from "../src/ui/components/transient-feedback.ts";
import { ArgumentError, USAGE, parseArguments } from "../src/cli.ts";
import {
  contentAdvance,
  foreground,
  agentStatus,
  attemptModel,
  attemptView,
  catalogModel,
  capabilities,
  questionnaireInteraction,
  runtimeCursor,
  sessionModel,
  sessionView,
  snapshot,
  temporalSection,
  todoSection,
  transcriptCursor,
} from "./support/fixtures.ts";
import { paramsOf } from "./support/app-server-peer.ts";
import {
  NO_DIAGNOSTICS,
  SESSION_SETTINGS,
  harness,
  nextRequest,
} from "./support/app-server-harness.ts";
import type { AppServerSession } from "../src/app-server/session.ts";

it('opens both live transcript continuations at the advertised offset', async () => {
  const calls = Array.from({length:33}, (_,block_index) => ({
    ...foreground(`call-${block_index}`, 'test', `tool_${block_index}`, {type:'running',arguments:`{"index":${block_index}}`}),
    block_index, occurrence:{locator:{type:'by_message_id' as const,message_id:'assistant-1'},block_index},
  }));
  const blocks = calls.map(call => ({type:'tool_call' as const, block_index:call.block_index, call_id:call.call_id,
    name:call.name, tool_id:call.tool_id, arguments:call.state.arguments}));
  const h = await harness(snapshot({attempt: attemptView({attempt_id:'a',in_flight:{message_id:'assistant-1',blocks:blocks.slice(0,32)},foreground:calls.slice(0,32)})}));
  const delta = blocks[32]!.arguments;
  const {content_ref} = contentAdvance({attempt_id:'a',message_id:'assistant-1',block_index:32,kind:'tool_call_arguments',delta});
  const live = h.session.checkpoint!;
  for (const [kind, domain] of [['blocks','attempt.in_flight.blocks'],['calls','attempt.foreground']] as const) {
    live.collections.push({domain,revision:'0',loaded:'32',total:'33',next_offset:'32'});
    const showing = h.dispatcher.submit(`/live ${kind} 32`);
    const read = await nextRequest(h,'conversation/checkpointPage');
    const params = paramsOf(read,'conversation/checkpointPage');
    assert.deepEqual([params.domain,params.offset,params.limit],[domain,32,32]);
    h.transport.respond(read.id,{type:'checkpoint_page',page:{domain,read_cut:live.read_cut,cursor:'0',total:'33',
      items:[{offset:'32',identity:'tool_call:32',content:[{path:['payload'],content_ref,deferred:true}],deferred:true}]}});
    const result = await showing;
    assert.equal(result.kind,'inspect');
    assert.match(result.body,/32\. tool_call:32/);
    const command = `/live ${kind} 32 32 0 0`;
    assert.ok(result.body.includes(command));
    const reading = h.dispatcher.submit(command);
    const request = await nextRequest(h,'conversation/contentRead');
    assert.deepEqual(paramsOf(request,'conversation/contentRead').content_ref,content_ref);
    h.transport.respond(request.id,{type:'content_chunk',chunk:{content_ref,offset:0,end_offset:delta.length,
      readable_end:delta.length,complete:true,data_base64:btoa(delta)}});
    const body = await reading;
    assert.equal(body.kind,'inspect');
    assert.equal(body.body,delta);
  }
});

function deferred<T>(): {
  promise: Promise<T>;
  resolve: (value: T) => void;
} {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((promiseResolve) => {
    resolve = promiseResolve;
  });
  return { promise, resolve };
}

it('streams selected binary content to a new file and removes partial exports on revision changes', async () => {
  const { mkdtemp, readFile, rm } = await import('node:fs/promises');
  const { tmpdir } = await import('node:os');
  const dir = await mkdtemp(`${tmpdir()}/original-`);
  const h = await harness();
  const ref: import('../../protocol/app-server/v96.ts').ContentRef = {
    conversation_id: h.session.state.conversationId,
    source: { type: 'canonical_message_block', component: 'payload', locator:{type:'by_message_id',message_id:'binary-source'}, block_index: 0 },
    representation: 'binary_bytes', content_revision: 1, readable_end: 65537,
  };
  Object.defineProperty(h.session, 'deferredContent', { get: () => [{ path: ['binary'], content_ref: ref, deferred: true }] });
  let changed = false;
  h.session.readContent = async (_, offset) => ({ content_ref: changed && offset ? {...ref, content_revision: 2} : ref, offset,
    data_base64: Buffer.alloc(offset ? 1 : 65536, offset ? 255 : 42).toString('base64'), end_offset: offset ? 65537 : 65536,
    readable_end: 65537, next_offset: offset ? null : 65536, complete: !!offset });
  try {
    await h.dispatcher.submit(`/content 1 save ${dir}/complete`);
    assert.deepEqual(await readFile(`${dir}/complete`), Buffer.concat([Buffer.alloc(65536,42), Buffer.from([255])]));
    changed = true;
    await h.dispatcher.submit(`/content 1 save ${dir}/changed`);
    await assert.rejects(readFile(`${dir}/changed`), {code: 'ENOENT'});
    const original = h.session.readContent;
    h.session.readContent = async (reference, offset) => {
      if (offset) throw new Error('Native block digest mismatch');
      return original(reference, offset);
    };
    const failed = await h.dispatcher.submit(`/content 1 save ${dir}/corrupt`);
    assert.match(JSON.stringify(failed), /digest mismatch/);
    await assert.rejects(readFile(`${dir}/corrupt`), {code: 'ENOENT'});
    await h.dispatcher.submit(`/content 1 save ${dir}/complete`);
    assert.equal((await readFile(`${dir}/complete`)).length, 65537);
  } finally { h.client.close(); await rm(dir, {recursive: true}); }
});

it("T19 bounded binary content remains exact bytes with an explicit Base64 view", async () => {
  const h = await harness();
  const ref: import("../../protocol/app-server/v96.ts").ContentRef = {
    conversation_id: h.session.state.conversationId,
    source: { type: "canonical_message_block", component: "payload", locator:{type:"by_message_id",message_id:"binary-source"}, block_index: 0 },
    representation: "binary_bytes", content_revision: 1, readable_end: 3,
  };
  Object.defineProperty(h.session, "deferredContent", { get: () => [{ path: ["binary"], content_ref: ref, deferred: true }] });
  const observing = h.dispatcher.submit("/content 1");
  const read = await nextRequest(h, "conversation/contentRead");
  assert.deepEqual(paramsOf(read, "conversation/contentRead"), { target: h.target, agent_id: null, content_ref: ref, offset: 0, max_bytes: 65_536 });
  const bytes = Buffer.from([255, 0, 195]);
  h.transport.respond(read.id, { type: "content_chunk", chunk: {
    content_ref: ref, offset: 0, data_base64: bytes.toString("base64"), end_offset: 3,
    readable_end: 3, next_offset: null, complete: true,
  } });
  const result = await observing;
  assert.equal(result.kind, "inspect");
  if (result.kind !== "inspect") return;
  assert.match(result.body, /Binary bytes \(Base64\)/);
  assert.match(result.body, /\/wDD/);
  assert.doesNotMatch(result.body, /�/);
  assert.equal(h.session.state.cursor, "0");
  h.client.close();
});

it('keeps a supervised Job alive on observation timeout and waits for a native kill receipt', async () => {
  const h = await harness();
  const job = { id: '1000', owner_agent_id: 'agent_01900000-0000-7000-8000-000000000001',
    kind: 'bash', label: 'Watch revisions', status: 'running', started_at: '2026-10-24T10:00:00Z' } as const;
  const listing = h.dispatcher.submit('/jobs supervised 20');
  const list = await nextRequest(h, 'job/supervised');
  assert.deepEqual(paramsOf(list, 'job/supervised'), { target: h.target, offset: 20 });
  h.transport.respond(list.id, { type: 'supervised_jobs', jobs: [job], next_offset: 21 });
  const page = await listing;
  assert.equal(page.kind, 'inspect');
  assert.ok(page.body.includes(job.owner_agent_id) && page.body.includes('/jobs supervised 21'));
  for (const invalid of ['0', '-1', '0.0001', '18446744073709551.616']) {
    const result = await h.dispatcher.submit(`/job-output ${job.id} wait ${invalid}`);
    assert.equal(result.kind, 'transient');
    assert.equal(h.transport.log.count('job/output'), 0);
  }
  const reading = h.dispatcher.submit(`/job-output ${job.id} wait 18446744073709551.615`);
  const read = await nextRequest(h, 'job/output');
  assert.deepEqual(paramsOf(read, 'job/output'), { target: h.target, job_id: job.id, wait: true, timeout_seconds: '18446744073709551.615' });
  h.transport.respond(read.id, { type: 'job_output', result: { job, timed_out: true, truncated: true, output: 'so far', full_output_path: '/workspace/log' } });
  const output = await reading;
  assert.equal(output.kind, 'inspect');
  assert.match(output.body, /running[\s\S]*Observation timed out[\s\S]*Output truncated[\s\S]*\/workspace\/log[\s\S]*so far/);
  assert.equal(h.transport.log.count('job/kill'), 0);
  const stopping = h.dispatcher.submit(`/job-kill ${job.id} review done`);
  const stop = await nextRequest(h, 'job/kill');
  assert.deepEqual(paramsOf(stop, 'job/kill'), { target: h.target, job_id: job.id, reason: 'review done' });
  h.transport.respond(stop.id, { type: 'job_kill', result: { job: { ...job, status: 'completed' }, outcome: 'already_finished' } });
  const outcome = await stopping;
  assert.equal(outcome.kind, 'inspect');
  assert.match(outcome.body, /already_finished · completed/);
  assert.equal(h.transport.log.count('job/cancel'), 0);
});

describe("Goal commands", () => {
  for (const budget of [undefined, 200, 4294967295]) {
    it(`creates with ${budget ?? "the native default"} rounds without an inbound turn`, async () => {
      const h = await harness();
      const creating = h.dispatcher.submit(budget === undefined
        ? "/goal create finish delivery"
        : `/goal create --budget ${budget} finish delivery`);
      const control = await nextRequest(h, "goal/control");
      assert.deepEqual(paramsOf(control, "goal/control"), {
        target: h.target,
        control: { action: "create", objective: "finish delivery", ...(budget === undefined ? {} : { budget }) },
      });
      const view = {
        current: {
          reference: { id: "goal-1", revision: "1" },
          objective: "finish delivery",
          phase: "active" as const, activation: "armed" as const,
          autonomous_round_budget: budget ?? 10,
          autonomous_rounds_consumed: 0,
          blocked_reason: null,
          origin: { kind: "runtime_control" as const },
          last_round_message_id: null,
          objective_deferred:false,blocked_reason_deferred:false,last_round_message_id_deferred:false,fields:[],
        },
      };
      h.transport.respond(control.id, goalReceipt(view));
      const show = await nextRequest(h, "goal/control");
      h.transport.respond(show.id, domainReceipt("goal", [view]));
      const created = await creating;
      if (created.kind !== "inspect") throw new Error(`expected an inspect outcome, got ${created.kind}`);
      assert.match(created.body, /Status: Active · armed/);
      assert.ok(created.body.includes(`Progress: 0/${budget ?? 10} autonomous rounds`));
      // Creating a Goal is a typed control, never a conversation message.
      assert.equal(h.transport.log.count("inbound/queue"), 0);
      assert.equal(h.transport.log.count("goal/control"), 2);
    });
  }

  it("rejects invalid budgets before sending a Goal control", async () => {
    const h = await harness();
    for (const value of ["0", "-1", "1.5", "4294967296", "9".repeat(400)]) {
      for (const command of [`/goal create --budget ${value} deliver`, `/goal budget ${value}`]) {
        assert.equal((await h.dispatcher.submit(command)).kind, "transient");
      }
    }
    assert.equal(h.transport.log.count("goal/control"), 0);
  });

  for (const [command, mutation] of [
    ['pause', { action: 'pause' }], ['resume', { action: 'resume' }], ['complete', { action: 'complete' }],
    ['edit ship the report', { action: 'edit', objective: 'ship the report' }],
    ['blocked waiting for input', { action: 'block', reason: 'waiting for input' }],
  ] as const) it(`uses the observed revision for ${command} and never retries stale state`, async () => {
    const h = await harness();
    const pending = h.dispatcher.submit(`/goal ${command}`);
    const read = await nextRequest(h, "goal/control");
    const current = {
      reference: { id: "goal-1", revision: "7" },
      objective: "deliver",
      phase: "active" as const, activation: "armed" as const,
      autonomous_round_budget: 10,
      autonomous_rounds_consumed: 2,
      blocked_reason: null,
      origin: { kind: "runtime_control" as const },
      last_round_message_id: null,
    };
    h.transport.respond(read.id, domainReceipt("goal", [{ current }]));

    const mutate = await nextRequest(h, "goal/control");
    assert.deepEqual(paramsOf(mutate, "goal/control").control, {
      action: "mutate",
      expected: current.reference,
      mutation,
    });
    h.transport.respondError(mutate.id, {
      code: -32000,
      message: "Stale GoalRef; current revision is 8",
      data: { kind: "invalid_state" },
    });
    const outcome = await pending;
    assert.equal(outcome.kind, "transient");
    // A stale expectation is reported, not retried with a guessed revision.
    assert.equal(h.transport.log.count("goal/control"), 2);
  });
});

describe("command registry", () => {
  it("declares exactly the bounded command surface", () => {
    assert.deepEqual(
      COMMANDS.map((command) => command.name),
      [
        "/workflow-recovery", "/schedules",
      "/context-model", "/capabilities", "/attach", "/queue",
        "/export",
        "/settings",
        "/content",
        "/help",
        "/goal",
        "/model",
        "/model-position",
        "/new",
        "/resume",
        "/session",
        "/name",
        "/fork",
        "/tree",
        "/tools",
        "/plugins",
        "/skills",
        "/todos",
        "/status",
        "/context",
        "/compact",
        "/debug",
        "/show-reasoning",
        "/expand",
        "/cancel",
        "/live", "/observation", "/observation-value", "/agents", "/agent-read", "/send-message", "/wait-agent", "/interrupt-agent",
        "/jobs", "/job-output", "/job-kill", "/job-status", "/job-wait", "/job-cancel",
        "/files",
        "/quit",
      ],
    );
  });

  it("no longer declares /approve: the human-input surface owns answers", () => {
    // Issue #185 removed the command-driven approval path. Approvals are
    // answered in the unified human-input surface through the same typed
    // `interaction_respond` operation, never through a command.
    const names = COMMANDS.map((command) => command.name);
    assert.ok(!names.includes("/approve"));
  });

  it("declares no shell, file, or Skill-execution escape", () => {
    // These would bypass rustX semantics entirely. There is no `!bash`, no
    // `@file` attachment, and no client-side Skill invocation.
    const names = COMMANDS.map((command) => command.name);
    for (const forbidden of ["!", "@", "/bash", "/sh", "/run", "/read", "/edit"]) {
      assert.ok(!names.includes(forbidden), `${forbidden} must not exist`);
    }
  });

  it("splits a command line into a name and its argument", () => {
    assert.deepEqual(parseCommandLine("/model"), {
      name: "/model",
      argument: "",
    });
    assert.deepEqual(parseCommandLine("  /model alpha/model-a  "), {
      name: "/model",
      argument: "alpha/model-a",
    });
    assert.equal(parseCommandLine("just a message"), undefined);
    assert.equal(parseCommandLine("what about a / mid-sentence"), undefined);
  });
});

describe("slash-command autocomplete", () => {
  const provider = new SlashCommandAutocompleteProvider();

  it("completes only rustX commands", async () => {
    const suggestions = await provider.getSuggestions(["/mo"], 0, 3, {
      signal: new AbortController().signal,
    });
    assert.ok(suggestions);
    assert.deepEqual(
      suggestions.items.map((item) => item.value),
      ["/model", "/model-position", "/context-model"],
    );
  });

  it("offers the whole table for a bare slash", async () => {
    const suggestions = await provider.getSuggestions(["/"], 0, 1, {
      signal: new AbortController().signal,
    });
    assert.equal(suggestions?.items.length, COMMANDS.length);
  });

  it("never triggers file completion", () => {
    // Pi's CombinedAutocompleteProvider walks the filesystem and may invoke
    // `fd`. This client has no workspace reader by design.
    assert.equal(provider.shouldTriggerFileCompletion(), false);
  });

  it("does not treat prose or an argument position as a command", () => {
    assert.equal(commandPrefix(["hello /model"], 0, 12), undefined);
    assert.equal(commandPrefix(["/model alpha/"], 0, 13), undefined);
    assert.equal(commandPrefix(["line one", "/model"], 1, 6), undefined);
    assert.equal(commandPrefix(["/mod"], 0, 4), "/mod");
  });

  it("applies a completion by replacing the command token", () => {
    const applied = provider.applyCompletion(
      ["/mo extra"],
      0,
      3,
      { value: "/model", label: "/model" },
      "/mo",
    );
    assert.equal(applied.lines[0], "/model  extra");
    assert.equal(applied.cursorCol, "/model ".length);
  });
});

describe("CommandDispatcher", () => {
  it("routes /export through the local byte consumer and reports its outcome", async () => {
    const h = await harness();
    const calls: string[][] = [];
    h.host.exportSession = async (id, destination) => { calls.push([id, destination]); return destination; };
    const result = await h.dispatcher.submit("/export /client/a path.zip");
    assert.deepEqual(calls, [[h.session.sessionId, "/client/a path.zip"]]);
    assert.deepEqual(result, { kind: "transient", level: "info", text: "Session archive saved to /client/a path.zip" });
    h.host.exportSession = async () => { throw new Error("Native preflight failed"); };
    const failure = await h.dispatcher.submit("/export");
    assert.equal(failure.kind, "transient");
    if (failure.kind === "transient") { assert.equal(failure.level, "error"); assert.match(failure.text, /Native preflight failed/); }
    assert.equal(h.transport.log.count("inbound/queue"), 0);
  });

  it("submits plain text as one inbound message", async () => {
    const h = await harness();
    const submitting = h.dispatcher.submit("hello runtime");
    const start = await nextRequest(h, "inbound/queue");
    const params = paramsOf(start, "inbound/queue");

    // Inbound content is carried verbatim, addressed at the full attachment
    // target. The client composes nothing and interprets nothing.
    assert.deepEqual(params.target, h.target);
    assert.deepEqual(params.content, [{ type: "text", text: "hello runtime" }]);

    h.transport.respond(start.id, {
      type: "inbound_accepted",
      message_id: "m1",
      inbound_sequence: "1",
    });
    assert.deepEqual(await submitting, { kind: "none" });
  });

  it("keeps ordinary editor text as inbound while a questionnaire is pending", async () => {
    const h = await harness(
      snapshot({ pending_interactions: [questionnaireInteraction()] }),
    );
    const responding = h.dispatcher.submit("production");
    const start = await nextRequest(h, "inbound/queue");

    // A pending Questionnaire never captures the editor: only the focused
    // human-input surface answers one, and it does so with a typed response.
    assert.deepEqual(paramsOf(start, "inbound/queue").content, [
      { type: "text", text: "production" },
    ]);
    assert.equal(h.transport.log.count("interaction/respond"), 0);
    h.transport.respond(start.id, {
      type: "inbound_accepted",
      message_id: "m-question-text",
      inbound_sequence: "1",
    });
    assert.deepEqual(await responding, { kind: "none" });
  });

  it("keeps questionnaire answers out of shell parsing", async () => {
    const h = await harness(
      snapshot({
        pending_interactions: [
          questionnaireInteraction("attempt-1-interaction-question-open"),
        ],
      }),
    );
    const responding = h.dispatcher.submit("a private environment");
    const start = await nextRequest(h, "inbound/queue");
    assert.deepEqual(paramsOf(start, "inbound/queue").content, [
      { type: "text", text: "a private environment" },
    ]);
    h.transport.respond(start.id, {
      type: "inbound_accepted",
      message_id: "m-free-text",
      inbound_sequence: "1",
    });
    assert.deepEqual(await responding, { kind: "none" });
  });

  it("does not route ordinary text to any pending questionnaire", async () => {
    const h = await harness(
      snapshot({
        pending_interactions: [
          questionnaireInteraction("attempt-1-interaction-z"),
          questionnaireInteraction("attempt-1-interaction-a"),
        ],
      }),
    );
    const responding = h.dispatcher.submit("production");
    const start = await nextRequest(h, "inbound/queue");
    assert.equal(h.transport.log.count("interaction/respond"), 0);
    h.transport.respond(start.id, {
      type: "inbound_accepted",
      message_id: "m-question-text",
      inbound_sequence: "1",
    });
    assert.deepEqual(await responding, { kind: "none" });
  });

  it("keeps questionnaire decisions inside the overlay protocol", async () => {
    const h = await harness(
      snapshot({ pending_interactions: [questionnaireInteraction()] }),
    );
    const submitting = h.dispatcher.submit("custom environment");
    const start = await nextRequest(h, "inbound/queue");
    assert.equal(h.transport.log.count("interaction/respond"), 0);
    h.transport.respond(start.id, {
      type: "inbound_accepted",
      message_id: "m-custom-text",
      inbound_sequence: "1",
    });
    assert.deepEqual(await submitting, { kind: "none" });
  });

  it("renders /help from the command table", async () => {
    const { dispatcher } = await harness();
    const outcome = await dispatcher.submit("/help");
    assert.equal(outcome.kind, "inspect");
    if (outcome.kind !== "inspect") {
      return;
    }
    assert.equal(outcome.title, "Help");
    for (const command of COMMANDS) {
      assert.ok(outcome.body.includes(command.name), command.name);
    }
    assert.match(outcome.body, /human-input surface/);
  });

  it("renders /model show from the runtime-owned session state", async () => {
    const { dispatcher } = await harness(
      snapshot({ model: sessionModel("alpha/model-a") }),
    );
    const outcome = await dispatcher.submit("/model show");
    assert.equal(outcome.kind, "inspect");
    if (outcome.kind !== "inspect") {
      return;
    }
    assert.equal(outcome.title, "Model");
    assert.match(outcome.body, /alpha\/model-a/);
    assert.match(outcome.body, /context window: 128000/);
    // No provider endpoint or credential can appear: neither is in the view.
    assert.ok(!/apiKey|api_key|baseUrl/i.test(outcome.body));
  });

  it("shows both models when the session moved past the running attempt", async () => {
    const { dispatcher, session } = await harness(
      snapshot({
        model: sessionModel("beta/model-b"),
        attempt: {
          attempt_id: "a1",
          phase: { type: "running" },
          turn: 1,
          execution_settings: null,
          model: attemptModel("alpha/model-a"),
        },
      }),
    );
    assert.equal(session.state?.attempt?.model!.primary.model, "alpha/model-a");

    const outcome = await dispatcher.submit("/model show");
    assert.equal(outcome.kind, "inspect");
    if (outcome.kind !== "inspect") {
      return;
    }
    assert.match(outcome.body, /Active attempt model \(frozen at admission\)/);
    assert.match(outcome.body, /this attempt keeps its frozen model, profile, parameters and summary policy/);
  });

  it("changes the model only through model_catalog_get + model_set", async () => {
    const auxiliaryPolicy = {
      mode: "explicit" as const,
      model: "summary/model-s",
      profile: { mode: "explicit" as const, id: "compact" },
      request_params: { summary_tag: "keep" },
    };
    const h = await harness(
      snapshot({
        model: {
          ...sessionModel("alpha/model-a"),
          configured: {
            model: "alpha/model-a",
            profile: "on",
            requestParams: { temperature: 0.2 },
            maxOutputTokens: 777,
            auxiliary: auxiliaryPolicy,
          },
        },
        attempt: {
          attempt_id: "attempt-a",
          phase: { type: "running" },
          turn: 1,
          execution_settings: null,
          model: attemptModel("alpha/model-a"),
        },
      }),
    );
    const changing = h.dispatcher.submit("/model beta/model-b");

    // The client reads the runtime's own catalog. It never opens rustx.toml.
    const catalog = await nextRequest(h, "session/models");
    h.transport.respond(catalog.id, domainReceipt('model_catalog.models',({
        models: [
          {
            model: "beta/model-b",
            protocol: "openai_chat_completions",
            contextWindow: 32_000,
            maxOutputTokens: 2_048,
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
            profiles: [{ id: "off" }],
            defaultProfile: "off",
            credentialSource: { type: "environment", variable: "RUSTX_KEY" },
          },
        ],
      }).models??[]));

    const modelRead = await nextRequest(h, "session/model");
    h.transport.respond(modelRead.id, domainReceipt('model',[h.session.state.sessionModel!]));
    const modelSet = await nextRequest(h, "session/setModel");
    // A deliberate whole-state replacement: primary overrides reset — the
    // runtime resolves the new model's default profile — while the
    // independent summary policy survives exactly.
    assert.deepEqual(paramsOf(modelSet, "session/setModel").config, {
      model: "beta/model-b",
      requestParams: {},
      auxiliary: auxiliaryPolicy,
    });
    h.transport.respond(modelSet.id, {type:"model_set",settings_revision:"1"});
    const confirmedModelRead = await nextRequest(h,"session/model");
    h.transport.respond(confirmedModelRead.id,domainReceipt("model",[sessionModel("beta/model-b")]));

    const outcome = await changing;
    assert.equal(outcome.kind, "transient");
    if (outcome.kind === "transient") {
      assert.match(outcome.text, /session model -> beta\/model-b/);
      assert.match(outcome.text, /current attempt remains alpha\/model-a/);
      assert.match(outcome.text, /change applies to next attempt/);
      const surface = new TransientFeedbackSurface();
      surface.replace(outcome);
      const rendered = surface.render(80).join("\n");
      assert.match(rendered, /beta\/model-b/);
      assert.match(rendered, /alpha\/model-a/);
      assert.match(rendered, /next attempt/);
      assert.ok(surface.render(80).length <= 3);
    }
  });

  it("keeps a two-phase model command on its admitted attachment", async () => {
    const catalogStarted = deferred<undefined>();
    const catalogResponse = deferred<{
      models: ReturnType<typeof catalogModel>[];
    }>();
    let aCatalog = 0;
    let aModelSet = 0;
    let bModelSet = 0;
    const sessionA = {
      state: emptyPresentationState(sessionModel("alpha/model-a")),
      modelGet: async () => sessionModel("alpha/model-a"),
      modelCatalog: async () => {
        aCatalog += 1;
        catalogStarted.resolve(undefined);
        return catalogResponse.promise;
      },
      modelSet: async () => {
        aModelSet += 1;
        return sessionModel("beta/model-b");
      },
    } as unknown as AppServerSession;
    const sessionB = {
      state: emptyPresentationState(sessionModel("alpha/model-a")),
      modelSet: async () => {
        bModelSet += 1;
        return sessionModel("beta/model-b");
      },
    } as unknown as AppServerSession;
    const dispatcher = new CommandDispatcher({
      host: {} as never,
      session: sessionA,
      sessionSettings: SESSION_SETTINGS,
      diagnostics: NO_DIAGNOSTICS,
    });

    const changing = dispatcher.submit("/model beta/model-b");
    await catalogStarted.promise;

    // Rebinding changes admission for future invocations while the admitted
    // two-phase command is still waiting on A's catalog response.
    dispatcher.setSession(sessionB);
    catalogResponse.resolve({ models: [catalogModel("beta/model-b")] });

    const outcome = await changing;
    assert.equal(outcome.kind, "transient");
    assert.equal(aCatalog, 1);
    assert.equal(aModelSet, 1, "the admitted command completes on A");
    assert.equal(bModelSet, 0, "the admitted command must never retarget B");
  });

  it("rejects a model the runtime catalog does not offer", async () => {
    const h = await harness();
    const changing = h.dispatcher.submit("/model made/up");
    const catalog = await nextRequest(h, "session/models");
    h.transport.respond(catalog.id, domainReceipt('model_catalog.models',({ models: [] }).models??[]));

    const outcome = await changing;
    assert.equal(outcome.kind, "transient");
    if (outcome.kind === "transient") {
      assert.equal(outcome.level, "error");
      assert.match(outcome.text, /not in the runtime's catalog/);
    }
    // No mutation was attempted for an unknown reference.
    assert.equal(h.transport.log.count("session/setModel"), 0);
  });

  it("opens the model selector from the runtime catalog", async () => {
    const h = await harness();
    const choosing = h.dispatcher.submit("/model");
    // The selector reads the runtime catalog, never rustx.toml.
    const catalog = await nextRequest(h, "session/models");
    h.transport.respond(catalog.id, domainReceipt('model_catalog.models',({
        models: [
          {
            model: "beta/model-b",
            protocol: "openai_chat_completions",
            contextWindow: 32_000,
            maxOutputTokens: 2_048,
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
          },
        ],
      }).models??[]));

    const outcome = await choosing;
    assert.equal(outcome.kind, "choose_model");
    if (outcome.kind === "choose_model") {
      assert.deepEqual(
        outcome.models.map((model) => model.model),
        ["beta/model-b"],
      );
    }
    // Opening the selector mutates nothing.
    assert.equal(h.transport.log.count("session/setModel"), 0);
  });

  it("reads authoritative Session metadata for /session", async () => {
    const h = await harness();
    const reading = h.dispatcher.submit("/session");
    const read = await nextRequest(h, "session/read");
    assert.equal(paramsOf(read, "session/read").session_id, "ses_84097828-fc31-78c8-9292-10df48901a85");
    h.transport.respond(read.id, {
      type: "session",
      session: sessionView({ name: "review" }),
    });

    const outcome = await reading;
    assert.equal(outcome.kind, "inspect");
    if (outcome.kind === "inspect") {
      assert.equal(outcome.title, "Session");
      assert.match(outcome.body, /name review/);
      assert.ok(outcome.body.includes(`session ${sessionView().id}`));
      assert.ok(outcome.body.includes(`active node ${sessionView().active_node}`));
      assert.ok(outcome.body.includes(`conversation ${sessionView().active_conversation_id}`));
    }
  });

  it("lists persisted Sessions for /resume and does not choose in the client", async () => {
    const h = await harness();
    const resuming = h.dispatcher.submit("/resume");
    const list = await nextRequest(h, "session/list");
    h.transport.respond(list.id, {
      type: "sessions",

      sessions: [
        summaryFor({
          id: "ses_84097828-fc31-78c8-9292-10df48901a85",
          name: "current",
          updated_at: "2026-08-21T00:00:00Z",
          cwd: "/server/work", ownership_generation: "1", active_node: "node_35971be6-e9bb-724a-8955-82fe0e42e048",
        }),
        summaryFor({
          id: "ses_5d906140-8048-712d-8539-25aed45333a1",
          name: "saved review",
          updated_at: "2026-08-20T00:00:00Z",
          cwd: "/server/work", ownership_generation: "1", active_node: "node_1779f59f-4df2-71f6-b81a-eb08fb52a5d8",
        }),
      ],
    });

    const outcome = await resuming;
    assert.equal(outcome.kind, "choose_session");
    if (outcome.kind === "choose_session") {
      assert.deepEqual(outcome.sessions.map((session) => session.id), [
        "ses_84097828-fc31-78c8-9292-10df48901a85",
        "ses_5d906140-8048-712d-8539-25aed45333a1",
      ]);
    }
    // The durable list is a read: choosing is the user's, and focusing is a
    // separate step that this command does not take.
    assert.equal(h.transport.log.count("thread/resume"), 1);
  });

  it("selecting a Session is a focus intent, with no request of its own", async () => {
    const h = await harness();
    const before = h.transport.log.requests.length;

    // Choosing a row in the picker names the Session to show. It does not
    // detach, cancel, unload, or replace anything, so it writes nothing here:
    // the app performs the attach when it changes focus.
    assert.deepEqual(h.dispatcher.selectSession("ses_5d906140-8048-712d-8539-25aed45333a1"), {
      kind: "focus_session",
      retryInitialization: true,
      sessionId: "ses_5d906140-8048-712d-8539-25aed45333a1",
    });
    assert.deepEqual(h.dispatcher.selectTreeNode("ses_5d906140-8048-712d-8539-25aed45333a1", "node_cda805b6-0c45-73dd-81b4-8a4571613b8e"), {
      kind: "focus_session",
      retryInitialization: true,
      sessionId: "ses_5d906140-8048-712d-8539-25aed45333a1",
      nodeId: "node_cda805b6-0c45-73dd-81b4-8a4571613b8e",
    });
    assert.equal(h.transport.log.requests.length, before);
  });

  it("turns durable Session failures into error outcomes without ending the connection", async () => {
    const h = await harness();
    const boundary = {
      surface_revision: "4",
      locator:{type:"by_message_id" as const,message_id:"user-c"},block_count:"1",content:[],collections:[],
      message: {
        id: "user-c",
        content: [{ type: "text" as const, text: "try again" }],
        source: "human" as const,
        kind: "message" as const,
      },
    };

    const forking = h.dispatcher.forkAt(boundary);
    const fork = await nextRequest(h, "thread/fork");
    h.transport.respondError(fork.id, {
      code: -32000,
      message: "stale boundary",
      data: { kind: "invalid_state" },
    });
    assert.equal((await forking).kind, "transient");

    const branching = h.dispatcher.branchAt(boundary);
    const read = await nextRequest(h, "session/read");
    h.transport.respond(read.id, { type: "session", session: sessionView() });
    const branch = await nextRequest(h, "session/branch");
    h.transport.respondError(branch.id, {
      code: -32000,
      message: "catalog failure",
      data: { kind: "operation_failed" },
    });
    assert.equal((await branching).kind, "transient");

    // A semantic Session failure is a healthy protocol response, so the
    // connection remains usable for the next overlay request.
    assert.equal(h.client.closed, undefined);
  });

  it("creates a new Session from this client's Session settings", async () => {
    const h = await harness();
    const creating = h.dispatcher.submit("/new");
    const create = await nextRequest(h, "thread/start");
    // The Session's cwd is a Session selection, supplied here. The App Server
    // process's own launch directory is never substituted for it.
    assert.deepEqual(paramsOf(create, "thread/start").settings, SESSION_SETTINGS);
    h.transport.respond(create.id, { thread:threadFor(sessionView({ id: "ses_5d906140-8048-712d-8539-25aed45333a1", name: "New session" })),
      type: "session_transition",
      session: sessionView({ id: "ses_5d906140-8048-712d-8539-25aed45333a1", name: "New session" }),
    });

    const outcome = await creating;
    assert.equal(outcome.kind, "focus_session");
    if (outcome.kind === "focus_session") {
      assert.equal(outcome.sessionId, "ses_5d906140-8048-712d-8539-25aed45333a1");
      assert.match(outcome.notice ?? "", /created session/);
    }
    // Creating a Session replaces no process and stops nothing.
    const methods = h.transport.log.requests.map((request) => request.method);
    assert.ok(!methods.includes("session/switchNode"));
    assert.ok(!methods.includes("turn/interrupt"));
  });

  it("names the Session as metadata without emitting a conversation message", async () => {
    const h = await harness();
    const naming = h.dispatcher.submit("/name design review");
    const rename = await nextRequest(h, "session/name");
    assert.deepEqual(paramsOf(rename, "session/name"), {
      session_id: "ses_84097828-fc31-78c8-9292-10df48901a85",
      name: "design review",
    });
    h.transport.respond(rename.id, {
      type: "session",
      session: sessionView({ name: "design review" }),
    });

    const outcome = await naming;
    assert.equal(outcome.kind, "transient");
    if (outcome.kind === "transient") {
      assert.match(outcome.text, /session named design review/);
    }
    assert.equal(h.transport.log.count("inbound/queue"), 0);
  });

  // A Session is unnamed until someone names it, so a bare `/name` answers
  // with the fact rather than a usage error, and it never writes metadata.
  it("reports the active Session name instead of naming it", async () => {
    const h = await harness();
    const asking = h.dispatcher.submit("/name");
    const read = await nextRequest(h, "session/read");
    h.transport.respond(read.id, { type: "session", session: sessionView() });

    const unnamed = await asking;
    assert.equal(unnamed.kind, "transient");
    if (unnamed.kind === "transient") {
      assert.ok(unnamed.text.includes(`${sessionView().id} is unnamed`));
    }

    const again = h.dispatcher.submit("/name");
    const second = await nextRequest(h, "session/read");
    h.transport.respond(second.id, {
      type: "session",
      session: sessionView({ name: "design review" }),
    });
    const named = await again;
    assert.equal(named.kind, "transient");
    if (named.kind === "transient") {
      assert.match(named.text, /session name: design review/);
    }
    assert.equal(h.transport.log.count("session/name"), 0);
  });

  it("can fork submitted editor content again with the same committed attachment name", async () => {
    const h = await harness();
    const child = sessionView({ id: "ses_5d906140-8048-712d-8539-25aed45333a1" });
    const text = { type: "text" as const, text: "shared attachment" };
    const receipt = { type: "upload" as const, session_id: child.id, batch_id: "batch", name: 'note.txt', token: "retained" };
    const blocks = [text, receipt];
    const forking = h.dispatcher.forkAt({
      surface_revision: "1", locator: { type: "by_ledger_position", position: 1 },
      block_count: String(blocks.length), content: [], collections: [],
    });
    const fork = await nextRequest(h, "thread/fork");
    h.transport.respond(fork.id, {
      type: "session_transition", thread: threadFor(child), session: child, editor: h.transport.editor(child, blocks),
    });

    const outcome = await forking;
    assert.ok(outcome.kind === "focus_session" && outcome.editorContent, JSON.stringify(outcome));
    assert.equal(outcome.sessionId, child.id);
    const draft = new ComposerDraft();
    draft.restore(outcome.editorContent);
    const destination = await harness(snapshot(), child.id);
    const sending = destination.session.submitInbound(draft.submission());
    const queued = await nextRequest(destination, "inbound/queue");
    const sent = paramsOf(queued, "inbound/queue").content;
    destination.transport.respond(queued.id, { type: "inbound_accepted", message_id: "sent", inbound_sequence: "1" });
    const { messageId } = await sending;

    const reforking = destination.dispatcher.forkAt({
      surface_revision: "2", locator: { type: "by_message_id", message_id: messageId },
      block_count: String(sent.length), content: [], collections: [],
    });
    const refork = await nextRequest(destination, "thread/fork");
    const grandchild = sessionView({ id: "ses_9e833474-14c1-7f0a-b21d-6dc40c540d12" });
    const restored = sent.map(block => block.type === "upload" ? { ...block, session_id: grandchild.id } : block);
    destination.transport.respond(refork.id, {
      type: "session_transition", thread: threadFor(grandchild), session: grandchild, editor: destination.transport.editor(grandchild, restored),
    });
    const reopened = await reforking;
    assert.ok(reopened.kind === "focus_session", JSON.stringify(reopened));
    assert.deepEqual(reopened.editorContent, [text, { ...receipt, session_id: grandchild.id }]);
    assert.deepEqual(sent, [text, receipt]);
    assert.doesNotMatch(reopened.notice ?? "", /unavailable/i);
    destination.client.close();
    h.client.close();
  });

  it("returns native fork boundaries for the picker", async () => {
    const h = await harness();
    const forking = h.dispatcher.submit("/fork");
    const boundaries = await nextRequest(h, "session/boundaries");
    // Boundaries are a live Surface read against the attached target, so the
    // revision a selection carries is the one the reader is looking at.
    assert.deepEqual(paramsOf(boundaries, "session/boundaries").target, h.target);
    h.transport.respond(boundaries.id, {
      type: "boundaries",
      surface_revision: "3",
      boundaries: [
        {
          surface_revision: "3",
          locator:{type:"by_message_id" as const,message_id:"user-c"},block_count:"1",content:[],collections:[],
          message: {
            id: "user-c",
            content: [{ type: "text", text: "C" }],
            source: "human",
            kind: "message",
          },
        },
      ],
      next_offset: null,
    });

    const outcome = await forking;
    assert.deepEqual(outcome, {
      kind: "choose_fork",
      boundaries: [
        {
          surface_revision: "3",
          locator:{type:"by_message_id" as const,message_id:"user-c"},block_count:"1",content:[],collections:[],
          message: {
            id: "user-c",
            content: [{ type: "text", text: "C" }],
            source: "human",
            kind: "message",
          },
        },
      ],
      nextOffset: undefined,
    });
  });

  it("treats /show-reasoning and /expand as client display preferences", async () => {
    const h = await harness();
    const before = h.transport.log.requests.length;

    assert.deepEqual(await h.dispatcher.submit("/show-reasoning"), {
      kind: "preference",
      preference: { type: "reasoning" },
    });
    assert.deepEqual(await h.dispatcher.submit("/show-reasoning off"), {
      kind: "preference",
      preference: { type: "reasoning", visible: false },
    });
    assert.deepEqual(await h.dispatcher.submit("/show-reasoning on"), {
      kind: "preference",
      preference: { type: "reasoning", visible: true },
    });
    assert.deepEqual(await h.dispatcher.submit("/expand"), {
      kind: "preference",
      preference: { type: "expand", target: "latest" },
    });
    assert.deepEqual(await h.dispatcher.submit("/expand all"), {
      kind: "preference",
      preference: { type: "expand", target: "all" },
    });
    assert.deepEqual(await h.dispatcher.submit("/expand none"), {
      kind: "preference",
      preference: { type: "expand", target: "none" },
    });
    assert.deepEqual(await h.dispatcher.submit("/expand call-7"), {
      kind: "preference",
      preference: { type: "expand_call", callId: "call-7" },
    });

    // Not one of them reached the server: display is not a request.
    assert.equal(h.transport.log.requests.length, before);
  });

  it("CFG238 rejects obsolete /reasoning and keeps display toggles out of semantic state", async () => {
    const h = await harness();
    const before = structuredClone(h.session.state);
    const written = h.transport.log.requests.length;
    for (const command of ["/show-reasoning on", "/show-reasoning off"]) {
      assert.equal((await h.dispatcher.submit(command)).kind, "preference");
      assert.deepEqual(h.session.state, before);
    }
    const obsolete = await h.dispatcher.submit("/reasoning on");
    assert.equal(obsolete.kind, "transient");
    if (obsolete.kind === "transient") assert.match(obsolete.text, /unknown command/);
    assert.deepEqual(h.session.state, before);
    assert.equal(
      h.transport.log.requests.length,
      written,
      "no model, tool, history, or save mutation reaches the server",
    );
    assert.ok(!COMMANDS.some((command) => command.name === "/reasoning"));
  });

  for (const profile of ["default", "clear", "off", "set", "on", null]) {
    it(`CFG238 profile grammar selects ${profile ?? "catalog default"} through a whole-state replacement`, async () => {
      const h = await harness();
      const before = structuredClone(h.session.state);
      const command = h.dispatcher.submit(
        profile === null ? "/model profile clear" : `/model profile set ${profile}`,
      );
      const read = await nextRequest(h, "session/model");
      const current = sessionModel("alpha/model-a");
      current.configured.profile = "previous";
      current.configured.requestParams = { temperature: 0.5 };
      current.configured.maxOutputTokens = 2048;
      current.configured.auxiliary = {
        mode: "explicit",
        model: "alpha/summary",
        request_params: { temperature: 0.2 },
      };
      h.transport.respond(read.id, domainReceipt('model',[current]));

      const set = await nextRequest(h, "session/setModel");
      const expected = { ...current.configured };
      if (profile === null) delete expected.profile;
      else expected.profile = profile;
      assert.deepEqual(paramsOf(set, "session/setModel").config, expected);
      assert.equal(paramsOf(set, "session/setModel").recover_unavailable_auxiliary, undefined);
      h.transport.respond(set.id, { type: "model_set", settings_revision: "1" });
      const readback = await nextRequest(h, "session/model");
      h.transport.respond(readback.id, domainReceipt("model", [{ ...current, configured: expected }]));
      const outcome = await command;
      assert.equal(outcome.kind, "transient");
      if (outcome.kind === "transient") {
        assert.equal(outcome.level, "info");
        assert.match(outcome.text, /profile/);
      }
      assert.equal(h.transport.log.count("session/setModel"), 1);
      assert.deepEqual(
        h.session.state,
        before,
        "responses never mutate the semantic projection",
      );
    });
  }

  it("selecting the current model submits its complete configuration and reports success only after native acknowledgement", async () => {
    const h = await harness();
    const choosing = h.dispatcher.selectModel(catalogModel("alpha/model-a"));
    const current = sessionModel("alpha/model-a");
    current.configured = { model: "alpha/model-a", profile: "high", requestParams: { temperature: 0.3 }, maxOutputTokens: 777, auxiliary: { mode: "explicit", model: "alpha/summary" } };
    const read = await nextRequest(h, "session/model");
    h.transport.respond(read.id, domainReceipt('model',[current]));
    const set = await nextRequest(h, "session/setModel");
    assert.deepEqual(paramsOf(set, "session/setModel").config, current.configured);
    assert.equal(paramsOf(set, "session/setModel").recover_unavailable_auxiliary, undefined);
    let acknowledged = false;
    void choosing.then(() => { acknowledged = true; });
    await Promise.resolve();
    assert.equal(acknowledged, false, "model-name equality cannot acknowledge explicit intent");
    h.transport.respond(set.id, {type:'model_set',settings_revision:'1'});
    const confirmed=await nextRequest(h,'session/model');
    h.transport.respond(confirmed.id,domainReceipt('model',[current]));
    const outcome = await choosing;
    assert.equal(outcome.kind, "transient");
    if (outcome.kind === "transient") assert.match(outcome.text, /profile, overrides and auxiliary policies preserved/);
    assert.equal(h.transport.log.count("session/setModel"), 1);
  });

  it("selecting the current model cannot report success when native authority rejects explicit intent", async () => {
    const h = await harness();
    const choosing = h.dispatcher.selectModel(catalogModel("alpha/model-a"));
    const read = await nextRequest(h, "session/model");
    h.transport.respond(read.id, domainReceipt('model',[sessionModel("alpha/model-a")]));
    const set = await nextRequest(h, "session/setModel");
    h.transport.respondError(set.id, { code: -32000, message: "selection conflict", data: { kind: "operation_failed" } });
    const reread = await nextRequest(h, "session/checkpoint");
    h.transport.respond(reread.id, {type:'checkpoint',checkpoint:checkpoint(snapshot(),runtimeCursor(0))});
    const subscribe = await nextRequest(h, "session/subscribe");
    h.transport.respond(subscribe.id, { type: "subscribed", after_cursor: runtimeCursor(0) });
    const outcome = await choosing;
    assert.equal(outcome.kind, "transient");
    if (outcome.kind === "transient") {
      assert.equal(outcome.level, "error");
      assert.match(outcome.text, /selection conflict/);
    }
    assert.equal(h.session.modelSelectionOutcomeUnknown, false);
  });

  it("CFG238 rejects obsolete ambiguous profile syntax without a native operation", async () => {
    const h = await harness();
    const before = h.transport.log.requests.length;
    for (const text of [
      "/model profile default",
      "/model profile off",
      "/model profile set",
      "/model profile",
      "/model profile clear extra",
    ]) {
      const result = await h.dispatcher.submit(text);
      assert.equal(result.kind, "transient");
      if (result.kind === "transient")
        assert.equal(
          result.text,
          "usage: /model profile set <id> | /model profile clear",
        );
    }
    assert.equal(h.transport.log.requests.length, before);
  });

  it("renders configured and effective auxiliary model facts in /model show", () => {
    const effective = sessionModel("alpha/model-a", { profile: "low" });
    effective.configured.auxiliary = {
      mode: "explicit",
      model: "alpha/summary",
      profile: { mode: "explicit", id: "compact" },
    };
    effective.auxiliary = {
      mode: "explicit",
      effective: { ...effective.effective!, model: "alpha/summary", profile: "compact" },
    };
    const rendered = renderModel(emptyPresentationState(effective));
    assert.match(rendered, /configured auxiliary model: `alpha\/summary`/);
    assert.match(rendered, /configured auxiliary profile strategy: compact/);
    assert.match(rendered, /effective auxiliary model: `alpha\/summary`/);
    assert.match(rendered, /effective auxiliary profile: compact/);
  });

  it("auxiliary follow resets session mode and lowest profile through model_set", async () => {
    const h = await harness();
    const command = h.dispatcher.submit("/model auxiliary follow");
    const read = await nextRequest(h, "session/model");
    const current = sessionModel("alpha/model-a");
    current.configured.auxiliary = {
      mode: "explicit",
      model: "alpha/summary",
      profile: { mode: "explicit", id: "compact" },
    };
    h.transport.respond(read.id, domainReceipt("model", [current]));
    const set = await nextRequest(h, "session/setModel");
    assert.deepEqual(paramsOf(set, "session/setModel").config.auxiliary, {
      mode: "session",
      profile: { mode: "lowest" },
    });
    h.transport.respond(set.id, { type: "model_set", settings_revision: "1" });
    const confirmed = await nextRequest(h, "session/model");
    h.transport.respond(
      confirmed.id,
      domainReceipt("model", [
        {
          ...current,
          configured: {
            ...current.configured,
            auxiliary: { mode: "session", profile: { mode: "lowest" } },
          },
        },
      ]),
    );
    const outcome = await command;
    assert.equal(outcome.kind, "transient");
    if (outcome.kind === "transient") {
      assert.match(outcome.text, /follows session primary model/);
      assert.match(outcome.text, /profile strategy lowest/);
    }
  });

  for (const model of ["alpha/summary", `alpha/${"a".repeat(257)}`]) {
    it(`auxiliary set carries profile and overrides onto ${model}`, async () => {
      const h = await harness();
      const command = h.dispatcher.submit(`/model auxiliary set ${model}`);
      // Native ID verification only — no first-page catalog membership probe.
      const read = await nextRequest(h, "session/model");
      const current = sessionModel("alpha/model-a");
      current.configured.auxiliary = {
        mode: "session",
        profile: { mode: "lowest" },
        request_params: { summary_tag: "keep" },
        max_output_tokens: 256,
      };
      h.transport.respond(read.id, domainReceipt("model", [current]));
      const set = await nextRequest(h, "session/setModel");
      assert.deepEqual(paramsOf(set, "session/setModel").config.auxiliary, {
        mode: "explicit",
        model,
        profile: { mode: "lowest" },
        request_params: { summary_tag: "keep" },
        max_output_tokens: 256,
      });
      assert.equal(paramsOf(set, "session/setModel").recover_unavailable_auxiliary, undefined);
      h.transport.respond(set.id, { type: "model_set", settings_revision: "1" });
      const confirmed = await nextRequest(h, "session/model");
      h.transport.respond(
        confirmed.id,
        domainReceipt("model", [
          {
            ...current,
            configured: {
              ...current.configured,
              auxiliary: {
                mode: "explicit",
                model,
                profile: { mode: "lowest" },
                request_params: { summary_tag: "keep" },
                max_output_tokens: 256,
              },
            },
          },
        ]),
      );
      const outcome = await command;
      assert.equal(outcome.kind, "transient");
      if (outcome.kind === "transient") assert.ok(outcome.text.includes(model));
      assert.equal(h.transport.log.count("session/models"), 0);
    });
  }

  it("auxiliary set rejects a malformed or empty native model identity without catalog reads", async () => {
    const h = await harness();
    for (const [command, pattern] of [
      ["/model auxiliary set", /usage: \/model auxiliary/],
      ["/model auxiliary set leading/", /not a valid native model identity/],
      ["/model auxiliary set \/trailing", /not a valid native model identity/],
    ] as const) {
      const outcome = await h.dispatcher.submit(command);
      assert.equal(outcome.kind, "transient");
      if (outcome.kind === "transient") {
        assert.equal(outcome.level, "error");
        assert.match(outcome.text, pattern);
      }
      assert.equal(h.transport.log.count("session/models"), 0);
      assert.equal(h.transport.log.count("session/setModel"), 0);
    }
  });

  for (const [command, expectedProfile] of [
    ["/model auxiliary profile lowest", { mode: "lowest" }],
    ["/model auxiliary profile model_default", { mode: "model_default" }],
    ["/model auxiliary profile clear", { mode: "model_default" }],
    ["/model auxiliary profile set compact", { mode: "explicit", id: "compact" }],
  ] as const) {
    it(`auxiliary profile grammar commits ${expectedProfile.mode} through model_set`, async () => {
      const h = await harness();
      const changing = h.dispatcher.submit(command);
      const read = await nextRequest(h, "session/model");
      const current = sessionModel("alpha/model-a");
      current.configured.auxiliary = { mode: "explicit", model: "alpha/summary" };
      h.transport.respond(read.id, domainReceipt("model", [current]));
      const set = await nextRequest(h, "session/setModel");
      assert.deepEqual(paramsOf(set, "session/setModel").config.auxiliary, {
        mode: "explicit",
        model: "alpha/summary",
        profile: expectedProfile,
      });
      assert.equal(paramsOf(set, "session/setModel").recover_unavailable_auxiliary, undefined);
      h.transport.respond(set.id, { type: "model_set", settings_revision: "1" });
      const readback = await nextRequest(h, "session/model");
      h.transport.respond(readback.id, domainReceipt("model", [{ ...current, configured: { ...current.configured, auxiliary: { mode: "explicit", model: "alpha/summary", profile: expectedProfile } } }]));
      const outcome = await changing;
      assert.equal(outcome.kind, "transient");
      if (outcome.kind === "transient") {
        assert.equal(outcome.level, "info");
        assert.match(outcome.text, /Session auxiliary profile strategy/);
      }
    });
  }

  it("rejects obsolete auxiliary syntax without a native operation", async () => {
    const h = await harness();
    const before = h.transport.log.requests.length;
    for (const text of ["/model auxiliary", "/model auxiliary set", "/model auxiliary profile", "/model auxiliary profile set"]) {
      const result = await h.dispatcher.submit(text);
      assert.equal(result.kind, "transient");
      if (result.kind === "transient") assert.match(result.text, /usage: \/model auxiliary/);
    }
    assert.equal(h.transport.log.requests.length, before);
  });

  it("removed Session approval and save-default commands never reach the wire", async () => {
    const h = await harness(); const before = h.transport.log.requests.length;
    for (const command of ["/approval", "/defaults", "/save-default user model revision"]) {
      const result = await h.dispatcher.submit(command);
      assert.equal(result.kind, "transient");
      if (result.kind === "transient") assert.equal(result.level, "error");
    }
    assert.equal(h.transport.log.requests.length, before);
  });

  it("rejects an unusable /show-reasoning argument instead of guessing", async () => {
    const { dispatcher } = await harness();
    const outcome = await dispatcher.submit("/show-reasoning maybe");
    assert.equal(outcome.kind, "transient");
    if (outcome.kind === "transient") {
      assert.equal(outcome.level, "error");
      assert.match(outcome.text, /usage: \/show-reasoning \[on\|off\]/);
    }
  });

  it("renders /tools generically from the capability projection", async () => {
    const { dispatcher } = await harness(
      snapshot({ capabilities: capabilities(5) }),
    );
    const outcome = await dispatcher.submit("/tools");
    assert.equal(outcome.kind, "inspect");
    if (outcome.kind !== "inspect") {
      return;
    }
    assert.match(outcome.body, /capability revision 5/);
    assert.match(outcome.body, /### Active tools/);
    assert.match(outcome.body, /### Available but inactive/);
    assert.match(outcome.body, /`bash`/);
    assert.match(outcome.body, /mcp:corpus/);
    // Policies come from the runtime; nothing is inferred from the name.
    assert.match(outcome.body, /execution: foreground_only/);
  });

  it("shows available-but-inactive Tools without duplicating active Tools", async () => {
    const base = capabilities(6);
    const inactive = {
      ...base.available_tools![0]!,
      id: "tool-lint",
      name: "lint",
    };
    const { dispatcher } = await harness(
      snapshot({
        capabilities: {
          ...base,
          tools: [base.tools![0]!],
          available_tools: [...base.available_tools!, inactive],
        },
      }),
    );
    const outcome = await dispatcher.submit("/tools");
    assert.equal(outcome.kind, "inspect");
    if (outcome.kind !== "inspect") {
      return;
    }
    assert.match(outcome.body, /### Active tools/);
    assert.match(outcome.body, /### Available but inactive/);
    assert.match(outcome.body, /`lint`/);
    assert.equal((outcome.body.match(/`bash`/g) ?? []).length, 1);
    assert.equal((outcome.body.match(/`search`/g) ?? []).length, 1);
  });

  it("reports available Tools when the active registry is empty", () => {
    const base = capabilities(7);
    const rendered = renderTools({
      ...emptyPresentationState(sessionModel("alpha/model-a")),
      capabilities: { ...base, tools: [], available_tools: base.available_tools },
    });
    assert.match(rendered, /### Active tools\n- none/);
    assert.match(rendered, /### Available but inactive/);
    assert.match(rendered, /`bash`/);
    assert.match(rendered, /`search`/);
  });

  it("renders /skills from the runtime's Skill projection", async () => {
    const { dispatcher } = await harness(
      snapshot({ capabilities: capabilities(2) }),
    );
    const outcome = await dispatcher.submit("/skills");
    assert.equal(outcome.kind, "inspect");
    if (outcome.kind === "inspect") {
      assert.match(outcome.body, /`review` \(skill-review@1\)/);
      assert.match(outcome.body, /\.agents\/skills\/review\/SKILL\.md/);
    }
  });

  it("renders /status from typed sections, never the rendered body", async () => {
    // The model-facing body says something the typed sections do not, so a
    // renderer that parsed it would be caught here.
    const rendered = "<system-reminder>\nTimezone: UTC\nsentinel-from-rendered\n</system-reminder>";
    const { dispatcher } = await harness(
      snapshot({
        statuses: [
          agentStatus({
            status_message_id: "status-1",
            turn: 2,
            opportunities: { fresh_inbound: { target_message_id: "m1" } },
            sections: [
              temporalSection("2026-08-14T15:42:00Z"),
              todoSection({ active_count: 3 }),
            ],
            rendered,
          }),
        ],
      }),
    );

    const outcome = await dispatcher.submit("/status");
    assert.equal(outcome.kind, "inspect");
    if (outcome.kind !== "inspect") {
      return;
    }
    assert.match(outcome.body, /### Agent Status/);
    assert.match(outcome.body, /\*\*time\*\* — 15:42 UTC/);
    assert.match(outcome.body, /\*\*todo\*\* — 3 active/);
    assert.ok(
      !outcome.body.includes("sentinel-from-rendered"),
      "/status renders typed sections; the model-facing body is not a source",
    );
    // Provenance about the composition is kept and separated; generic
    // runtime diagnostics moved to the one diagnostic surface.
    assert.match(outcome.body, /Composed by attempt `a1` on turn 2/);
    assert.match(outcome.body, /`\/debug`/);
  });

  it("says so plainly when no Agent Status has been composed", async () => {
    const { dispatcher } = await harness(snapshot());
    const outcome = await dispatcher.submit("/status");
    assert.equal(outcome.kind, "inspect");
    if (outcome.kind !== "inspect") {
      return;
    }
    assert.match(outcome.body, /No Agent Status has been composed yet/);
  });

  it("keeps runtime and mailbox diagnostics on /debug", async () => {
    const { dispatcher } = await harness(
      snapshot({
        statuses: [agentStatus({ status_message_id: "status-1" })],
        inbound: {
          pending: [
            {
              revision: "0", sequence: "3",
              message: {
                id: "m2",
                content: [{ type: "text", text: "queued" }],
                source: "human",
                kind: "message",
              },
            },
          ],
          last_drain: { watermark: "2", count: 2 },
        },
      }),
    );

    const outcome = await dispatcher.submit("/debug");
    assert.equal(outcome.kind, "inspect");
    if (outcome.kind !== "inspect") {
      return;
    }
    assert.match(outcome.body, /inbound pending: 1/);
    assert.match(outcome.body, /last drain: watermark 2, 2 item\(s\)/);
    assert.match(outcome.body, /composed Agent Statuses: 1/);
    assert.match(outcome.body, /attempt: none/);
  });

  it("runs /compact through one canonical App Server operation", async () => {
    const h = await harness();
    const compacting = h.dispatcher.submit("/compact");
    const compact = await nextRequest(h, "context/compact");
    assert.deepEqual(paramsOf(compact, "context/compact").target, h.target);
    const context = {
        compaction_in_progress: false,
        compaction_count: 1,
        latest_compaction: {
          operation_id: "manual-compaction-operation-1",
          generation: "1",
          checkpoint_id: "conv_8498648a-66ba-716f-8243-8cf147533e52",
          activation_id: "4",
          tokens_before: { input_tokens: "8400", source: "estimated" as const },
          estimated_tokens_after: "1900",
        },
      };
    h.transport.respond(compact.id, compactReceipt(context));

    const outcome = await compacting;
    assert.equal(outcome.kind, "transient");
    if (outcome.kind === "transient") {
      assert.equal(outcome.level, "info");
      assert.equal(outcome.text, 'Compaction complete');
    }
    assert.equal(h.transport.log.count('session/checkpoint'), 1);
    assert.equal(h.transport.log.count('conversation/checkpointPage'), 0);
  });

  it("sends /compact instructions as focus hints", async () => {
    const h = await harness();
    const compacting = h.dispatcher.submit("/compact preserve deployment decisions");
    const compact = await nextRequest(h, "context/compact");
    assert.equal(paramsOf(compact, "context/compact").instructions, "preserve deployment decisions");
    h.transport.respond(compact.id, { type: "context_compaction_skipped" });
    const outcome = await compacting;
    assert.equal(outcome.kind, "transient");
    if (outcome.kind === "transient") {
      assert.equal(outcome.level, "info");
      assert.match(outcome.text, /No eligible conversation context/);
    }
  });

  it("rejects instructions over the UTF-8 byte limit before sending", async () => {
    const h = await harness();
    const before = h.transport.log.requests.length;
    const outcome = await h.dispatcher.submit(`/compact ${"界".repeat(1366)}`);
    assert.equal(outcome.kind, "transient");
    if (outcome.kind === "transient") assert.match(outcome.text, /4096 UTF-8 bytes/);
    assert.equal(h.transport.log.requests.length, before);
  });

  it("T16 rescans only through native reconciliation", async () => {
    const h = await harness();
    const operation = h.dispatcher.submit("/settings user rescan");
    const read = await nextRequest(h, "configuration/sourcesRead");
    h.transport.respond(read.id, { type: "source_settings", projection:boundedSettings({
      target: { kind: "user" }, provenance: {}, process_policy_impacts: {}, absent_resource_revision: "absent", resource_revisions: {}, user: { path: "/user", revision: "u" }, workspace: { path: "/workspace", revision: "w" },
      user_resource_root: "/ur", workspace_resource_root: "/wr", runtime_root: "/r", user_mcp: { path: "/um", revision: "um" }, workspace_mcp: { path: "/wm", revision: "wm" }, agents: [], repair_sequence: "0",
    }) });
    const reconcile = await nextRequest(h, "configuration/reconcile");
    h.transport.respond(reconcile.id, {type:'configuration_receipt',scope:({ scope: h.session.sessionId, sources: [{ kind: "user" }], version: "2", desired: { input_revision: "u", attempt: "1" }, units: { execution_policy: { status: "applied"} } })?.scope??'configuration',version:({ scope: h.session.sessionId, sources: [{ kind: "user" }], version: "2", desired: { input_revision: "u", attempt: "1" }, units: { execution_policy: { status: "applied"} } })?.version??'0'});
    const reread = await nextRequest(h, "configuration/sourcesRead", 1);
    h.transport.respond(reread.id, { type: "source_settings", projection:boundedSettings({ target: { kind: "user" }, provenance: {}, process_policy_impacts: {}, absent_resource_revision: "absent", resource_revisions: {}, user: { path: "/user", revision: "u" }, user_resource_root: "/ur", runtime_root: "/r", user_mcp: { path: "/um", revision: "um" }, agents: [], repair_sequence: "0" }) });
    assert.equal((await operation).kind, "inspect");
  });

  it("renders bounded /debug diagnostics without any credential", async () => {
    const h = await harness();
    const dispatcher = new CommandDispatcher({
      host: h.host,
      session: h.session,
      sessionSettings: SESSION_SETTINGS,
      diagnostics: () => ({
        connection: "external App Server at ws://127.0.0.1:8080",
        ownership: "an external owner runs the App Server; exiting only disconnects",
        sessionId: "ses_84097828-fc31-78c8-9292-10df48901a85",
        attachmentId: "att-1",
        conversationId: "conv_01900000-0000-7000-8000-000000000002",
        runtimeIncarnation: "9007199254740993",
        cursor: runtimeCursor(0),
        attachedSessions: 2,
        connectionState: "connected",
        childStatus: "not applicable (external App Server)",
        stderrTail: "rustx: warning: something bounded",
        stderrTruncatedBytes: 1_024,
        pendingRequests: 0,
        resyncCount: 2,
      }),
    });

    const outcome = await dispatcher.submit("/debug");
    assert.equal(outcome.kind, "inspect");
    if (outcome.kind !== "inspect") {
      return;
    }
    assert.match(outcome.body, /attachment: `att-1`/);
    // The identity domains are reported separately, because they are separate.
    assert.match(outcome.body, /runtime incarnation: `9007199254740993`/);
    assert.match(outcome.body, /attached sessions: 2/);
    assert.match(outcome.body, /process ownership: an external owner/);
    assert.match(outcome.body, /authoritative repairs \(resync\): 2/);
    assert.match(outcome.body, /1024 dropped/);
    assert.ok(!/sk-|api[_-]?key|secret/i.test(outcome.body));
  });

  it("treats attempt cancellation as acceptance", async () => {
    const h = await harness(snapshot({ attempt: attemptView() }));
    const before = structuredClone(h.session.state);
    const cancelling = h.dispatcher.submit("/cancel");
    const cancel = await nextRequest(h, "turn/interrupt");
    assert.deepEqual(paramsOf(cancel, "turn/interrupt").target, h.target);
    h.transport.respond(cancel.id, {
      type: "cancellation_accepted",
      attempt_id: "a1",
    });

    const outcome = await cancelling;
    assert.equal(outcome.kind, "transient");
    if (outcome.kind === "transient") {
      assert.match(outcome.text, /acceptance/);
      assert.match(outcome.text, /runtime owns the terminal settlement/);
    }
    assert.deepEqual(h.session.state, before, "the native terminal remains an observation");
    h.client.close();
  });

  it("removed /approve: a stale spelling is an unknown command off the wire", async () => {
    const h = await harness();
    const before = h.transport.log.requests.length;
    const outcome = await h.dispatcher.submit(
      "/approve conv_01900000-0000-7000-8000-000000000002::attempt-1-interaction-1 allow",
    );
    assert.equal(outcome.kind, "transient");
    if (outcome.kind === "transient") {
      assert.equal(outcome.level, "error");
      assert.match(outcome.text, /unknown command/);
    }
    assert.equal(h.transport.log.requests.length, before);
    assert.equal(h.transport.log.count("interaction/respond"), 0);
  });

  it("cancels one finite Job by its runtime identity", async () => {
    const h = await harness();
    const cancelling = h.dispatcher.submit("/job-cancel exec_05cd92d5-1932-7bdc-beaf-0d97db6118c5");
    const cancel = await nextRequest(h, "job/cancel");
    assert.equal(paramsOf(cancel, "job/cancel").job_id, "exec_05cd92d5-1932-7bdc-beaf-0d97db6118c5");
    const job = {handle: '1000', job_id:"exec_05cd92d5-1932-7bdc-beaf-0d97db6118c5",tool_id:"tool-background",tool_name:"bash",state:"cancelled" as const};
    h.transport.respond(cancel.id,{ type: "job_cancellation_accepted", job_id: job.job_id });
    const outcome = await cancelling;
    assert.equal(h.transport.log.count("job/status"), 0, "intent acknowledgement needs no ordinary read capacity");
    assert.equal(outcome.kind, "inspect");
  });

  it("T15 controls a Job by native execution identity while its original Tool identity is deferred", async () => {
    const h = await harness();
    const work = h.dispatcher.submit("/job-cancel exec_05cd92d5-1932-7bdc-beaf-0d97db6118c5");
    const cancel = await nextRequest(h, "job/cancel");
    const job = {handle: '1000', job_id:"exec_05cd92d5-1932-7bdc-beaf-0d97db6118c5",tool_id:null,tool_name:"bash",state:"cancelled" as const,deferred_fields:[["tool_id"]]};
    h.transport.respond(cancel.id,{ type: "job_cancellation_accepted", job_id: job.job_id });
    const accepted = await work;
    assert.equal(accepted.kind, "inspect");
    const reading = h.dispatcher.submit(`/job-status ${job.job_id}`);
    const status = await nextRequest(h,"job/status");
    h.transport.respond(status.id,domainReceipt("jobs."+job.job_id,[job]));
    const outcome = await reading;
    assert.equal(outcome.kind,"inspect");
    if (outcome.kind === "inspect") assert.match(outcome.body,/fields deferred: tool_id/);
    assert.equal(h.transport.log.count("conversation/checkpointValueRead"),0);
    assert.equal(h.transport.log.count("job/cancel"),1);
  });

  it("surfaces a typed protocol error as an error message", async () => {
    const h = await harness(snapshot({ attempt: attemptView() }));
    const before = structuredClone(h.session.state);
    const cancelling = h.dispatcher.submit("/cancel");
    const cancel = await nextRequest(h, "turn/interrupt");
    h.transport.respondError(cancel.id, {
      code: -32000,
      message: "no attempt is currently cancellable",
      data: { kind: "invalid_state" },
    });

    const outcome = await cancelling;
    assert.equal(outcome.kind, "transient");
    if (outcome.kind === "transient") {
      assert.equal(outcome.level, "error");
      assert.match(outcome.text, /no attempt is currently cancellable/);
    }
    assert.deepEqual(h.session.state, before, "the native terminal remains an observation");
    h.client.close();
  });

  it("reports an uncertain cancellation without claiming it failed", async () => {
    const h = await harness(snapshot({ attempt: attemptView() }));
    const before = structuredClone(h.session.state);
    const cancelling = h.dispatcher.submit("/cancel");
    await nextRequest(h, "turn/interrupt");
    // The response is lost. Cancellation may well have been accepted.
    h.transport.fail("input_eof", "the connection dropped");

    const outcome = await cancelling;
    assert.equal(outcome.kind, "transient");
    if (outcome.kind === "transient") {
      assert.equal(outcome.level, "error");
      assert.match(outcome.text, /whether the server accepted it is unknown/);
      assert.match(outcome.text, /check the authoritative state/);
    }
    assert.deepEqual(h.session.state, before, "response loss cannot fabricate terminal settlement");
    assert.equal(
      h.transport.log.count("turn/interrupt"),
      1,
      "the uncertain mutation was never resent",
    );
  });

  it("reports /quit as a quit intent rather than acting itself", async () => {
    const h = await harness();
    assert.deepEqual(await h.dispatcher.submit("/quit"), { kind: "quit" });
  });

  it("rejects an unknown command without reaching the wire", async () => {
    const h = await harness();
    const before = h.transport.log.requests.length;
    const outcome = await h.dispatcher.submit("/definitely-not-a-command");
    assert.equal(outcome.kind, "transient");
    if (outcome.kind === "transient") {
      assert.equal(outcome.level, "error");
    }
    assert.equal(h.transport.log.requests.length, before, "no request was issued");
  });
});

describe("CLI arguments", () => {
  const localArgv = [
    "--binary",
    "/usr/bin/rustx",
    "--runtime-root",
    "/private/state",
    "--workspace",
    process.cwd(),
    "--config",
    "/private/user/rustx.toml",
    "--model",
    "local/dev",
    "--name",
    "auth refactor",
  ];

  it("parses the complete local self-hosted argument set", () => {
    const parsed = parseArguments(localArgv);

    assert.equal(parsed.mode.kind, "local");
    if (parsed.mode.kind !== "local") throw new Error("local mode");
    assert.equal(parsed.mode.binary, "/usr/bin/rustx");
    // Process-level source bindings configure the App Server process.
    assert.deepEqual(parsed.mode.launch, {
      config: "/private/user/rustx.toml",
      runtimeRoot: "/private/state",
      sessionWorkspace: process.cwd(),
    });
    // Session settings are `thread/start` inputs, and stay separate.
    assert.deepEqual(parsed.sessionSettings, {
      cwd: process.cwd(),
      model: { model: "local/dev" },
    });
    assert.equal(parsed.sessionName, "auth refactor");
    assert.deepEqual(parsed.routing, {
      session: undefined,
      node: undefined,
      openSessionSelector: false,
    });
  });

  it("parses a minimal local launch without inventing defaults", () => {
    const parsed = parseArguments(["--binary", "/usr/bin/rustx"]);
    assert.equal(parsed.mode.kind, "local");
    if (parsed.mode.kind !== "local") throw new Error("local mode");
    assert.deepEqual(parsed.mode.launch, {
      config: undefined,
      runtimeRoot: undefined,
      sessionWorkspace: process.cwd(),
    });
    assert.equal(parsed.sessionSettings.model, null);
    assert.equal(parsed.sessionName, undefined);
  });

  it("launches the local Client for the same Session the TUI opens", () => {
    const options = ["--local-execution-workspace", "/work/project"];
    const parsed = parseArguments(["--binary", "rustx", ...options, "--session", "session-1"]);
    assert.equal(parsed.mode.kind, "local");
    if (parsed.mode.kind !== "local") throw new Error("local mode");
    assert.deepEqual(parsed.mode.launch.localExecution, { workspace: "/work/project", sessionId: "session-1" });
    assert.equal(parsed.sessionSettings.cwd, "/work/project");
    assert.equal(parsed.mode.launch.sessionWorkspace, undefined);
    const withWorkspace = parseArguments(["--binary", "rustx", ...options, "--session", "session-1", "--workspace", process.cwd()]);
    assert.equal(withWorkspace.mode.kind === "local" && withWorkspace.mode.launch.sessionWorkspace, process.cwd());
    assert.equal(parsed.routing.session, "session-1");
    assert.throws(() => parseArguments(["--binary", "rustx", ...options]), /requires --session/);
    assert.throws(() => parseArguments(["--connect", "wss://server.test", ...options]), /cannot be combined/);
  });

  it("defaults only local Session cwd from the controlled client cwd", () => {
    assert.equal(parseArguments(["--binary", "rustx"]).sessionSettings.cwd, process.cwd());
    assert.equal(parseArguments(["--binary", "rustx", "--workspace", "."]).sessionSettings.cwd, process.cwd());
  });

  it("requires an explicit absolute remote cwd without consulting client cwd", (t) => {
    t.mock.method(process, "cwd", () => { throw new Error("remote parsing must not read client cwd"); });
    const remote = ["--connect", "wss://server.test", "--token-file", "/client/token"];
    for (const suffix of [[], ["--workspace", "relative/project"], ["--workspace", ""]]) {
      assert.throws(() => parseArguments([...remote, ...suffix]), /remote Session cwd requires an explicit --workspace absolute path on the App Server host/);
    }
    assert.equal(parseArguments([...remote, "--workspace", "/server/work/../project"]).sessionSettings.cwd, "/server/work/../project");
  });

  it("parses an existing/remote App Server connection", () => {
    const parsed = parseArguments([
      "--connect",
      "ws://127.0.0.1:8080",
      "--token-file",
      "/private/user/socket-token",
      "--workspace",
      "/srv/project",
    ]);
    assert.equal(parsed.mode.kind, "remote");
    if (parsed.mode.kind !== "remote") throw new Error("remote mode");
    assert.equal(parsed.mode.endpoint, "ws://127.0.0.1:8080");
    assert.equal(parsed.mode.tokenFile, "/private/user/socket-token");
    // Session settings still apply: they are resolved by the server host.
    assert.equal(parsed.sessionSettings.cwd, "/srv/project");
  });

  it("requires exactly one mode", () => {
    assert.throws(() => parseArguments([]), ArgumentError);
    assert.throws(
      () =>
        parseArguments([
          "--binary",
          "/usr/bin/rustx",
          "--connect",
          "ws://127.0.0.1:8080",
        ]),
      /cannot be combined/,
    );
  });

  it("refuses process-level bindings against an external App Server", () => {
    // These configure a *process*. A remote App Server was launched by someone
    // else and already has its own; accepting them would be a flag that
    // pretends to configure a server it cannot reach.
    for (const flag of ["--config", "--runtime-root"]) {
      assert.throws(
        () =>
          parseArguments([
            "--connect",
            "ws://127.0.0.1:8080",
            "--token-file",
            "/t",
            flag,
            "/value",
          ]),
        /configures an App Server process/,
        flag,
      );
    }
  });

  it("requires a transport credential for WebSocket and refuses one for stdio", () => {
    assert.throws(
      () => parseArguments(["--connect", "ws://127.0.0.1:8080"]),
      /requires --token-file/,
    );
    assert.throws(
      () =>
        parseArguments(["--binary", "/usr/bin/rustx", "--token-file", "/t"]),
      /applies only to --connect/,
    );
  });

  it("rejects the removed delivery-access credential flag", () => {
    assert.throws(()=>parseArguments(["--connect","ws://127.0.0.1:8080","--token-file","/t","--delivery-access-token-file","/d"]),/unknown argument/);
  });

  it("rejects an endpoint that is not a WebSocket URL", () => {
    for (const endpoint of ["http://127.0.0.1:8080", "127.0.0.1:8080", "stdio"]) {
      assert.throws(
        () => parseArguments(["--connect", endpoint, "--token-file", "/t"]),
        /ws:\/\/ or wss:\/\/ endpoint/,
        endpoint,
      );
    }
    assert.equal(
      parseArguments(["--connect", "wss://example.test", "--token-file", "/t", "--workspace", "/srv/project"])
        .mode.kind,
      "remote",
    );
  });

  it("routes to one Session, or opens the picker, but never both", () => {
    const explicit = parseArguments([
      "--binary",
      "/usr/bin/rustx",
      "--session",
      "ses_eb278475-f606-7143-97df-8cb657e1c7ee",
      "--node",
      "node_c346d387-9a21-70f0-ae5c-7422521183b3",
    ]);
    assert.deepEqual(explicit.routing, {
      session: "ses_eb278475-f606-7143-97df-8cb657e1c7ee",
      node: "node_c346d387-9a21-70f0-ae5c-7422521183b3",
      openSessionSelector: false,
    });
    const picker = parseArguments(["--binary", "/usr/bin/rustx", "--resume"]);
    assert.equal(picker.routing.openSessionSelector, true);
    assert.equal(picker.routing.session, undefined);

    assert.throws(
      () =>
        parseArguments([
          "--binary",
          "/usr/bin/rustx",
          "--session",
          "s",
          "--resume",
        ]),
      /cannot be combined/,
    );
    assert.throws(
      () => parseArguments(["--binary", "/usr/bin/rustx", "--node", "node_c346d387-9a21-70f0-ae5c-7422521183b3"]),
      /--node requires --session/,
    );
  });

  it("removes the obsolete global-active and inspection flags", () => {
    // There is no global active Session to continue, and conversation
    // inspection was a Runtime Client process capability with no App Server
    // method behind it. Both are unknown arguments rather than aliases.
    for (const flag of ["--continue", "--inspect-conversation", "--cwd", "--trust"]) {
      assert.throws(
        () => parseArguments(["--binary", "/usr/bin/rustx", flag, "x"]),
        /unknown argument/,
        flag,
      );
    }
  });

  it("fails explicitly on malformed arguments", () => {
    assert.throws(
      () => parseArguments(["--binary"]),
      /--binary requires a value/,
    );
    assert.throws(
      () => parseArguments(["--binary", "a", "--binary", "b"]),
      /supplied more than once/,
    );
    assert.throws(
      () => parseArguments(["--binary", "a", "--resume", "--resume"]),
      /supplied more than once/,
    );
    assert.throws(() => parseArguments(["nonsense"]), /unknown argument/);
  });

  it("documents both modes in its usage text", () => {
    assert.match(USAGE, /local self-hosted/);
    assert.match(USAGE, /existing \/ remote App Server/);
    assert.match(USAGE, /--connect/);
    assert.match(USAGE, /--token-file/);
  });
});

it("manual runtime unload is not a product command", async () => {
  const h = await harness();
  const result = await h.dispatcher.submit("/unload background");
  assert.equal(result.kind, "transient");
  assert.equal(h.transport.log.count("session/delete"), 0);
  assert.equal(h.transport.log.count("session/unload"), 0);
});

it("a replacement attachment does not inherit an old Agent-message submission fence", async t => {
  const h = await harness(); t.after(() => h.client.close());
  const old = h.dispatcher.submit('/send-message agent-child old guidance');
  const first = await nextRequest(h, 'agent/sendMessage', 0);
  const detaching = h.host.detach(h.session.sessionId);
  const detach = await nextRequest(h, 'session/detach', 0);
  h.transport.respond(detach.id, { type: 'detached' });
  await detaching;
  const attaching = h.host.attach(h.session.sessionId);
  const attach = await nextRequest(h, 'thread/resume', 1);
  const replacementTarget = { ...h.target, attachment_id: 'replacement' };
  h.transport.respond(attach.id, {type:'attached', target: replacementTarget, configuration_revision:'0', attachment_kind:'writable', observation_source:'live'});
  const replacementCut = await nextRequest(h,'session/checkpoint');
  h.transport.respond(replacementCut.id,{type:'checkpoint',checkpoint:checkpoint(snapshot())});
  const registration = await nextRequest(h,'session/subscribe');
  h.transport.respond(registration.id,{type:'subscribed',target:replacementTarget,registration_id:'replacement-registration',after_cursor:'0'});
  const application = await nextRequest(h,'session/configuration');
  h.transport.respond(application.id,{type:'session_configuration',projection:null});
  const replacement = await attaching;
  h.dispatcher.setSession(replacement);
  const next = h.dispatcher.submit('/send-message agent-child new guidance');
  const second = await nextRequest(h, 'agent/sendMessage', 1);
  assert.deepEqual(paramsOf(second, "agent/sendMessage").target, replacementTarget);
  h.transport.respond(first.id, { type: 'agent_message', agent_id: 'agent-child', activation_id: 'old', resumed: false });
  await old;
  await h.dispatcher.submit('/send-message agent-child new guidance');
  assert.equal(h.transport.log.count('agent/sendMessage'), 2, 'old completion cannot release the replacement fence');
  h.transport.respond(second.id, { type: 'agent_message', agent_id: 'agent-child', activation_id: 'new', resumed: false });
  await next;
});

it('T11/T15 Agent inspection follows a bounded native page cut and opens an off-head id without mutating Applied state', async()=>{
  const h=await harness();
  const first=h.dispatcher.submit('/agents');const list=await nextRequest(h,'agent/list');
  const older= (await import('./support/fixtures.ts')).subagent('older','native-source','inactive',{agent_id:'off-head'});
  h.transport.respond(list.id,domainReceipt('agents',[older],{total:33,next:32}));
  const firstView=await first;assert.equal(firstView.kind,'inspect');if(firstView.kind!=='inspect')return;
  assert.match(firstView.body,/\/agents 32/);assert.match(firstView.body,/off-head/);
  const next=h.dispatcher.submit('/agents 32');const page=await nextRequest(h,'conversation/checkpointPage');
  const params=paramsOf(page,'conversation/checkpointPage');assert.equal(params.domain,'agents');assert.equal(params.offset,32);assert.equal(params.limit,32);assert.deepEqual(params.cut,checkpoint(snapshot()).read_cut);
  const last=domainReceipt('agents',[older],{total:33});last.page.items[0]!.offset='32';
  h.transport.respond(page.id,{type:'checkpoint_page',page:last.page});const lastView=await next;assert.equal(lastView.kind,'inspect');
  assert.deepEqual(await h.dispatcher.submit('/agent-read off-head'),{kind:'inspect_agent',agentId:'off-head'});
  assert.equal(h.session.state.agents.length,0);assert.equal(h.session.state.cursor,'0');h.client.close();
});

it('T08/T15 observation inspection reads one finite native page and selected original byte range without Applied movement',async()=>{
 const h=await harness();const showing=h.dispatcher.submit('/observation workflows');const read=await nextRequest(h,'conversation/checkpointPage');
 const page=domainReceipt('workflows',[null],{total:34,next:32}).page;page.items[0]!.deferred=true;page.items[0]!.offset='19';page.items[0]!.identity='native-workflow-row';
 h.transport.respond(read.id,{type:'checkpoint_page',page});const view=await showing;assert.equal(view.kind,'inspect');if(view.kind!=='inspect')return;assert.match(view.body,/deferred content/);assert.match(view.body,/\/observation workflows 32/);
 const reading=h.dispatcher.submit('/observation-value 19 0 ["native_field"]');const range=await nextRequest(h,'conversation/checkpointValueRead');
 assert.deepEqual(paramsOf(range,'conversation/checkpointValueRead'),{target:h.target,agent_id:null,cut:page.read_cut,domain:'workflows',item_offset:19,path:['native_field'],offset:0,max_bytes:65536});
 const bytes=Buffer.from('{"opaque":9007199254740993}');h.transport.respond(range.id,{type:'checkpoint_value_chunk',chunk:{representation:'canonical_json_v1',cut:page.read_cut,domain:'workflows',item_offset:19,path:['native_field'],offset:0,bytes_base64:bytes.toString('base64'),next_offset:null,readable_end:bytes.length}});
 const result=await reading;assert.equal(result.kind,'inspect');if(result.kind==='inspect')assert.match(result.body,/9007199254740993/);
 assert.equal(h.session.state.cursor,'0');assert.equal(h.session.state.workflows?.runs.length,0);h.client.close();
});
