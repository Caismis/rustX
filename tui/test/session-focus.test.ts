import {sessionView} from './support/fixtures.ts';
import { followAttachment, resolveThreadMetadata } from './support/app-server-peer.ts';
import { checkpoint } from "./support/fixtures.ts";
import { fixtures as uploadFixtures } from "../../protocol/app-server/test-support/fixtures.ts";
const uploadPolicy = uploadFixtures.find(row => "result" in row && row.result?.type === "initialized")!;
const nativeUploadPolicy = "result" in uploadPolicy && uploadPolicy.result?.type === "initialized" ? uploadPolicy.result.capabilities.upload_policy : (() => { throw new Error("missing policy") })();
/**
 * Switching the visible Session is focus, and only focus.
 *
 * ```text
 * Session A starts long-running work
 *         |
 * TUI changes focus to Session B          <- no process replacement
 *         |                                  no cancellation
 * Session B is usable                       no unload, no detach of A
 *         |
 * Session A keeps executing in the same App Server process
 *         |
 * TUI switches back to A
 *         |
 * an authoritative snapshot repairs the visible projection
 * ```
 *
 * This is the invariant #290 exists for, so it is proved deterministically: the
 * assertions are over the exact request log, not over timing. Nothing sleeps.
 */

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
  APP_SERVER_PROTOCOL_VERSION,
  AppServerClient,
} from "../src/app-server/client.ts";
import type { AppServerChild, ChildExit } from "../src/app-server/child-process.ts";
import { AppServerHost } from "../src/app-server/host.ts";
import type { AppServerSession } from "../src/app-server/session.ts";
import type { AttachmentTarget } from "../src/protocol/app-server.ts";
import { FakeTransport, paramsOf, tick } from "./support/app-server-peer.ts";
import { attemptView, runtimeCursor, snapshot } from "./support/fixtures.ts";

const CAPABILITIES = {
  upload_policy: nativeUploadPolicy, multi_session: true,
  shared_writable_clients: true,
  headless_interactions: true, delivery_access: false,
  experimental_methods: [],
};

function targetFor(session: string, index: number): AttachmentTarget {
  return {
    session_id: session,
    conversation_id: `conv_01900000-0000-7000-8000-${String(index).padStart(12, "0")}`,
    runtime_incarnation: String(index),
    attachment_id: `attach-${index}`,
  };
}

/** A connected external host over a scripted transport. */
async function host(): Promise<{ transport: FakeTransport; host: AppServerHost }> {
  const transport = new FakeTransport();
  const pending = AppServerClient.initialize({ transport });
  const [request] = await transport.log.awaitMethod("initialize");
  transport.respond(request!.id, {
    type: "initialized", authority_id: 'fixture-app-server-authority',
    protocol_version: APP_SERVER_PROTOCOL_VERSION,
    capabilities: CAPABILITIES,
  });
  const client = await pending;
  return { transport, host: new AppServerHost({ client, ownership: "external" }) };
}

/** Drives one `host.attach` to completion against the scripted transport. */
async function focus(
  connected: { transport: FakeTransport; host: AppServerHost },
  sessionId: string,
  index: number,
  options: { running?: boolean; cursor?: number } = {},
): Promise<AppServerSession> {
  const { transport } = connected;
  const attaches = transport.log.count("thread/resume") + 1;
  const pending = connected.host.attach(sessionId);
  await resolveThreadMetadata(transport,sessionView({id:sessionId,active_conversation_id:targetFor(sessionId,index).conversation_id}));
  const attach = (await transport.log.awaitMethod("thread/resume", attaches)).at(-1)!;
  transport.respond(attach.id, {type:'attached', target: targetFor(sessionId, index), configuration_revision:'0', attachment_kind:'writable', observation_source:'live'});
  await followAttachment(transport,targetFor(sessionId,index),snapshot(options.running===true?{attempt:attemptView({phase:{type:'running'}})}:{}),runtimeCursor(options.cursor??1));
  return pending;
}

describe("multi-Session focus on one connection", () => {
  it("keeps Session A attached and running while Session B is visible", async () => {
    const connected = await host();
    const a = await focus(connected, "ses_fa57a52d-bf08-7902-9852-9730a3e99db6", 1, { running: true });
    const b = await focus(connected, "ses_e8de016f-bd70-782f-ad23-25e81df82550", 2);

    // Both attachments exist at once. One App Server, two live Sessions.
    assert.equal(connected.host.attached.length, 2);
    assert.equal(connected.host.attachment("ses_fa57a52d-bf08-7902-9852-9730a3e99db6"), a);
    assert.equal(connected.host.attachment("ses_e8de016f-bd70-782f-ad23-25e81df82550"), b);

    // Session A is still the runtime's business, and it is still running.
    assert.equal(a.state.attempt?.phase.type, "running");
    assert.equal(a.released, false);
    assert.equal(a.serverClosed, false);
  });

  it("sends no cancellation, unload, detach or shutdown when focus changes", async () => {
    const connected = await host();
    await focus(connected, "ses_fa57a52d-bf08-7902-9852-9730a3e99db6", 1, { running: true });
    await focus(connected, "ses_e8de016f-bd70-782f-ad23-25e81df82550", 2);

    const methods = connected.transport.log.requests.map((m) => m.method);
    for (const forbidden of [
      "turn/interrupt",
      "session/switchNode",
      "session/detach",
    ] as const) {
      assert.ok(
        !methods.includes(forbidden),
        `focus change must never send ${forbidden}`,
      );
    }
    // Each of the two attachments independently captures a checkpoint and
    // subscribes after that same cut.
    assert.equal(connected.transport.log.count("thread/resume"), 2);
    assert.equal(connected.transport.log.count("session/subscribe"), 2);
  });

  it("keeps Session A's events flowing while Session B holds the screen", async () => {
    const connected = await host();
    const a = await focus(connected, "ses_fa57a52d-bf08-7902-9852-9730a3e99db6", 1, { running: true });
    const b = await focus(connected, "ses_e8de016f-bd70-782f-ad23-25e81df82550", 2);
    const stopA = connected.host.client.onNotification((m) => a.applyNotification(m));
    const stopB = connected.host.client.onNotification((m) => b.applyNotification(m));

    // A publishes while it is off screen. The projection of the Session that
    // is not visible is still maintained, because it is still attached.
    connected.transport.emit(a.target, runtimeCursor(2), {
      type: "runtime_shutdown",
    });
    await tick();

    assert.equal(a.state.runtimeShutdown, true);
    assert.equal(b.state.runtimeShutdown, false);
    stopA();
    stopB();
  });

  it("reuses the existing attachment when focus returns to a Session", async () => {
    const connected = await host();
    const a = await focus(connected, "ses_fa57a52d-bf08-7902-9852-9730a3e99db6", 1, { running: true });
    await focus(connected, "ses_e8de016f-bd70-782f-ad23-25e81df82550", 2);

    const returned = await connected.host.attach("ses_fa57a52d-bf08-7902-9852-9730a3e99db6");

    assert.equal(returned, a, "the same attachment, not a second one");
    assert.equal(
      connected.transport.log.count("thread/resume"),
      2,
      "returning to a Session does not re-attach it",
    );
  });

  it("repairs the returning projection from authoritative state", async () => {
    const connected = await host();
    const a = await focus(connected, "ses_fa57a52d-bf08-7902-9852-9730a3e99db6", 1, { running: true });
    await focus(connected, "ses_e8de016f-bd70-782f-ad23-25e81df82550", 2);

    // While A was off screen the server moved on. The client does not
    // reconstruct that from what it last believed; it asks.
    const repair = a.resync();
    const snapshotRequest = (
      await connected.transport.log.awaitMethod("session/checkpoint",3)
    ).at(-1)!;
    connected.transport.respond(snapshotRequest.id, {type:'checkpoint', checkpoint:checkpoint(snapshot({
        conversation_id: a.target.conversation_id,
        attempt: attemptView({
          phase: {
            type: "settled",
            outcome: { type: "completed", finish_reason: { type: "stop" } },
          },
        }),
      }),runtimeCursor(77))});
    const resubscribe = (
      await connected.transport.log.awaitMethod("session/subscribe",3)
    ).at(-1)!;
    connected.transport.respond(resubscribe.id, {
      type: "subscribed",
      after_cursor: runtimeCursor(77),
    });
    await repair;

    assert.equal(a.state.cursor, "77");
    assert.equal(a.state.attempt?.phase.type, "settled");
    assert.equal(a.resyncCount, 1);
  });

  it("drops the route when the server retires an attachment, without inventing an outcome", async () => {
    const connected = await host();
    const a = await focus(connected, "ses_fa57a52d-bf08-7902-9852-9730a3e99db6", 1, { running: true });
    const stop = connected.host.client.onNotification((m) => a.applyNotification(m));

    connected.transport.notify({
      jsonrpc: "2.0",
      method: "session/closed",
      params: { target: a.target },
    });
    await tick();

    assert.equal(connected.host.attachment("ses_fa57a52d-bf08-7902-9852-9730a3e99db6"), undefined);
    // The runtime was unloaded. The attempt it was running is not thereby
    // settled, and this client never says it was.
    assert.equal(a.state.attempt?.phase.type, "running");
    stop();
  });
});

describe("explicit release is a different operation from focus", () => {
  it("detach sends exactly one detach and forgets the route", async () => {
    const connected = await host();
    await focus(connected, "ses_fa57a52d-bf08-7902-9852-9730a3e99db6", 1);
    const pending = connected.host.detach("ses_fa57a52d-bf08-7902-9852-9730a3e99db6");
    const detach = (await connected.transport.log.awaitMethod("session/detach")).at(-1)!;
    connected.transport.respond(detach.id, { type: "detached" });
    await pending;

    assert.equal(connected.transport.log.count("session/detach"), 1);
    assert.equal(connected.host.attachment("ses_fa57a52d-bf08-7902-9852-9730a3e99db6"), undefined);
    const methods = connected.transport.log.requests.map((m) => m.method);
    assert.ok(!methods.includes("turn/interrupt"));
    assert.ok(!methods.includes("session/switchNode"));
  });


});

describe("process ownership", () => {
  it("an external host disconnects on exit and stops nothing", async () => {
    const connected = await host();
    await focus(connected, "ses_fa57a52d-bf08-7902-9852-9730a3e99db6", 1, { running: true });

    const exit = await connected.host.shutdown();

    assert.equal(exit, undefined, "there is no child process to wait for");
    assert.ok(connected.host.client.closed, "only this client's socket ended");
    // Exiting a remote TUI must not ask the server to stop anything.
    const methods = connected.transport.log.requests.map((m) => m.method);
    assert.ok(!methods.includes("session/switchNode"));
    assert.ok(!methods.includes("turn/interrupt"));
    assert.ok(!methods.includes("session/detach"));
  });

  it("describes ownership from who spawned the process, not from the endpoint", async () => {
    const connected = await host();
    assert.equal(connected.host.ownership, "external");
    assert.match(connected.host.describe(), /external App Server/);
    // Ownership is structural: an external host has no child to report on.
    assert.equal(connected.host.childExit, undefined);
    assert.deepEqual(connected.host.stderrTail(), {
      text: "",
      truncatedBytes: 0,
    });
  });

  it("refuses a composition that claims ownership without a process", () => {
    assert.throws(
      () =>
        new AppServerHost({
          client: undefined as never,
          ownership: "owned_child",
        }),
      /owned App Server host has a child process/,
    );
  });
});


it("concurrent owned-host shutdown callers await the same child settlement", async () => {
  const connected = await host();
  const calls: string[] = [];
  let reap!: (exit: ChildExit) => void;
  const reaped = new Promise<ChildExit>(resolve => { reap = resolve; });
  const child = {
    requestShutdown: () => calls.push("signal"),
    closeStdin: () => calls.push("eof"),
    wait: () => reaped,
  } as unknown as AppServerChild;
  const owned = new AppServerHost({ client: connected.host.client, ownership: "owned_child", child });
  const first = owned.shutdown();
  assert.equal(owned.shutdown(), first);
  await Promise.resolve();
  assert.deepEqual(calls, ["signal", "eof"]);
  assert.ok(!connected.host.client.closed);
  reap({ code: 0, signal: null });
  assert.deepEqual(await first, { code: 0, signal: null });
  assert.ok(connected.host.client.closed);
  assert.equal(owned.shutdown(), first);
});
