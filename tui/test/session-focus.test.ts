import {sessionView} from './support/fixtures.ts';
import { followAttachment, resolveThreadMetadata } from './support/app-server-peer.ts';
import { checkpoint } from "./support/fixtures.ts";
import { fixtures as uploadFixtures } from "../../protocol/app-server/test-support/fixtures.ts";
const uploadPolicy = uploadFixtures.find(row => "result" in row && row.result?.type === "initialized")!;
const nativeUploadPolicy = "result" in uploadPolicy && uploadPolicy.result?.type === "initialized" ? uploadPolicy.result.capabilities.upload_policy : (() => { throw new Error("missing policy") })();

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
    node_id: "node_35971be6-e9bb-724a-8955-82fe0e42e048", session_id: session,
    conversation_id: `conv_01900000-0000-7000-8000-${String(index).padStart(12, "0")}`,
    runtime_incarnation: String(index),
    attachment_id: `attach-${index}`,
  };
}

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

async function attach(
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

describe("explicit SDK attachments on one connection", () => {
  it("holds both explicitly requested Sessions", async () => {
    const connected = await host();
    const a = await attach(connected, "ses_fa57a52d-bf08-7902-9852-9730a3e99db6", 1, { running: true });
    const b = await attach(connected, "ses_e8de016f-bd70-782f-ad23-25e81df82550", 2);

    assert.equal(connected.host.attached.length, 2);
    assert.equal(connected.host.attachment("ses_fa57a52d-bf08-7902-9852-9730a3e99db6"), a);
    assert.equal(connected.host.attachment("ses_e8de016f-bd70-782f-ad23-25e81df82550"), b);

    assert.equal(a.state.attempt?.phase.type, "running");
    assert.equal(a.released, false);
    assert.equal(a.serverClosed, false);
  });

  it("sends no cancellation, unload, detach or shutdown when adding another observer", async () => {
    const connected = await host();
    await attach(connected, "ses_fa57a52d-bf08-7902-9852-9730a3e99db6", 1, { running: true });
    await attach(connected, "ses_e8de016f-bd70-782f-ad23-25e81df82550", 2);

    const methods = connected.transport.log.requests.map((m) => m.method);
    for (const forbidden of [
      "turn/interrupt",
      "session/switchNode",
      "session/detach",
    ] as const) {
      assert.ok(
        !methods.includes(forbidden),
        `a second SDK attachment must never send ${forbidden}`,
      );
    }
    assert.equal(connected.transport.log.count("thread/resume"), 2);
    assert.equal(connected.transport.log.count("session/subscribe"), 2);
  });

  it("delivers events to each attached Session", async () => {
    const connected = await host();
    const a = await attach(connected, "ses_fa57a52d-bf08-7902-9852-9730a3e99db6", 1, { running: true });
    const b = await attach(connected, "ses_e8de016f-bd70-782f-ad23-25e81df82550", 2);
    const stopA = connected.host.client.onNotification((m) => a.applyNotification(m));
    const stopB = connected.host.client.onNotification((m) => b.applyNotification(m));

    connected.transport.emit(a.target,checkpoint(snapshot({conversation_id:a.target.conversation_id,shutting_down:true}),'2'));
    await tick();

    assert.equal(a.state.runtimeShutdown, true);
    assert.equal(b.state.runtimeShutdown, false);
    stopA();
    stopB();
  });

  it("shares the existing attachment for another caller", async () => {
    const connected = await host();
    const a = await attach(connected, "ses_fa57a52d-bf08-7902-9852-9730a3e99db6", 1, { running: true });
    await attach(connected, "ses_e8de016f-bd70-782f-ad23-25e81df82550", 2);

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
    const a = await attach(connected, "ses_fa57a52d-bf08-7902-9852-9730a3e99db6", 1, { running: true });
    await attach(connected, "ses_e8de016f-bd70-782f-ad23-25e81df82550", 2);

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
    const a = await attach(connected, "ses_fa57a52d-bf08-7902-9852-9730a3e99db6", 1, { running: true });
    const stop = connected.host.client.onNotification((m) => a.applyNotification(m));

    connected.transport.notify({
      jsonrpc: "2.0",
      method: "session/closed",
      params: { target: a.target },
    });
    await tick();

    assert.equal(connected.host.attachment("ses_fa57a52d-bf08-7902-9852-9730a3e99db6"), undefined);
    assert.equal(a.state.attempt?.phase.type, "running");
    stop();
  });
});

describe("Session display lifetime", () => {
  it("detach sends exactly one detach and forgets the route", async () => {
    const connected = await host();
    await attach(connected, "ses_fa57a52d-bf08-7902-9852-9730a3e99db6", 1);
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
    await attach(connected, "ses_fa57a52d-bf08-7902-9852-9730a3e99db6", 1, { running: true });

    const exit = await connected.host.shutdown();

    assert.equal(exit, undefined, "there is no child process to wait for");
    assert.ok(connected.host.client.closed, "only this client's socket ended");
    const methods = connected.transport.log.requests.map((m) => m.method);
    assert.ok(!methods.includes("session/switchNode"));
    assert.ok(!methods.includes("turn/interrupt"));
    assert.ok(!methods.includes("session/detach"));
  });

  it("describes ownership from who spawned the process, not from the endpoint", async () => {
    const connected = await host();
    assert.equal(connected.host.ownership, "external");
    assert.match(connected.host.describe(), /external App Server/);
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

it("fifty successive visits keep one display and one pair of Session listeners", async () => {
  const connected = await host();
  const { client } = connected.host;
  const stopClose = client.onClose.bind(client);
  const stopChange = client.callbacks.onChange.bind(client.callbacks);
  let close = 0, change = 0;
  client.onClose = listener => {
    close++;
    const stop = stopClose(listener);
    return () => { close--; stop(); };
  };
  client.callbacks.onChange = listener => {
    change++;
    const stop = stopChange(listener);
    return () => { change--; return stop(); };
  };
  let displayed: AppServerSession | undefined;
  for (let i = 1; i <= 50; i++) {
    const next = await attach(connected, `ses_01900000-0000-7000-8000-${String(i).padStart(12, '0')}`, i, { running: true });
    if (displayed) {
      const release = connected.host.detach(displayed.sessionId, displayed);
      const request = await connected.transport.nextPending('session/detach');
      assert.deepEqual(paramsOf(request, 'session/detach').target, displayed.target);
      connected.transport.respond(request.id, { type: 'detached' });
      await release;
      assert.equal(displayed.released, true);
    }
    displayed = next;
    assert.deepEqual([close, change, connected.host.attached.length], [1, 1, 1]);
  }
  assert.equal(connected.transport.log.count('turn/interrupt'), 0);
  assert.equal(connected.transport.log.count('thread/resume'), 50);
  assert.equal(connected.transport.log.count('session/detach'), 49);
  await client.close();
  assert.deepEqual([close, change, connected.host.attached.length], [0, 0, 0]);
});

it("refocus joins a single new observer after a rejected detach and ignores the old owner's release", async () => {
  const connected = await host();
  const { transport } = connected;
  const first = await attach(connected, 'ses_fa57a52d-bf08-7902-9852-9730a3e99db6', 1);
  const id = first.sessionId;
  const leaving = connected.host.detach(id, first);
  const attempt = await transport.nextPending('session/detach');
  const returning = attach(connected, id, 2);
  const joining = connected.host.attach(id);
  transport.respondError(attempt.id, { code: -32000, message: 'busy', data: { kind: 'invalid_state' } });
  const status = await transport.nextPending('session/attachmentStatus');
  transport.respond(status.id, { type: 'attachment_status', target: first.target });
  const retry = await transport.nextPending('session/detach');
  assert.deepEqual(retry.params, attempt.params);
  assert.equal(transport.log.count('thread/resume'), 1);
  transport.respond(retry.id, { type: 'detached' });
  await leaving;
  const next = await returning;
  assert.equal(await joining, next);
  await connected.host.detach(id, first);
  assert.equal(connected.host.attachment(id), next);
  assert.equal(next.controlReady, true);
  assert.equal(transport.log.count('thread/resume'), 2);
  assert.equal(transport.log.count('session/detach'), 2);
  await connected.host.shutdown();
});

it('a changed claim ends detach without targeting the new owner', async () => {
  const connected = await host();
  const { transport } = connected;
  const old = await attach(connected, 'ses_fa57a52d-bf08-7902-9852-9730a3e99db6', 1);
  const release = connected.host.detach(old.sessionId, old);
  const attempt = await transport.nextPending('session/detach');
  transport.respondError(attempt.id, { code: -32000, message: 'lost', data: { kind: 'outcome_unknown' } });
  const status = await transport.nextPending('session/attachmentStatus');
  transport.respond(status.id, { type: 'attachment_status', target: { ...old.target, attachment_id: 'replacement' } });
  await release;
  assert.equal(transport.log.count('session/detach'), 1);
  assert.equal(connected.host.attached.length, 0);
  await connected.host.shutdown();
});

it("drains delayed releases when both control slots are busy", async () => {
  const connected = await host();
  const { transport } = connected;
  const visits: AppServerSession[] = [];
  const releases: Promise<void>[] = [];
  for (let i = 1; i <= 4; i++) {
    const next = await attach(connected, `ses_01900000-0000-7000-8000-${String(i).padStart(12, '0')}`, i);
    const old = visits.at(-1);
    if (old) releases.push(connected.host.detach(old.sessionId, old));
    visits.push(next);
  }
  await tick();
  assert.equal(transport.log.count('session/detach'), 2);
  assert.equal(transport.log.count('session/attachmentStatus'), 0);
  for (const old of visits.slice(0, 3)) {
    const request = await transport.nextPending('session/detach');
    assert.deepEqual(paramsOf(request, 'session/detach').target, old.target);
    transport.respond(request.id, { type: 'detached' });
  }
  await Promise.all(releases);
  assert.deepEqual(connected.host.attached, visits.slice(-1));
  assert.equal(transport.log.count('session/detach'), 3);
  await connected.host.shutdown();
});
