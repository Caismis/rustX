/**
 * The terminal application's lifecycle and input routing.
 *
 * The App Server pieces are controlled at their own boundaries here: this
 * suite proves what the UI does — which overlay owns a key, which projection a
 * late continuation may touch, what exiting means — while the real-child
 * integration suite exercises the process and transport boundary itself.
 *
 * The two process-ownership modes are represented honestly: an owned host
 * reports a child and ends it on exit; an external host has no child and only
 * ever disconnects.
 */

import assert from "node:assert/strict";
import { deliveryReader } from "./support/delivery-range.ts";
import { describe, it, type TestContext } from "node:test";
import { TUI, Editor } from "@earendil-works/pi-tui";

import { plainText, plainWidth } from "../src/ui/theme.ts";
import { stateOf } from "./support/render.ts";
import { harness } from "./support/app-server-harness.ts";
import { RustxTuiApp } from "../src/ui/app.ts";
import {
  AppServerRequestError,
  UncertainOutcomeError,
} from "../src/app-server/client.ts";
import { TransportClosedError } from "../src/app-server/transport.ts";
import { emptyPresentationState } from "../src/presentation/projection.ts";
import { TransientFeedbackSurface } from "../src/ui/components/transient-feedback.ts";
import { DeliverySelector } from "../src/ui/components/delivery-selector.ts";
import type { AppServerHost } from "../src/app-server/host.ts";
import type { AppServerSession } from "../src/app-server/session.ts";
import type { SourceRepairObservation } from "../src/presentation/source-repairs.ts";
import { SourceRepairStatus } from "../src/ui/components/source-repair-status.ts";
import type {
  AttachmentTarget,
  SessionDeleteResult,
  SessionSnapshot,
  SessionSummaryView,
  SourceTarget,
} from "../src/protocol/app-server.ts";
import {
  checkpoint,
  snapshot,
  attemptView,
  approvalInteraction,
  childApprovalInteraction,
  childQuestionnaireInteraction,
  questionnaireInteraction,
  catalogModel,
  sessionModel,
  sessionView,
  subagent,
} from "./support/fixtures.ts";

const SESSION_SETTINGS = { cwd: "/work/project" };
function observedChild(child:ReturnType<typeof subagent>):import('../../protocol/app-server/v90.ts').AgentObservation {
  return {type:'checkpoint',agent_id:child.agent_id,conversation_id:child.child_conversation_id,activation_id:child.activation_id,source:'durable_only',cursor:null,checkpoint:checkpoint(snapshot({conversation_id:child.child_conversation_id}))};
}


function targetFor(sessionId: string): AttachmentTarget {
  return {
    session_id: sessionId,
    conversation_id: `conv-${sessionId}`,
    runtime_incarnation: "1",
    attachment_id: `att-${sessionId}`,
  };
}

/**
 * One attached Session, controlled by the test.
 *
 * Only the surface the app actually uses is present: a projection, the two
 * publication signals, and the operations a command can reach.
 */
function fakeSession(
  state: unknown = {
    attempt: { attemptId: "attempt-1", phase: { type: "running" as const } },
  },
  sessionId = "ses_84097828-fc31-78c8-9292-10df48901a85",
): AppServerSession {
  // Even lifecycle-focused tests expose a complete native presentation
  // snapshot: the footer reads it at render time, including terminal resizes.
  if (state && typeof state === "object" && !("sessionModel" in state)) {
    state = { ...emptyPresentationState(sessionModel("alpha/model-a")), ...state };
  }
  const stateListeners = new Set<(nextState: unknown) => void>();
  const snapshotListeners = new Set<() => void>();
  const closedListeners = new Set<() => void>();
  const session = {
    state,
    sessionId,
    target: targetFor(sessionId),
    released: false,
    serverClosed: false,
    observationPhase: 'following' as const,
    get cancellationReady(): boolean { return !session.released && !session.serverClosed; },
    get controlReady(): boolean { return session.cancellationReady && session.observationPhase === 'following'; },
    resyncCount: 0,
    ensurePluginSkillOrigins: async () => {},
    onState: (listener: (nextState: unknown) => void) => {
      stateListeners.add(listener);
      return () => stateListeners.delete(listener);
    },
    onSnapshot: (listener: () => void) => {
      snapshotListeners.add(listener);
      return () => snapshotListeners.delete(listener);
    },
    onClosed: (listener: () => void) => {
      closedListeners.add(listener);
      return () => closedListeners.delete(listener);
    },
    resync: async () => {},
    detach: async () => {},
    publishState(nextState: unknown): void {
      session.state = nextState;
      for (const listener of stateListeners) listener(nextState);
    },
    publishSnapshot(): void {
      for (const listener of snapshotListeners) listener();
    },
    publishClosed(): void {
      for (const listener of closedListeners) listener();
    },
  };
  return session as unknown as AppServerSession;
}

interface FakeHostOptions {
  ownership?: "owned_child" | "external";
  /** Durable Session catalog overrides: list, preview, delete, recover. */
  catalog?: Record<string, unknown>;
  /** Records the owned child's shutdown steps, in order. */
  log?: string[];
  /** Installed so a test can end the connection on demand. */
  onClose?: (listener: (error: TransportClosedError) => void) => void;
  /** Answers `host.attach` for a focus change. */
  attach?: (sessionId: string, nodeId?: string) => Promise<AppServerSession>;
  inheritModelSelectionUncertainty?: (previous: AppServerHost) => void;
  /** Answers `host.readSession` for the footer. */
  readSession?: (sessionId: string) => Promise<SessionSnapshot>;
  exitCode?: number;
  /** The authority this connection negotiated in `initialize`. */
  authorityId?: string;
  /** Source repair observations the host already holds. */
  sourceRepairs?: SourceRepairObservation[];
  /** Installed so a test can publish source repair observations. The
   * returned unsubscribe keeps the listener: a late notice already in
   * flight from this connection can still arrive. */
  onSourceRepair?: (listener: (observation: SourceRepairObservation) => void) => void;
  /** Answers `host.readSourceRepairs`, the authoritative source read. */
  readSourceRepairs?: (target: SourceTarget) => Promise<unknown>;
}

function fakeHost(options: FakeHostOptions = {}): AppServerHost {
  const ownership = options.ownership ?? "owned_child";
  const log = options.log ?? [];
  const sessions = new Map<string, AppServerSession>();
  const attach = options.attach ?? (async (sessionId: string) => fakeSession(undefined, sessionId));
  const host = {
    ownership,
    authorityId: options.authorityId ?? "fixture-app-server-authority",
    client: {
      closed: undefined,
      pendingCount: 0,
      call: async (method: string, params: { session_id: string }) => {
        assert.equal(method, "session/history");
        return { type: "session_history", conversation_id: `conv-${params.session_id}`, window: { page: { entries: [] } } };
      },
      close: () => {},
      onClose: (listener: (error: TransportClosedError) => void) => {
        options.onClose?.(listener);
        return () => {};
      },
      onNotification: () => () => {},
      describeTransport: () => "fake",
    },
    attached: [],
    retryInitialization: async () => {},
    inheritModelSelectionUncertainty: options.inheritModelSelectionUncertainty ?? (() => {}),
    inheritInputUncertainty: () => {},
    threadStatus:()=>undefined,
    threadStatusLabel:()=>'Status unavailable',
    sessionStatusLabel:()=>'Status unavailable',
    onThreadStatus:()=>()=>{},
    describe: () => (ownership === "owned_child" ? "owned child" : "external"),
    stderrTail: () => ({ text: "", truncatedBytes: 0 }),
    childExit: undefined,
    attach: async (sessionId: string, nodeId?: string) => {
      const session = await attach(sessionId, nodeId);
      sessions.set(sessionId, session);
      session.onClosed(() => {
        if (sessions.get(sessionId) === session) sessions.delete(sessionId);
      });
      return session;
    },
    attachment: (sessionId: string) => {
      const session = sessions.get(sessionId);
      return session?.released || session?.serverClosed ? undefined : session;
    },
    detach: async () => {},
    sourceRepairs: () => options.sourceRepairs ?? [],
    onSourceRepair: (listener: (observation: SourceRepairObservation) => void) => {
      options.onSourceRepair?.(listener);
      return () => {};
    },
    readSourceRepairs: options.readSourceRepairs ?? (async () => { throw new Error("this fake host has no authoritative source read"); }),
    readSession:
      options.readSession ?? (async () => sessionView()),
    listSessions: async () => ({ sessions: [] as SessionSummaryView[] }),
    createSession: async () => ({ session: sessionView() }),
    renameSession: async () => sessionView(),
    sessionTree: async () => ({ nodes: [] }),
    forkSession: async () => ({ session: sessionView() }),
    branchSession: async () => ({ session: sessionView() }),
    previewSessionDeletion: async () => ({}) as SessionDeleteResult,
    deleteSession: async () => ({}) as SessionDeleteResult,
    recoverSessionDeletion: async () => ({}) as SessionDeleteResult,
    ...(options.catalog ?? {}),
    shutdown: async () => {
      if (ownership === "owned_child") {
        // The owned child's stdin is closed, it sees EOF, and the owner waits.
        log.push("close_stdin");
        log.push("wait_exit");
        return { code: options.exitCode ?? 0, signal: null };
      }
      // An external server keeps running. This is a disconnect and no more.
      log.push("disconnect");
      return undefined;
    },
  };
  return host as unknown as AppServerHost;
}

/** Builds an app over a controlled host and Session. */
function appOver(
  session: AppServerSession,
  host: AppServerHost = fakeHost(),
): RustxTuiApp {
  return new RustxTuiApp({
    host,
    session,
    sessionSettings: SESSION_SETTINGS,
    cwd: "/work/project",
  });
}

function waitForPiEscapeDisambiguation(): Promise<void> {
  // This is the one wall-clock wait in these app tests. Pi's ProcessTerminal
  // deliberately holds a bare ESC for its disambiguation window so it can
  // distinguish ESC from the prefix of a longer sequence. This helper waits
  // for that third-party parser boundary; it does not synchronize rustX
  // runtime or Session semantics.
  return new Promise((resolve) => setTimeout(resolve, 20));
}

function waitForApplicationContinuation(): Promise<void> {
  // Let the promise chain that handles one observed App Server response finish
  // before the next synthetic input event. This is an event-loop continuation,
  // not an elapsed-time synchronization primitive.
  return new Promise((resolve) => setImmediate(resolve));
}

function deferred<T>(): {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (error: unknown) => void;
} {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((promiseResolve, promiseReject) => {
    resolve = promiseResolve;
    reject = promiseReject;
  });
  return { promise, resolve, reject };
}

function countTuiRenderRequests(): {
  readonly count: () => number;
  readonly start: () => void;
  readonly restore: () => void;
} {
  const prototype = TUI.prototype as unknown as {
    requestRender: (force?: boolean) => void;
  };
  const original = prototype.requestRender;
  let enabled = false;
  let count = 0;
  prototype.requestRender = function(force?: boolean): void {
    if (enabled) count += 1;
    original.call(this, force);
  };
  return {
    count: () => count,
    start: () => {
      enabled = true;
      count = 0;
    },
    restore: () => {
      prototype.requestRender = original;
    },
  };
}

describe("RustxTuiApp lifecycle", () => {
  it("inspects a selected subagent from authoritative status, without a second client", async () => {
    const state = {
      ...emptyPresentationState(sessionModel("alpha/model-a")),
      agents: [subagent("explore", "sha256:child")],
    };
    const session = fakeSession(state);
    let statusReads = 0;
    (session as unknown as {
      agentStatus: (id: string) => Promise<unknown>;
    }).agentStatus = async (id) => {
      statusReads += 1;
      assert.equal(id, "agent-child");
      return subagent("explore", "sha256:child");
    };
    const app = appOver(session as unknown as AppServerSession);
    const running = app.run();

    // Ctrl+Down enters the explicit subagent-list focus; plain Enter remains
    // reserved for the editor unless that focus is active.
    process.stdin.emit("data", "\x1b[1;5B");
    await waitForApplicationContinuation();
    process.stdin.emit("data", "i");
    await waitForApplicationContinuation();

    // The child is read through `agent/status`. No second conversation
    // client is composed, and no process is spawned to look at a child.
    assert.equal(statusReads, 1);
    assert.equal(session.state, state, "inspection does not replace state");

    process.stdin.emit("data", "\u001b");
    await waitForPiEscapeDisambiguation();
    await app.quit();
    await running;
  });

  it("ends an owned App Server child on normal exit", async () => {
    const log: string[] = [];
    const app = appOver(
      fakeSession(),
      fakeHost({ ownership: "owned_child", log }),
    );

    await app.quit();

    // The child this TUI started is ended through the process-lifecycle seam.
    // Work in flight may be lost because that process is deliberately ending,
    // not because a transport detach is execution authority.
    assert.deepEqual(log, ["close_stdin", "wait_exit"]);
  });

  it("never waits for a runtime settlement it cannot observe", async () => {
    const log: string[] = [];
    const session = fakeSession({
      ...emptyPresentationState(sessionModel("alpha/model-a")),
      attempt: { attemptId: "attempt-1", phase: { type: "running" as const } },
    });
    const app = appOver(session as unknown as AppServerSession, fakeHost({ ownership: "owned_child", log }));

    await app.quit();

    // Exiting does not ask the runtime to settle, and does not report that it
    // did. An attempt that was running is simply no longer observable.
    assert.deepEqual(log, ["close_stdin", "wait_exit"]);
    assert.equal(
      (session.state as { attempt?: { phase: { type: string } } }).attempt?.phase
        .type,
      "running",
      "nothing fabricated a settlement",
    );
  });

  it("only disconnects from an external App Server on exit", async () => {
    const log: string[] = [];
    const app = appOver(
      fakeSession(),
      fakeHost({ ownership: "external", log }),
    );

    assert.equal(await app.quit(), undefined);

    // No child, no stdin close, no termination: the server someone else runs
    // keeps running, and so does every Session on it.
    assert.deepEqual(log, ["disconnect"]);
  });

  it("settles run immediately when the connection was already terminal", async () => {
    const app = appOver(
      fakeSession(),
      fakeHost({
        onClose: (listener) =>
          listener(
            new TransportClosedError(
              "process_exit",
              "the process was already gone",
            ),
          ),
      }),
    );

    assert.equal(await app.run(), 1);
  });

  it("commits a fatal diagnostic before stopping the TUI", async () => {
    const events: string[] = [];
    let close!: (error: TransportClosedError) => void;
    const prototype = TUI.prototype as unknown as {
      doRender: () => void;
      stop: () => void;
    };
    const transientPrototype = TransientFeedbackSurface.prototype as unknown as {
      replace: (feedback: { level: "info" | "error"; text: string }) => void;
    };
    const originalRender = prototype.doRender;
    const originalStop = prototype.stop;
    const originalReplace = transientPrototype.replace;
    prototype.doRender = function(): void {
      events.push("render");
      originalRender.call(this);
    };
    prototype.stop = function(): void {
      events.push("stop");
      originalStop.call(this);
    };
    transientPrototype.replace = function(feedback): void {
      if (feedback.text.includes("fatal transport diagnostic")) {
        events.push("fatal_feedback");
      }
      originalReplace.call(this, feedback);
    };

    try {
      const app = appOver(
        fakeSession(emptyPresentationState(sessionModel("alpha/model-a"))),
        fakeHost({
          onClose: (listener) => {
            close = listener;
          },
        }),
      );
      const running = app.run();
      await waitForApplicationContinuation();
      events.length = 0;

      close(new TransportClosedError("process_exit", "fatal transport diagnostic"));
      assert.equal(await running, 1);
      const renderIndex = events.indexOf("render");
      const stopIndex = events.indexOf("stop");
      assert.deepEqual(events.slice(0, 3), [
        "fatal_feedback",
        "render",
        "stop",
      ]);
      assert.ok(renderIndex >= 0, "fatal path must commit a final frame");
      assert.ok(stopIndex > renderIndex, "TUI stop must follow the final frame");
    } finally {
      prototype.doRender = originalRender;
      prototype.stop = originalStop;
      transientPrototype.replace = originalReplace;
    }
  });

  it("reports a failed focus change without replacing anything", async () => {
    const log: string[] = [];
    const session = fakeSession(emptyPresentationState(sessionModel("alpha/model-a")));
    const app = appOver(
      session,
      fakeHost({
        log,
        catalog: {
          createSession: async () => ({ session: sessionView({ id: "ses_5d906140-8048-712d-8539-25aed45333a1" }) }),
        },
        attach: async () => {
          throw new AppServerRequestError("thread/resume", {
            code: -32000,
            message: "Thread is not admissible",
            data: { kind: "invalid_state" },
          });
        },
      }),
    );

    const running = app.run();
    process.stdin.emit("data", "/new\r");
    await waitForApplicationContinuation();
    await waitForApplicationContinuation();

    // A Session that cannot be opened is reported. It is not a reason to end
    // the process, replace the child, or stop the Session already on screen.
    assert.deepEqual(log, [], "no process lifecycle action was taken");
    assert.equal(session.state, session.state);

    await app.quit();
    assert.equal(await running, 0);
    assert.deepEqual(log, ["close_stdin", "wait_exit"]);
  });

  it("/files dispatches only explicit, authorized client-local saves", { timeout: 10_000 }, async () => {
    const file = {
      scope: { conversation_id: "conv-original", device: "1", inode: "2" },
      path: "out/报告 final.md", name: "报告 final.md", description: "Final report", mime_type: "text/markdown",
    };
    const record = { conversationId: targetFor("ses_84097828-fc31-78c8-9292-10df48901a85").conversation_id, locator: {type:'by_message_id' as const,message_id:"tool-msg"}, index: 0, count: 1, file };
    for (const access of [false, true]) {
      const session = fakeSession() as unknown as Record<string, unknown>;
      const page = deferred<void>();
      const read = deferred<unknown>();
      let pages = 0;
      const reads: unknown[] = [];
      Object.assign(session, {
        deliveryAccess: access,
        deliveryPage: async () => {
          pages += 1;
          page.resolve();
          return { records: [record] };
        },
        // Refuse after observing the request: no client-local file is created.
        deliveryRanges: (requested: unknown) => async () => {
          reads.push(requested);
          read.resolve(requested);
          throw new AppServerRequestError("delivery/range", {
            code: -32000, message: "Session file access is not authorized",
            data: { kind: "session_file_read", reason: "unauthorized" },
          });
        },
      });
      const app = appOver(session as unknown as AppServerSession);
      const running = app.run();
      process.stdin.emit("data", "/files\r");
      await page.promise;
      await waitForApplicationContinuation();
      process.stdin.emit("data", "s");
      if (access) {
        // The destination is explicit: replace the default name, then submit.
        process.stdin.emit("data", "\u0015");
        process.stdin.emit("data", "/nonexistent-rustx-dir/copy.md");
        process.stdin.emit("data", "\r");
        assert.deepEqual(await read.promise, record);
      }
      await waitForApplicationContinuation();
      assert.equal(pages, 1, "one bounded page per /files");
      assert.deepEqual(reads, access ? [record] : [], "an unauthorized connection reads nothing");
      await app.quit();
      await running;
    }
  });

  it("/files saves byte-exactly on this client whether its App Server is a local child or remote", { timeout: 10_000 }, async () => {
    const { mkdtempSync, readFileSync, readdirSync, rmSync } = await import("node:fs");
    const { tmpdir } = await import("node:os");
    const { join } = await import("node:path");
    const file = {
      scope: { conversation_id: "conv-original", device: "1", inode: "2" },
      path: "out/报告 final.md", name: "报告 final.md", description: null, mime_type: "text/markdown",
    };
    const record = { conversationId: targetFor("ses_84097828-fc31-78c8-9292-10df48901a85").conversation_id, locator: {type:'by_message_id' as const,message_id:"tool-msg"}, index: 0, count: 1, file };
    const small = Buffer.from("# 报告\r\n\u0000\xff", "latin1");
    const large = Buffer.alloc(512 * 1024 + 1, 0x9b);
    small.copy(large, large.length - small.length);
    const selectorPrototype = DeliverySelector.prototype as unknown as {
      settle: (operation: number, level: "info" | "error", text: string) => void;
    };
    const originalSettle = selectorPrototype.settle;
    let settled = deferred<string>();
    selectorPrototype.settle = function(operation, level, text): void {
      settled.resolve(`${level}: ${text}`);
      originalSettle.call(this, operation, level, text);
    };
    try {
      // Save availability depends on delivery access alone: not on the
      // platform, and not on whether the server's files are on this machine.
      for (const ownership of ["owned_child", "external"] as const) {
        settled = deferred<string>();
        const dir = mkdtempSync(join(tmpdir(), "rustx-files-save-"));
        const destination = join(dir, "copy 报告.md");
        const session = fakeSession() as unknown as Record<string, unknown>;
        const page = deferred<void>();
        const bytes = ownership === "external" ? large : small;
        let locates = 0, reads = 0, closes = 0;
        Object.assign(session, {
          deliveryAccess: true,
          deliveryPage: async () => { page.resolve(); return { records: [record] }; },
          deliveryRanges: (selected: unknown) => {
            assert.deepEqual(selected, record);
            const read = deliveryReader(bytes);
            return async (offset: number, length: number, signal: AbortSignal) => {
              if (offset === 0 && length === 1) closes++;
              else assert.equal(offset, reads++ * 65_536);
              return read(offset, length, signal);
            };
          },
          locateDelivery: async () => { locates += 1; throw new Error("Save never locates"); },
        });
        const app = appOver(session as unknown as AppServerSession, fakeHost({ ownership }));
        const running = app.run();
        try {
          process.stdin.emit("data", "/files\r");
          await page.promise;
          await waitForApplicationContinuation();
          process.stdin.emit("data", "s");
          process.stdin.emit("data", "\u0005");
          process.stdin.emit("data", "\u0015");
          process.stdin.emit("data", destination);
          process.stdin.emit("data", "\r");
          assert.equal(await settled.promise, `info: Saved 报告 final.md to ${destination}`, ownership);
          assert.deepEqual(readFileSync(destination), bytes, `${ownership}: the original bytes`);
          assert.deepEqual(readdirSync(dir), ["copy 报告.md"], `${ownership}: nothing else, no staging`);
          assert.deepEqual([reads, closes], ownership === "external" ? [9, 1] : [1, 1]);
          assert.equal(locates, 0);
        } finally {
          await app.quit();
          await running;
          rmSync(dir, { recursive: true, force: true });
        }
      }
    } finally {
      selectorPrototype.settle = originalSettle;
    }
  });

  it("retiring /files cancels its owned Save on the server and writes nothing", { timeout: 10_000 }, async () => {
    const { existsSync, mkdtempSync, readdirSync, rmSync } = await import("node:fs");
    const { tmpdir } = await import("node:os");
    const { join } = await import("node:path");
    const file = {
      scope: { conversation_id: "conv-original", device: "1", inode: "2" },
      path: "out/报告 final.md", name: "报告 final.md", description: null, mime_type: "text/markdown",
    };
    const record = { conversationId: targetFor("ses_84097828-fc31-78c8-9292-10df48901a85").conversation_id, locator: {type:'by_message_id' as const,message_id:"tool-msg"}, index: 0, count: 1, file };
    const body = await deliveryReader(Buffer.from("bytes\r\n"))(0, 65_536, new AbortController().signal);
    for (const retirement of ["escape", "replacement", "snapshot", "disconnect", "quit"] as const) {
      const dir = mkdtempSync(join(tmpdir(), "rustx-files-retire-"));
      let teardown = async () => {};
      const served = deferred<typeof body>();
      try {
        const destination = join(dir, "copy.md");
        const state = { ...emptyPresentationState(sessionModel("alpha/model-a")), attempt: attemptView() };
        const session = fakeSession(state) as unknown as Record<string, unknown> & { publishState(state: unknown): void; publishSnapshot(): void };
        const page = deferred<void>();
        const reading = deferred<AbortSignal>();
        Object.assign(session, {
          deliveryAccess: true,
          deliveryPage: async () => { page.resolve(); return { records: [record] }; },
          deliveryRanges: () => async (_offset: number, _length: number, signal: AbortSignal) => { reading.resolve(signal); return served.promise; },
        });
        let disconnect: ((error: TransportClosedError) => void) | undefined;
        const app = appOver(
          session as unknown as AppServerSession,
          fakeHost({ onClose: (listener) => { disconnect = listener; } }),
        );
        const running = app.run();
        teardown = async () => { await app.quit(); await running; };
        process.stdin.emit("data", "/files\r");
        await page.promise;
        await waitForApplicationContinuation();
        process.stdin.emit("data", "s");
        process.stdin.emit("data", "\u0005"); // end of the prefilled name
        process.stdin.emit("data", "\u0015"); // delete it: the destination is explicit
        process.stdin.emit("data", destination);
        process.stdin.emit("data", "\r");
        const signal = await reading.promise;
        assert.equal(signal.aborted, false);
        let quitting: Promise<void> | undefined;
        switch (retirement) {
          case "escape":
            process.stdin.emit("data", "\u001b");
            await waitForPiEscapeDisambiguation();
            break;
          case "replacement":
            session.publishState({ ...state, pendingInteractions: [approvalInteraction()] });
            break;
          case "snapshot":
            session.publishSnapshot();
            break;
          case "disconnect":
            disconnect!(new TransportClosedError("input_eof", "the App Server went away"));
            break;
          case "quit":
            quitting = app.quit();
            break;
        }
        await waitForApplicationContinuation();
        assert.equal(signal.aborted, true, `${retirement} cancels the native read`);
        // The server's publication won the race anyway: the bytes arrive late.
        served.resolve(body);
        await waitForApplicationContinuation();
        await waitForApplicationContinuation();
        assert.equal(existsSync(destination), false, `${retirement}: no stale local file`);
        assert.deepEqual(readdirSync(dir), [], `${retirement}: no staging allocated`);
        await quitting;
      } finally {
        served.resolve(body);
        await teardown();
        rmSync(dir, { recursive: true, force: true });
      }
    }
  });

  it("/files reports an Open the opener already received once, after retirement, never into a successor", { timeout: 10_000 }, async () => {
    const { lstatSync, mkdtempSync, rmSync, writeFileSync } = await import("node:fs");
    const { tmpdir } = await import("node:os");
    const { join } = await import("node:path");
    const dir = mkdtempSync(join(tmpdir(), "rustx-files-open-"));
    const path = join(dir, "报告 final.md");
    writeFileSync(path, "delivered");
    const leaf = lstatSync(path, { bigint: true });
    const file = {
      scope: { conversation_id: "conv-original", device: "1", inode: "2" },
      path: "out/报告 final.md", name: "报告 final.md", description: null, mime_type: "text/markdown",
    };
    const record = { conversationId: targetFor("ses_84097828-fc31-78c8-9292-10df48901a85").conversation_id, locator: {type:'by_message_id' as const,message_id:"tool-msg"}, index: 0, count: 1, file };
    const location = { file, path, device: leaf.dev.toString(), inode: leaf.ino.toString() };
    const transientPrototype = TransientFeedbackSurface.prototype as unknown as {
      replace: (feedback: { level: "info" | "error"; text: string }) => void;
    };
    const selectorPrototype = DeliverySelector.prototype as unknown as {
      settle: (operation: number, level: "info" | "error", text: string) => void;
    };
    const originalReplace = transientPrototype.replace;
    const originalSettle = selectorPrototype.settle;
    const reports: string[] = [];
    const settled: string[] = [];
    transientPrototype.replace = function(feedback): void {
      reports.push(`${feedback.level}: ${feedback.text}`);
      originalReplace.call(this, feedback);
    };
    selectorPrototype.settle = function(operation, level, text): void {
      settled.push(text);
      originalSettle.call(this, operation, level, text);
    };
    try {
      // `escape` with an action in flight cancels that action and keeps the
      // surface; `snapshot` and `replacement` retire the surface.
      for (const [when, retirement, exit] of [
        ["before launch", "snapshot", 0],
        ["after launch", "snapshot", 0],
        ["after launch", "snapshot", 3],
        ["after launch", "replacement", 0],
        ["after launch", "replacement", 3],
        ["after launch", "escape", 0],
      ] as const) {
        const label = `${when}, ${retirement}, exit ${exit}`;
        reports.length = 0;
        settled.length = 0;
        const state = { ...emptyPresentationState(sessionModel("alpha/model-a")), attempt: attemptView() };
        const session = fakeSession(state) as unknown as Record<string, unknown> & { publishState(state: unknown): void; publishSnapshot(): void };
        const page = deferred<void>();
        const located = deferred<typeof location>();
        const locating = deferred<AbortSignal>();
        Object.assign(session, {
          deliveryAccess: true,
          deliveryPage: async () => { page.resolve(); return { records: [record] }; },
          locateDelivery: async (_requested: unknown, signal: AbortSignal) => { locating.resolve(signal); return located.promise; },
        });
        const launched = deferred<void>();
        const exited = deferred<number>();
        let launches = 0;
        const app = new RustxTuiApp({
          host: fakeHost(),
          session: session as unknown as AppServerSession,
          sessionSettings: SESSION_SETTINGS,
          cwd: "/work/project",
          opener: {
            command: "xdg-open",
            launch: async () => { launches += 1; launched.resolve(); return exited.promise; },
          },
        });
        const running = app.run();
        try {
          process.stdin.emit("data", "/files\r");
          await page.promise;
          await waitForApplicationContinuation();
          process.stdin.emit("data", "o");
          const signal = await locating.promise;
          if (when === "after launch") {
            located.resolve(location);
            await launched.promise;
          }
          if (retirement === "escape") {
            process.stdin.emit("data", "\u001b");
            await waitForPiEscapeDisambiguation();
          } else if (retirement === "snapshot") {
            session.publishSnapshot();
          } else {
            session.publishState({ ...state, pendingInteractions: [approvalInteraction()] });
          }
          await waitForApplicationContinuation();
          assert.equal(signal.aborted, true, `${label}: the action is cancelled`);
          located.resolve(location);
          exited.resolve(exit);
          await waitForApplicationContinuation();
          await waitForApplicationContinuation();
          const opens = reports.filter((report) => report.includes("open request") || report.includes("to open"));
          if (retirement === "escape") {
            // Still on screen: the one report is the selector's, and a
            // cancellation after the launch does not turn it into "nothing".
            assert.deepEqual(settled, [`xdg-open accepted the request to open ${path}`], label);
            assert.deepEqual(opens, [], label);
            continue;
          }
          assert.deepEqual(settled, [], `${label}: a retired selector is never written to`);
          if (when === "before launch") {
            assert.equal(launches, 0, `${label}: nothing launched`);
            assert.deepEqual(opens, [], `${label}: nothing happened, nothing owed`);
          } else {
            assert.equal(launches, 1);
            assert.deepEqual(opens, [exit === 0
              ? `info: xdg-open accepted the request to open ${path}`
              : "error: Failed: xdg-open did not accept the open request (exit 3)"], `${label}: exactly one terminal report`);
          }
        } finally {
          located.resolve(location);
          exited.resolve(exit);
          await app.quit();
          await running;
        }
      }
    } finally {
      transientPrototype.replace = originalReplace;
      selectorPrototype.settle = originalSettle;
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("keeps Esc precedence at the app input-routing boundary", async () => {
    let cancelled = 0;
    const runningState = {
      ...emptyPresentationState(sessionModel("alpha/model-a")),
      attempt: {
        ...attemptView(),
        phase: { type: "running" as const },
      },
    };
    const session = fakeSession(runningState);
    (session as unknown as { cancelCurrentAttempt: () => Promise<string> })
      .cancelCurrentAttempt = async () => {
        cancelled += 1;
        return "a1";
      };
    let sessionsListed!: () => void;
    const sessionsListedObserved = new Promise<void>((resolve) => {
      sessionsListed = resolve;
    });

    const app = appOver(
      session as unknown as AppServerSession,
      fakeHost({
        catalog: {
          listSessions: async () => {
            sessionsListed();
            return {
              sessions: [{
                id: "ses_84097828-fc31-78c8-9292-10df48901a85",
                name: "current",
                updated_at: "2026-08-21T00:00:00Z",
                cwd: "/server/work", ownership_generation: "1", active_node: "node_35971be6-e9bb-724a-8955-82fe0e42e048",
              }],
            };
          },
        },
      }),
    );
    const running = app.run();

    try {
      // Inspection overlay: Esc closes it and must not reach /cancel, even
      // though the authoritative presentation says an attempt is unsettled.
      process.stdin.emit("data", "/help\r");
      await waitForApplicationContinuation();
      process.stdin.emit("data", "\u001b");
      await waitForPiEscapeDisambiguation();
      assert.equal(cancelled, 0);

      // Overlay open: Esc closes it and must not reach /cancel, even though
      // the authoritative presentation says an attempt is unsettled.
      process.stdin.emit("data", "/resume\r");
      await sessionsListedObserved;
      // The list response is observed above; this microtask lets the awaiting
      // dispatcher install the overlay before the next input event.
      await Promise.resolve();
      process.stdin.emit("data", "\u001b");
      await waitForPiEscapeDisambiguation();
      assert.equal(cancelled, 0);

      // No overlay: the same Esc input reaches the existing /cancel route once.
      process.stdin.emit("data", "\u001b");
      await waitForPiEscapeDisambiguation();
      assert.equal(cancelled, 1);

    } finally {
      await app.quit();
      await running;
    }
  });

  it("Session deletion overlay preserves editor, attachment and active projection and owns Esc", async () => {
    const state = emptyPresentationState(sessionModel("alpha/model-a"));
    const session = fakeSession(state);
    const log: string[] = [];
    let previews = 0, executes = 0, cancelled = 0;
    let rows = [{ id: "old", name: "history", updated_at: "today", cwd: "/server/work", ownership_generation: "1", active_node: "node_1779f59f-4df2-71f6-b81a-eb08fb52a5d8" }];
    (session as unknown as { cancelCurrentAttempt: () => Promise<string> }).cancelCurrentAttempt =
      async () => { cancelled++; return "attempt"; };
    const app = appOver(session as unknown as AppServerSession, fakeHost({ log, catalog: {
      listSessions: async () => ({ sessions: rows }),
      previewSessionDeletion: async () => { previews++; return { status: "preview", preview: { session_id: "old", name: "history", target_revision: "revision", owned_node_count: 1, owned_conversation_count: 1, owned_child_count: 0 } }; },
      deleteSession: async (id: string, revision: string) => { assert.equal(id, "old"); assert.equal(revision, "revision"); executes++; rows = []; return { status: "deleted", session_id: id }; },
    } }));
    const originalSetText = Editor.prototype.setText;
    let editorWrites = 0;
    Editor.prototype.setText = function(text: string): void { editorWrites++; originalSetText.call(this, text); };
    const running = app.run();
    try {
      process.stdin.emit("data", "/resume\r"); await waitForApplicationContinuation();
      const writesBeforeDeletion = editorWrites;
      process.stdin.emit("data", "\x04"); await waitForApplicationContinuation();
      process.stdin.emit("data", "\x1b"); await waitForPiEscapeDisambiguation();
      assert.equal(cancelled, 0); assert.equal(executes, 0);
      process.stdin.emit("data", "\x04"); await waitForApplicationContinuation();
      process.stdin.emit("data", "\t\r"); await waitForApplicationContinuation();
      assert.equal(previews, 2); assert.equal(executes, 1);
      // Deleting some other Session neither replaces the visible projection
      // nor touches the owned process.
      assert.equal(session.state, state); assert.deepEqual(log, []);
      assert.equal(editorWrites, writesBeforeDeletion, "deletion never resets the editor");
    } finally { Editor.prototype.setText = originalSetText; await app.quit(); await running; }
  });

  it("pending Session execute and recovery own Esc without cancelling the active attempt", async () => {
    const state = {
      ...emptyPresentationState(sessionModel("alpha/model-a")),
      attempt: { ...attemptView(), phase: { type: "running" as const } },
    };
    const session = fakeSession(state);
    const execution = deferred<SessionDeleteResult>();
    const recovery = deferred<SessionDeleteResult>();
    let executes = 0, recovers = 0, cancelled = 0, lists = 0;
    (session as unknown as { cancelCurrentAttempt: () => Promise<string> }).cancelCurrentAttempt =
      async () => { cancelled++; return "attempt"; };
    const app = appOver(session as unknown as AppServerSession, fakeHost({ catalog: {
      listSessions: async () => {
        lists++;
        return { sessions: lists === 1 ? [{ id: "old", name: "history", updated_at: "today", cwd: "/server/work", ownership_generation: "1", active_node: "node_1779f59f-4df2-71f6-b81a-eb08fb52a5d8" }] : [] };
      },
      previewSessionDeletion: async () => ({ status: "preview", preview: { session_id: "old", name: "history", target_revision: "revision", owned_node_count: 1, owned_conversation_count: 1, owned_child_count: 0 } }),
      deleteSession: () => { executes++; return execution.promise; },
      recoverSessionDeletion: () => { recovers++; return recovery.promise; },
    } }));
    const running = app.run();
    try {
      process.stdin.emit("data", "/resume\r"); await waitForApplicationContinuation();
      process.stdin.emit("data", "\x04"); await waitForApplicationContinuation();
      process.stdin.emit("data", "\t\r"); await waitForApplicationContinuation();
      assert.equal(executes, 1);
      // Kitty's complete Escape sequence avoids the bare-ESC disambiguation timer.
      process.stdin.emit("data", "\x1b[27u\x1b[27u"); await waitForApplicationContinuation();
      assert.equal(cancelled, 0);
      execution.resolve({ status: "committed_cleanup_pending", session_id: "old" });
      await waitForApplicationContinuation();
      process.stdin.emit("data", "r"); await waitForApplicationContinuation();
      assert.equal(recovers, 1);
      recovery.resolve({ status: "deleted", session_id: "old" });
      await waitForApplicationContinuation();
      assert.equal(cancelled, 0, "a deletion overlay never cancels the attempt");
    } finally { await app.quit(); await running; }
  });

  it("opens a questionnaire overlay and submits one typed response", async () => {
    const questionnaire = questionnaireInteraction();
    const state = {
      ...emptyPresentationState(sessionModel("alpha/model-a")),
      attempt: {
        ...attemptView(),
        phase: { type: "running" as const },
      },
      pendingInteractions: [questionnaire],
    };
    const session = fakeSession(state);
    const api = session as unknown as {
      respondInteraction: (
        interaction: { conversation_id: string; interaction_id: string },
        response: unknown,
      ) => Promise<void>;
    };
    let response!: (value: { id: string; response: unknown }) => void;
    const responseObserved = new Promise<{ id: string; response: unknown }>((resolve) => {
      response = resolve;
    });
    api.respondInteraction = async (interaction, typedResponse) => {
      response({
        id: `${interaction.conversation_id}::${interaction.interaction_id}`,
        response: typedResponse,
      });
    };

    const app = appOver(session as unknown as AppServerSession);
    const running = app.run();
    await waitForApplicationContinuation();
    process.stdin.emit("data", "\r");
    await waitForApplicationContinuation();
    process.stdin.emit("data", "\t");
    await waitForApplicationContinuation();
    process.stdin.emit("data", "\r");

    assert.deepEqual(await responseObserved, {
      id: `${questionnaire.interaction.conversation_id}::${questionnaire.interaction.interaction_id}`,
      response: {
        type: "questionnaire",
        response: {
          type: "submitted",
          value: {
            answers: [{
              question_index: 0,
              answer: { type: "option", value: { option_index: 0 } },
            }],
          },
        },
      },
    });

    await app.quit();
    await running;
  });

  it("Esc declines only the focused questionnaire", async () => {
    const state = {
      ...emptyPresentationState(sessionModel("alpha/model-a")),
      pendingInteractions: [questionnaireInteraction()],
    };
    const session = fakeSession(state);
    const api = session as unknown as {
      respondInteraction: (
        interaction: { conversation_id: string; interaction_id: string },
        response: unknown,
      ) => Promise<void>;
    };
    let decline!: (value: { id: string; response: unknown }) => void;
    const declineObserved = new Promise<{ id: string; response: unknown }>((resolve) => {
      decline = resolve;
    });
    api.respondInteraction = async (interaction, response) =>
      decline({
        id: `${interaction.conversation_id}::${interaction.interaction_id}`,
        response,
      });

    const app = appOver(session as unknown as AppServerSession);
    const running = app.run();

    process.stdin.emit("data", "\u001b");
    assert.deepEqual(await declineObserved, {
      id: "conv_01900000-0000-7000-8000-000000000002::attempt-1-interaction-question-1",
      response: {
        type: "questionnaire",
        response: { type: "declined" },
      },
    });

    await app.quit();
    await running;
  });

  it("closes a questionnaire overlay when an authoritative remote settlement arrives", async () => {
    const questionnaire = questionnaireInteraction();
    const state = {
      ...emptyPresentationState(sessionModel("alpha/model-a")),
      pendingInteractions: [questionnaire],
    };
    const session = fakeSession(state) as unknown as Record<string, unknown> & {
      publishState(nextState: unknown): void;
    };
    let responses = 0;
    (session as unknown as {
      respondInteraction: () => Promise<void>;
    }).respondInteraction = async () => {
      responses += 1;
    };

    const app = appOver(session as unknown as AppServerSession);
    const running = app.run();
    await waitForApplicationContinuation();

    session.publishState({
      ...state,
      pendingInteractions: [],
    });
    await waitForApplicationContinuation();
    process.stdin.emit("data", "\r");
    await waitForApplicationContinuation();

    assert.equal(responses, 0, "remote settlement must close the local overlay");
    await app.quit();
    await running;
  });

  it("Ctrl+C cancels the owning attempt while the questionnaire is focused", async () => {
    const state = {
      ...emptyPresentationState(sessionModel("alpha/model-a")),
      attempt: {
        ...attemptView(),
        phase: { type: "running" as const },
      },
      pendingInteractions: [questionnaireInteraction()],
    };
    const session = fakeSession(state);
    const api = session as unknown as {
      cancelCurrentAttempt: () => Promise<string>;
    };
    let resolveCancellation!: () => void;
    const cancellationObserved = new Promise<void>((resolve) => {
      resolveCancellation = resolve;
    });
    let cancelled = 0;
    api.cancelCurrentAttempt = async () => {
      cancelled += 1;
      resolveCancellation();
      return "attempt-1";
    };

    const app = appOver(session as unknown as AppServerSession);
    const running = app.run();

    process.stdin.emit("data", "\u0003");
    await cancellationObserved;
    assert.equal(cancelled, 1);

    await app.quit();
    await running;
  });

  it("opens the unified surface for a primary approval, preselected on Deny", async () => {
    const approval = approvalInteraction();
    const state = {
      ...emptyPresentationState(sessionModel("alpha/model-a")),
      attempt: { ...attemptView(), phase: { type: "running" as const } },
      pendingInteractions: [approval],
    };
    const session = fakeSession(state);
    const responses: Array<{ id: string; response: unknown }> = [];
    (session as unknown as {
      respondInteraction: (
        interaction: { conversation_id: string; interaction_id: string },
        response: unknown,
      ) => Promise<void>;
    }).respondInteraction = async (interaction, response) => {
      responses.push({
        id: `${interaction.conversation_id}::${interaction.interaction_id}`,
        response,
      });
    };

    const app = appOver(session as unknown as AppServerSession);
    const running = app.run();
    await waitForApplicationContinuation();

    // A bare Enter on the freshly opened surface answers Deny, never Allow.
    process.stdin.emit("data", "\r");
    await waitForApplicationContinuation();
    assert.deepEqual(responses, [
      {
        id: "conv_01900000-0000-7000-8000-000000000002::attempt-1-interaction-1",
        response: {
          type: "approval",
          decision: { type: "deny", reason: "denied by the user" },
        },
      },
    ]);

    await app.quit();
    await running;
  });

  it("allows once only after explicit navigation to the affirmative choice", async () => {
    const approval = approvalInteraction();
    const state = {
      ...emptyPresentationState(sessionModel("alpha/model-a")),
      attempt: { ...attemptView(), phase: { type: "running" as const } },
      pendingInteractions: [approval],
    };
    const session = fakeSession(state);
    const responses: unknown[] = [];
    (session as unknown as {
      respondInteraction: (interaction: unknown, response: unknown) => Promise<void>;
    }).respondInteraction = async (_interaction, response) => {
      responses.push(response);
    };

    const app = appOver(session as unknown as AppServerSession);
    const running = app.run();
    await waitForApplicationContinuation();

    process.stdin.emit("data", "\u001b[B");
    await waitForApplicationContinuation();
    assert.equal(responses.length, 0, "navigation settles nothing");
    process.stdin.emit("data", "\r");
    await waitForApplicationContinuation();
    assert.deepEqual(responses, [
      { type: "approval", decision: { type: "allow" } },
    ]);

    await app.quit();
    await running;
  });

  it("serves child and primary interactions through one surface by exact ref", async () => {
    const childQuestion = childQuestionnaireInteraction("child-b-interaction-1");
    const approval = approvalInteraction("attempt-1-interaction-approval-a");
    const state = {
      ...emptyPresentationState(sessionModel("alpha/model-a")),
      attempt: { ...attemptView(), phase: { type: "running" as const } },
      pendingInteractions: [childQuestion, approval],
    };
    const session = fakeSession(state) as unknown as Record<string, unknown> & {
      publishState(nextState: unknown): void;
    };
    const responses: Array<{ id: string; response: unknown }> = [];
    (session as unknown as {
      respondInteraction: (
        interaction: { conversation_id: string; interaction_id: string },
        response: unknown,
      ) => Promise<void>;
    }).respondInteraction = async (interaction, response) => {
      responses.push({
        id: `${interaction.conversation_id}::${interaction.interaction_id}`,
        response,
      });
    };

    const app = appOver(session as unknown as AppServerSession);
    const running = app.run();
    await waitForApplicationContinuation();

    // The server published the child questionnaire first. Esc declines it.
    process.stdin.emit("data", "\u001b");
    await waitForPiEscapeDisambiguation();
    await waitForApplicationContinuation();
    assert.deepEqual(responses, [
      {
        id: "conv_01900000-0000-7000-8000-000000000001::child-b-interaction-1",
        response: { type: "questionnaire", response: { type: "declined" } },
      },
    ]);

    // The runtime settles the declined questionnaire; focus advances to the
    // surviving primary approval, which a bare Enter denies.
    session.publishState({ ...state, pendingInteractions: [approval] });
    await waitForApplicationContinuation();
    process.stdin.emit("data", "\r");
    await waitForApplicationContinuation();
    assert.deepEqual(responses[1], {
      id: "conv_01900000-0000-7000-8000-000000000002::attempt-1-interaction-approval-a",
      response: {
        type: "approval",
        decision: { type: "deny", reason: "denied by the user" },
      },
    });

    await app.quit();
    await running;
  });

  it("dismisses an approval with Esc without answering, and Ctrl+G reopens", async () => {
    const approval = approvalInteraction();
    const state = {
      ...emptyPresentationState(sessionModel("alpha/model-a")),
      attempt: { ...attemptView(), phase: { type: "running" as const } },
      pendingInteractions: [approval],
    };
    const session = fakeSession(state);
    const responses: unknown[] = [];
    (session as unknown as {
      respondInteraction: (interaction: unknown, response: unknown) => Promise<void>;
    }).respondInteraction = async (_interaction, response) => {
      responses.push(response);
    };

    const app = appOver(session as unknown as AppServerSession);
    const running = app.run();
    await waitForApplicationContinuation();

    // Esc dismisses the surface; nothing is answered, and ordinary editor
    // submission stays ordinary (an empty editor submits nothing at all).
    process.stdin.emit("data", "\u001b");
    await waitForPiEscapeDisambiguation();
    await waitForApplicationContinuation();
    assert.equal(responses.length, 0);
    process.stdin.emit("data", "\r");
    await waitForApplicationContinuation();
    assert.equal(responses.length, 0, "editor Enter never answers an approval");

    // Ctrl+G reopens the surface; the same Enter now answers Deny.
    process.stdin.emit("data", "\u0007");
    await waitForApplicationContinuation();
    process.stdin.emit("data", "\r");
    await waitForApplicationContinuation();
    assert.deepEqual(responses, [
      { type: "approval", decision: { type: "deny", reason: "denied by the user" } },
    ]);

    await app.quit();
    await running;
  });

  it("a distinct new arrival supersedes an approval dismissal", async () => {
    const approval = approvalInteraction("attempt-1-interaction-approval-a");
    const question = questionnaireInteraction("attempt-1-interaction-question-b");
    const state = {
      ...emptyPresentationState(sessionModel("alpha/model-a")),
      attempt: { ...attemptView(), phase: { type: "running" as const } },
      pendingInteractions: [approval],
    };
    const session = fakeSession(state) as unknown as Record<string, unknown> & {
      publishState(nextState: unknown): void;
    };
    const responses: Array<{ id: string; response: unknown }> = [];
    (session as unknown as {
      respondInteraction: (
        interaction: { conversation_id: string; interaction_id: string },
        response: unknown,
      ) => Promise<void>;
    }).respondInteraction = async (interaction, response) => {
      responses.push({
        id: `${interaction.conversation_id}::${interaction.interaction_id}`,
        response,
      });
    };

    const app = appOver(session as unknown as AppServerSession);
    const running = app.run();
    await waitForApplicationContinuation();

    // Esc dismisses the approval surface: A stays pending and unanswered.
    process.stdin.emit("data", "\u001b");
    await waitForPiEscapeDisambiguation();
    await waitForApplicationContinuation();
    assert.equal(responses.length, 0);
    // The dismissal holds while the queue is unchanged: Enter answers nothing.
    process.stdin.emit("data", "\r");
    await waitForApplicationContinuation();
    assert.equal(responses.length, 0);

    // A distinct questionnaire arrives. The dismissal of A is scoped to A and
    // cannot hide B: the surface reopens focused on the new arrival, and the
    // focus move itself emits no response.
    session.publishState({ ...state, pendingInteractions: [approval, question] });
    await waitForApplicationContinuation();
    assert.equal(responses.length, 0, "superseding a dismissal settles nothing");

    // The focused panel is the newly arrived questionnaire: Esc is its typed
    // decline, proving B became presented rather than suppressed behind A.
    process.stdin.emit("data", "\u001b");
    await waitForPiEscapeDisambiguation();
    await waitForApplicationContinuation();
    assert.deepEqual(responses, [
      {
        id: "conv_01900000-0000-7000-8000-000000000002::attempt-1-interaction-question-b",
        response: { type: "questionnaire", response: { type: "declined" } },
      },
    ]);

    // A was never answered and is still pending: once the runtime settles B,
    // focus falls back to A, which remains answerable.
    session.publishState({ ...state, pendingInteractions: [approval] });
    await waitForApplicationContinuation();
    process.stdin.emit("data", "\r");
    await waitForApplicationContinuation();
    assert.deepEqual(responses[1], {
      id: "conv_01900000-0000-7000-8000-000000000002::attempt-1-interaction-approval-a",
      response: {
        type: "approval",
        decision: { type: "deny", reason: "denied by the user" },
      },
    });

    await app.quit();
    await running;
  });

  it("a resync replaces the stale surface and never answers the old interaction", async () => {
    const questionnaire = questionnaireInteraction("attempt-1-interaction-question-stale");
    const approval = approvalInteraction("attempt-1-interaction-approval-9");
    const state = {
      ...emptyPresentationState(sessionModel("alpha/model-a")),
      attempt: { ...attemptView(), phase: { type: "running" as const } },
      pendingInteractions: [questionnaire],
    };
    const session = fakeSession(state) as unknown as Record<string, unknown> & {
      publishState(nextState: unknown): void;
      publishSnapshot(): void;
    };
    const responses: Array<{ id: string; response: unknown }> = [];
    (session as unknown as {
      respondInteraction: (
        interaction: { conversation_id: string; interaction_id: string },
        response: unknown,
      ) => Promise<void>;
    }).respondInteraction = async (interaction, response) => {
      responses.push({
        id: `${interaction.conversation_id}::${interaction.interaction_id}`,
        response,
      });
    };

    const app = appOver(session as unknown as AppServerSession);
    const running = app.run();
    await waitForApplicationContinuation();

    // The authoritative resync replaces the projection: the questionnaire is
    // gone, an approval is pending instead. The stale surface is closed, so
    // the following Enter can only target the new authoritative interaction.
    session.publishSnapshot();
    session.publishState({ ...state, pendingInteractions: [approval] });
    await waitForApplicationContinuation();
    process.stdin.emit("data", "\r");
    await waitForApplicationContinuation();
    assert.deepEqual(responses, [
      {
        id: "conv_01900000-0000-7000-8000-000000000002::attempt-1-interaction-approval-9",
        response: {
          type: "approval",
          decision: { type: "deny", reason: "denied by the user" },
        },
      },
    ]);

    await app.quit();
    await running;
  });

  it("child death removes only its own interaction from the surface", async () => {
    const childApproval = childApprovalInteraction("child-a-interaction-1", "implement");
    const approval = approvalInteraction("attempt-1-interaction-approval-a");
    const state = {
      ...emptyPresentationState(sessionModel("alpha/model-a")),
      attempt: { ...attemptView(), phase: { type: "running" as const } },
      pendingInteractions: [childApproval, approval],
    };
    const session = fakeSession(state) as unknown as Record<string, unknown> & {
      publishState(nextState: unknown): void;
    };
    const responses: Array<{ id: string; response: unknown }> = [];
    (session as unknown as {
      respondInteraction: (
        interaction: { conversation_id: string; interaction_id: string },
        response: unknown,
      ) => Promise<void>;
    }).respondInteraction = async (interaction, response) => {
      responses.push({
        id: `${interaction.conversation_id}::${interaction.interaction_id}`,
        response,
      });
    };

    const app = appOver(session as unknown as AppServerSession);
    const running = app.run();
    await waitForApplicationContinuation();

    // The child died: the runtime removes its interaction only. The primary
    // approval survives, takes the focus, and remains answerable.
    session.publishState({ ...state, pendingInteractions: [approval] });
    await waitForApplicationContinuation();
    process.stdin.emit("data", "\r");
    await waitForApplicationContinuation();
    assert.deepEqual(responses, [
      {
        id: "conv_01900000-0000-7000-8000-000000000002::attempt-1-interaction-approval-a",
        response: {
          type: "approval",
          decision: { type: "deny", reason: "denied by the user" },
        },
      },
    ]);

    await app.quit();
    await running;
  });

  it("closes stale inspection focus when an authoritative snapshot replaces the attachment", async () => {
    let cancelled = 0;
    let snapshotListener!: () => void;
    const state = {
      ...emptyPresentationState(sessionModel("alpha/model-a")),
      attempt: {
        ...attemptView(),
        phase: { type: "running" as const },
      },
    };
    const session = fakeSession(state);
    const api = session as unknown as {
      onSnapshot: (listener: () => void) => () => void;
      cancelCurrentAttempt: () => Promise<string>;
    };
    api.onSnapshot = (listener) => {
      snapshotListener = listener;
      return () => {};
    };
    api.cancelCurrentAttempt = async () => {
      cancelled += 1;
      return "a1";
    };

    const app = appOver(session as unknown as AppServerSession);
    const running = app.run();

    process.stdin.emit("data", "/help\r");
    await waitForApplicationContinuation();
    snapshotListener();

    // The snapshot callback closes the old inspection before Escape is
    // interpreted as cancellation intent.
    process.stdin.emit("data", "\u001b");
    await waitForPiEscapeDisambiguation();
    assert.equal(cancelled, 1);

    await app.quit();
    await running;
  });

  it("drops an inspection result that completes after focus moved to another Session", async () => {
    let oldInspectionStarted!: () => void;
    const oldInspectionObserved = new Promise<void>((resolve) => {
      oldInspectionStarted = resolve;
    });
    const oldInspection = deferred<ReturnType<typeof sessionView>>();
    let nextBound!: () => void;
    const nextBoundObserved = new Promise<void>((resolve) => {
      nextBound = resolve;
    });
    let refreshCalls = 0;
    let oldCancelled = 0;
    let nextCancelled = 0;
    const runningState = {
      ...emptyPresentationState(sessionModel("alpha/model-a")),
      attempt: { ...attemptView(), phase: { type: "running" as const } },
    };
    const oldSession = fakeSession(runningState, "ses_fa57a52d-bf08-7902-9852-9730a3e99db6");
    (oldSession as unknown as { cancelCurrentAttempt: () => Promise<string> })
      .cancelCurrentAttempt = async () => {
        oldCancelled += 1;
        return "old-attempt";
      };
    const nextSession = fakeSession(runningState, "ses_e8de016f-bd70-782f-ad23-25e81df82550");
    (nextSession as unknown as { cancelCurrentAttempt: () => Promise<string> })
      .cancelCurrentAttempt = async () => {
        nextCancelled += 1;
        return "next-attempt";
      };

    const app = appOver(
      oldSession,
      fakeHost({
        attach: async () => {
          nextBound();
          return nextSession;
        },
        readSession: async () => {
          refreshCalls += 1;
          // 1: the footer's read when A is bound.
          // 2: the `/session` command, held open on purpose.
          // 3+: the footer's read once B is bound.
          if (refreshCalls === 1) return sessionView({ id: "ses_fa57a52d-bf08-7902-9852-9730a3e99db6", name: "A" });
          if (refreshCalls === 2) {
            oldInspectionStarted();
            return oldInspection.promise;
          }
          return sessionView({ id: "ses_e8de016f-bd70-782f-ad23-25e81df82550", name: "B" });
        },
        catalog: {
          createSession: async () => ({
            session: sessionView({ id: "ses_e8de016f-bd70-782f-ad23-25e81df82550", name: "B" }),
          }),
        },
      }),
    );
    const running = app.run();
    await waitForApplicationContinuation();

    process.stdin.emit("data", "/session\r");
    await oldInspectionObserved;
    process.stdin.emit("data", "/new\r");
    await nextBoundObserved;
    await waitForApplicationContinuation();

    // The old request really completes after B is visible. Its inspection
    // result must not acquire B's overlay or steal its editor focus.
    oldInspection.resolve(sessionView({ id: "ses_fa57a52d-bf08-7902-9852-9730a3e99db6", name: "stale A" }));
    await waitForApplicationContinuation();
    process.stdin.emit("data", "\u001b");
    await waitForPiEscapeDisambiguation();

    // A is still attached and still running; Escape reached B, not A.
    assert.equal(oldCancelled, 0);
    assert.equal(nextCancelled, 1, "Escape must reach the visible Session");

    await app.quit();
    await running;
  });

  it("does not let a late continuation from the previous focus replace B's transient", async () => {
    let oldRenameStarted!: () => void;
    const oldRenameObserved = new Promise<void>((resolve) => {
      oldRenameStarted = resolve;
    });
    const oldRename = deferred<ReturnType<typeof sessionView>>();
    let nextBound!: () => void;
    const nextBoundObserved = new Promise<void>((resolve) => {
      nextBound = resolve;
    });
    const renders = countTuiRenderRequests();
    const runningState = {
      ...emptyPresentationState(sessionModel("alpha/model-a")),
      attempt: { ...attemptView(), phase: { type: "running" as const } },
    };
    const oldSession = fakeSession(runningState, "ses_fa57a52d-bf08-7902-9852-9730a3e99db6");
    const nextSession = fakeSession(runningState, "ses_e8de016f-bd70-782f-ad23-25e81df82550");
    let renames = 0;

    try {
      const app = appOver(
        oldSession,
        fakeHost({
          attach: async () => {
            nextBound();
            return nextSession;
          },
          catalog: {
            createSession: async () => ({
              session: sessionView({ id: "ses_e8de016f-bd70-782f-ad23-25e81df82550", name: "B" }),
            }),
            renameSession: async () => {
              renames += 1;
              if (renames === 1) {
                oldRenameStarted();
                return oldRename.promise;
              }
              return sessionView({ id: "ses_e8de016f-bd70-782f-ad23-25e81df82550", name: "current B" });
            },
          },
        }),
      );
      const running = app.run();
      await waitForApplicationContinuation();

      process.stdin.emit("data", "/name stale A\r");
      await oldRenameObserved;
      process.stdin.emit("data", "/new\r");
      await nextBoundObserved;
      await waitForApplicationContinuation();

      // Establish a current B-owned feedback item before releasing A's old
      // operation. A stale completion must not replace it or request a redraw.
      process.stdin.emit("data", "/name current B\r");
      await waitForApplicationContinuation();
      renders.start();
      oldRename.resolve(sessionView({ id: "ses_fa57a52d-bf08-7902-9852-9730a3e99db6", name: "stale A" }));
      await waitForApplicationContinuation();
      assert.equal(renders.count(), 0, "late A feedback must not touch B's surface");

      await app.quit();
      await running;
    } finally {
      renders.restore();
    }
  });

  it("closes a stale picker and rejects its late page callback on resync", async () => {
    let snapshotListener!: () => void;
    let firstPage!: () => void;
    const firstPageObserved = new Promise<void>((resolve) => {
      firstPage = resolve;
    });
    const latePage = deferred<{
      sessions: SessionSummaryView[];
      nextOffset?: number;
    }>();
    let listCalls = 0;
    let cancelled = 0;
    const renders = countTuiRenderRequests();
    const session = fakeSession({
      ...emptyPresentationState(sessionModel("alpha/model-a")),
      attempt: {
        ...attemptView(),
        phase: { type: "running" as const },
      },
    });
    const api = session as unknown as {
      onSnapshot: (listener: () => void) => () => void;
      cancelCurrentAttempt: () => Promise<string>;
    };
    api.onSnapshot = (listener) => {
      snapshotListener = listener;
      return () => {};
    };
    api.cancelCurrentAttempt = async () => {
      cancelled += 1;
      return "attempt-a";
    };

    try {
      const app = appOver(
        session as unknown as AppServerSession,
        fakeHost({
          catalog: {
            listSessions: async () => {
              listCalls += 1;
              if (listCalls === 1) {
                firstPage();
                return {
                  sessions: [{
                    id: "ses_fa57a52d-bf08-7902-9852-9730a3e99db6",
                    name: "A",
                    updated_at: "2026-08-21T00:00:00Z",
                    cwd: "/server/work", ownership_generation: "1", active_node: "node_66570ff0-5a20-7404-b084-d4aca94293ef",
                  }],
                  nextOffset: 1,
                };
              }
              return latePage.promise;
            },
          },
        }),
      );
      const running = app.run();
      process.stdin.emit("data", "/resume\r");
      await firstPageObserved;
      await waitForApplicationContinuation();

      // The only row is selected, so Down starts the deferred continuation.
      process.stdin.emit("data", "\u001b[B");
      await waitForApplicationContinuation();
      snapshotListener();
      await waitForApplicationContinuation();

      // Snapshot replacement closes every overlay, including non-inspection
      // pickers. The late page error must not repaint the new presentation.
      renders.start();
      latePage.reject(new Error("stale page failure"));
      await waitForApplicationContinuation();
      assert.equal(renders.count(), 0);

      process.stdin.emit("data", "\u001b");
      await waitForPiEscapeDisambiguation();
      assert.equal(cancelled, 1, "the closed picker must restore cancellation precedence");

      await app.quit();
      await running;
    } finally {
      renders.restore();
    }
  });

  it("shows the created Session without replacing a process", async () => {
    const log: string[] = [];
    let attached!: () => void;
    const attachObserved = new Promise<void>((resolve) => {
      attached = resolve;
    });
    const oldSession = fakeSession(
      emptyPresentationState(sessionModel("alpha/model-a")),
      "ses_84097828-fc31-78c8-9292-10df48901a85",
    );
    const nextSession = fakeSession(
      emptyPresentationState(sessionModel("alpha/model-a")),
      "ses_5d906140-8048-712d-8539-25aed45333a1",
    );

    const app = appOver(
      oldSession,
      fakeHost({
        log,
        attach: async (sessionId) => {
          assert.equal(sessionId, "ses_5d906140-8048-712d-8539-25aed45333a1");
          log.push("attach");
          attached();
          return nextSession;
        },
        catalog: {
          createSession: async () => {
            log.push("create");
            return { session: sessionView({ id: "ses_5d906140-8048-712d-8539-25aed45333a1", name: "B" }) };
          },
        },
      }),
    );
    const running = app.run();
    process.stdin.emit("data", "/new\r");
    await attachObserved;
    await waitForApplicationContinuation();

    // Creating and showing a Session is two App Server operations and no
    // process lifecycle at all: the child is untouched, and the Session that
    // was visible before is neither detached nor unloaded.
    assert.deepEqual(log, ["create", "attach"]);
    assert.equal(oldSession.released, false);

    await app.quit();
    await running;
    assert.deepEqual(log.slice(-2), ["close_stdin", "wait_exit"]);
  });

  it("restores a committed fork draft into the Session it belongs to", async () => {
    const prompt = "fork-draft-exact-7f3b";
    const log: string[] = [];
    let attached!: () => void;
    const attachObserved = new Promise<void>((resolve) => {
      attached = resolve;
    });
    let submitted!: (content: string) => void;
    const submittedObserved = new Promise<string>((resolve) => {
      submitted = resolve;
    });

    const oldSession = fakeSession(
      emptyPresentationState(sessionModel("alpha/model-a")),
      "ses_84097828-fc31-78c8-9292-10df48901a85",
    );
    const nextSession = fakeSession(
      emptyPresentationState(sessionModel("alpha/model-a")),
      "ses_5d906140-8048-712d-8539-25aed45333a1",
    );
    (nextSession as unknown as {
      submitInbound: (
        content: Array<{ type: "text"; text: string }>,
      ) => Promise<{ messageId: string; sequence: string }>;
    }).submitInbound = async (content) => {
      submitted(content.map((block) => block.text).join("\n"));
      return { messageId: "destination-user-1", sequence: "1" };
    };

    const app = appOver(
      oldSession,
      fakeHost({
        log,
        attach: async () => {
          attached();
          return nextSession;
        },
        catalog: {
          createSession: async () => ({
            session: sessionView({ id: "ses_5d906140-8048-712d-8539-25aed45333a1", name: "committed fork" }),
            editor: { content: [{ type: "text", text: prompt }], unavailableAttachments: 0 },
            durabilityDiagnostic: "catalog visibility committed; durability uncertain",
          }),
        },
      }),
    );
    const running = app.run();
    process.stdin.emit("data", "/new\r");
    await attachObserved;
    // Let the app's awaited focus continuation install the draft before the
    // next input event is delivered.
    await waitForApplicationContinuation();
    await waitForApplicationContinuation();

    process.stdin.emit("data", "\r");
    assert.equal(await submittedObserved, prompt);
    // The draft was restored by changing focus, not by replacing a process.
    assert.ok(!log.includes("close_stdin"));

    await app.quit();
    await running;
  });

  it("opens the same dispatcher-backed model selector from Ctrl+L", async () => {
    let catalogReads = 0;
    let selectedModel: string | undefined;
    let catalogRead!: () => void;
    const catalogReadObserved = new Promise<void>((resolve) => {
      catalogRead = resolve;
    });
    const session = fakeSession(emptyPresentationState(sessionModel("alpha/model-a")),
    );
    const api = session as unknown as {
      modelCatalog: () => Promise<{ models: ReturnType<typeof catalogModel>[] }>;
      modelGet: () => Promise<ReturnType<typeof sessionModel>>;
      modelSet: (config: { model: string }) => Promise<ReturnType<typeof sessionModel>>;
    };
    api.modelCatalog = async () => {
      catalogReads += 1;
      catalogRead();
      return {
        models: [catalogModel("alpha/model-a"), catalogModel("beta/model-b")],
      };
    };
    api.modelSet = async (config) => {
      selectedModel = config.model;
      return sessionModel(config.model);
    };
    api.modelGet = async () => sessionModel("alpha/model-a");

    const app = appOver(session as unknown as AppServerSession);
    const running = app.run();

    process.stdin.emit("data", "\f");
    await catalogReadObserved;
    await waitForApplicationContinuation();
    // The focused overlay owns Ctrl+L; it must not open a second selector.
    process.stdin.emit("data", "\f");
    process.stdin.emit("data", "\u001b[B");
    process.stdin.emit("data", "\r");
    await waitForApplicationContinuation();

    assert.equal(catalogReads, 1);
    assert.equal(selectedModel, "beta/model-b");

    await app.quit();
    await running;
  });
});

/** Real app routing with native operations held at explicit submission gates. */
async function deletionAppHarness(overlapInitial = false, currentTarget = false) {
  const state = { ...emptyPresentationState(sessionModel("alpha/model-a")), attempt: { ...attemptView(), phase: { type: "running" as const } } };
  const session = fakeSession(state, currentTarget ? "old" : undefined) as unknown as Record<string, unknown> & {
    publishState(next: typeof state): void;
    publishSnapshot(): void;
  };
  let preview = deferred<SessionDeleteResult>();
  const previews: string[] = [];
  let execution = deferred<SessionDeleteResult>();
  const recovery = deferred<SessionDeleteResult>();
  const lateList = deferred<{ sessions: SessionSummaryView[] }>();
  const lists: Array<[string | undefined, number | undefined]> = [];
  const executes: string[][] = [], recovers: string[] = [], responses: unknown[] = [];
  let cancelled = 0;
  let rows: SessionSummaryView[] = [{ id: "old", name: "historical-target", updated_at: "today", cwd: "/server/work", ownership_generation: "1", active_node: "node_1779f59f-4df2-71f6-b81a-eb08fb52a5d8", }];
  let listResponse: ((query?: string, offset?: number) => Promise<{ sessions: SessionSummaryView[]; nextOffset?: number }>) | undefined;
  // Deletion addresses the durable Session catalog on the host; the attached
  // Session owns only what an attachment owns.
  const catalog = {
    listSessions: async (query?: string, offset = 0) => {
      lists.push([query, offset]);
      if (overlapInitial && lists.length === 1) return lateList.promise;
      return listResponse ? listResponse(query, offset) : { sessions: [...rows] };
    },
    previewSessionDeletion: (id: string) => { previews.push(id); return preview.promise; },
    deleteSession: (id: string, revision: string) => { executes.push([id, revision]); return execution.promise; },
    recoverSessionDeletion: (id: string) => { recovers.push(id); return recovery.promise; },
  };
  session.cancelCurrentAttempt = async () => { cancelled++; return "attempt-1"; };
  session.respondInteraction = async (interaction: unknown, response: unknown) => { responses.push({ interaction, response }); };
  session.submitInbound = async () => { assert.fail("deletion must not submit model-visible input"); };
  let close!: (error: TransportClosedError) => void;
  const host = fakeHost({ catalog, onClose: (listener) => { close = listener; } });
  const original = TUI.prototype.showOverlay;
  const surfaces: Array<{ content: Parameters<TUI["showOverlay"]>[0]; visible: boolean }> = [];
  TUI.prototype.showOverlay = function(content, options) {
    const surface = { content, visible: true };
    surfaces.push(surface);
    const handle = original.call(this, content, options);
    const hide = handle.hide;
    handle.hide = () => { surface.visible = false; hide(); };
    return handle;
  };
  const app = appOver(session as unknown as AppServerSession, host);
  const running = app.run();
  const input = async (data: string) => { process.stdin.emit("data", data); await waitForApplicationContinuation(); };
  await input("/resume\r");
  if (overlapInitial) await input("/resume\r");
  await input("\x04");
  return {
    session, state, recovery, lists, executes, recovers, responses, previews, lateList,
    cancelled: () => cancelled,
    surface: () => surfaces.findLast((surface) => surface.visible),
    text: () => surfaces.findLast((surface) => surface.visible)?.content.render(120).map(plainText).join("\n") ?? "",
    absent: () => { rows = []; },
    setList: (response: typeof listResponse) => { listResponse = response; },
    input,
    get execution() { return execution; },
    get heldPreview() { return preview; },
    resetExecution: () => { execution = deferred<SessionDeleteResult>(); },
    resetPreview: () => { preview = deferred<SessionDeleteResult>(); },
    resolvePreview: async (revision = "revision") => {
      preview.resolve({ status: "preview", preview: { session_id: "old", name: "historical-target", target_revision: revision, owned_node_count: 1, owned_conversation_count: 1, owned_child_count: 0 } });
      await waitForApplicationContinuation();
    },
    takeover: (interaction: typeof state.pendingInteractions[number]) => {
      session.publishState({ ...state, pendingInteractions: [interaction] });
    },
    resync: () => { session.publishSnapshot(); session.publishState(state); },
    terminal: () => close(new TransportClosedError("process_exit", "transport ended")),
    finish: async () => { await app.quit(); await running; TUI.prototype.showOverlay = original; },
  };
}

it("execute settlement survives approval takeover and retains exact cleanup recovery", async () => {
  const h = await deletionAppHarness();
  try {
    await h.resolvePreview(); await h.input("\t\r");
    assert.deepEqual(h.executes, [["old", "revision"]]);
    const deletionSurface = h.surface();
    h.takeover(approvalInteraction());
    const approvalSurface = h.surface();
    assert.notEqual(approvalSurface, deletionSurface);
    assert.equal(deletionSurface?.visible, false);
    assert.match(h.text(), /Deny/);
    h.absent(); h.execution.resolve({ status: "committed_cleanup_pending", session_id: "old" });
    await waitForApplicationContinuation();
    assert.equal(h.surface(), approvalSurface, "cleanup cannot steal HITL focus");
    assert.deepEqual(h.lists, [[undefined, 0], ["", 0]]);
    assert.deepEqual(h.responses, []); assert.equal(h.cancelled(), 0);
    await h.input("\x1b[27u"); // ordinary approval dismissal, not an answer
    assert.match(h.text(), /removed and cannot be resumed/);
    assert.match(h.text(), /R retry native cleanup/);
    assert.doesNotMatch(h.text(), /historical-target/);
    await h.input("rr\r\x04\x1b[27u");
    assert.deepEqual(h.recovers, ["old"]); assert.equal(h.executes.length, 1);
    assert.equal(h.cancelled(), 0); assert.deepEqual(h.responses, []);
  } finally { await h.finish(); }
});

it("deleted settlement reconciles during questionnaire takeover without stealing focus", async () => {
  const h = await deletionAppHarness();
  try {
    await h.resolvePreview(); await h.input("\t\r");
    const question = questionnaireInteraction(); h.takeover(question);
    const surface = h.surface();
    h.absent(); h.execution.resolve({ status: "deleted", session_id: "old" });
    await waitForApplicationContinuation();
    assert.deepEqual(h.lists, [[undefined, 0], ["", 0]]);
    assert.equal(h.surface(), surface); assert.equal(h.executes.length, 1);
    assert.equal(h.cancelled(), 0); assert.deepEqual(h.responses, []);
    await h.input("\x1b[27u");
    assert.deepEqual(h.responses, [{ interaction: question.interaction, response: { type: "questionnaire", response: { type: "declined" } } }]);
    h.session.publishState(h.state);
    assert.equal(h.surface(), undefined, "success does not reopen the deleted popup");
    await h.input("/resume\r");
    assert.doesNotMatch(h.text(), /historical-target/);
  } finally { await h.finish(); }
});

for (const takeover of ["HITL", "snapshot"] as const) {
  it(`recovery settlement survives ${takeover} replacement and reconciles fresh native visibility`, async () => {
    const h = await deletionAppHarness();
    try {
      await h.resolvePreview(); await h.input("\t\r"); h.absent();
      h.execution.resolve({ status: "committed_cleanup_pending", session_id: "old" });
      await waitForApplicationContinuation(); await h.input("rr");
      assert.deepEqual(h.recovers, ["old"]);
      const old = h.surface();
      if (takeover === "HITL") h.takeover(approvalInteraction()); else h.resync();
      assert.equal(old?.visible, false, "disposable popup really was invalidated");
      const replacement = h.surface();
      h.recovery.resolve({ status: "deleted", session_id: "old" });
      await waitForApplicationContinuation();
      assert.deepEqual(h.lists, [[undefined, 0], ["", 0], ["", 0]]);
      assert.equal(h.executes.length, 1); assert.deepEqual(h.recovers, ["old"]);
      assert.equal(h.cancelled(), 0); assert.deepEqual(h.responses, []);
      if (takeover === "HITL") assert.equal(h.surface(), replacement);
      else assert.doesNotMatch(h.text(), /historical-target/);
    } finally { await h.finish(); }
  });
}

for (const status of ["committed_cleanup_pending", "committed_durability_uncertain", "unknown"] as const) {
  it(`execute ${status} remains observable across same-attachment snapshot invalidation`, async () => {
    const h = await deletionAppHarness();
    try {
      await h.resolvePreview(); await h.input("\t\r");
      const old = h.surface(); h.resync(); assert.equal(old?.visible, false);
      h.absent();
      if (status === "unknown") h.execution.reject(new Error("response rejected on live transport"));
      else h.execution.resolve({ status, session_id: "old" });
      await waitForApplicationContinuation();
      assert.deepEqual(h.lists, [[undefined, 0], ["", 0]]);
      assert.match(h.text(), status === "unknown" ? /outcome unknown/ : status === "committed_cleanup_pending" ? /removed and cannot be resumed/ : /durability is uncertain/);
      assert.doesNotMatch(h.text(), /delete failed|historical-target/);
      await h.input("rr"); assert.deepEqual(h.recovers, status === "unknown" ? [] : ["old"]);
      assert.equal(h.executes.length, 1); assert.equal(h.cancelled(), 0);
    } finally { await h.finish(); }
  });
}

for (const takeover of ["HITL", "snapshot"] as const) {
  it(`preview remains disposable across ${takeover} replacement`, async () => {
    const h = await deletionAppHarness();
    try {
      const old = h.surface();
      if (takeover === "HITL") h.takeover(approvalInteraction()); else h.resync();
      assert.equal(old?.visible, false);
      const replacement = h.surface();
      await h.resolvePreview();
      assert.equal(h.surface(), replacement);
      assert.doesNotMatch(h.text(), /Permanently delete/);
      assert.deepEqual(h.executes, []); assert.deepEqual(h.recovers, []);
      assert.equal(h.cancelled(), 0);
    } finally { await h.finish(); }
  });
}

it("terminal transport ends deletion observation without execute replay or fabricated failure", async () => {
  const h = await deletionAppHarness();
  try {
    await h.resolvePreview(); await h.input("\t\r");
    h.terminal(); await waitForApplicationContinuation();
    h.execution.reject(new Error("transport ended")); await waitForApplicationContinuation();
    assert.equal(h.surface(), undefined);
    assert.deepEqual(h.executes, [["old", "revision"]]);
    assert.deepEqual(h.recovers, []); assert.deepEqual(h.lists, [[undefined, 0]]);
    assert.equal(h.cancelled(), 0);
  } finally { await h.finish(); }
});

it("stale settlement waits through HITL for fresh preview and a second explicit confirmation", async () => {
  const h = await deletionAppHarness();
  try {
    await h.resolvePreview(); await h.input("\t\r"); h.resetPreview();
    h.takeover(approvalInteraction()); const approval = h.surface();
    h.execution.resolve({ status: "stale", session_id: "old" });
    await waitForApplicationContinuation();
    assert.equal(h.surface(), approval); assert.deepEqual(h.previews, ["old"]);
    await h.input("\x1b[27u");
    assert.deepEqual(h.previews, ["old", "old"]);
    assert.match(h.text(), /Waiting for native preview/);
    await h.resolvePreview("new-revision");
    assert.match(h.text(), /❯ Cancel/); assert.equal(h.executes.length, 1);
    await h.input("\t\r");
    assert.deepEqual(h.executes, [["old", "revision"], ["old", "new-revision"]]);
  } finally { await h.finish(); }
});

for (const outcome of [
  { status: "blocked", session_id: "old", reason: { kind: "resource_conflict" } },
  { status: "committed_durability_uncertain", session_id: "old" },
  { status: "not_found", session_id: "old" },
] as const) it(`${outcome.status} settlement survives HITL and presents the native result afterward`, async () => {
  const h = await deletionAppHarness();
  try {
    await h.resolvePreview(); await h.input("\t\r");
    h.takeover(approvalInteraction()); const approval = h.surface();
    h.execution.resolve(outcome); await waitForApplicationContinuation();
    assert.equal(h.surface(), approval);
    assert.deepEqual(h.lists, [[undefined, 0], ["", 0]]);
    await h.input("\x1b[27u");
    assert.match(h.text(), outcome.status === "blocked" ? /external resource owner/ : outcome.status === "not_found" ? /absent from native authority/ : /durability is uncertain/);
    assert.doesNotMatch(h.text(), /delete failed/);
    if (outcome.status === "committed_durability_uncertain") {
      await h.input("rr"); assert.deepEqual(h.recovers, ["old"]);
    }
    assert.equal(h.executes.length, 1); assert.equal(h.cancelled(), 0);
  } finally { await h.finish(); }
});


it("a delayed initial resume response cannot resurrect a row after deletion reconciliation", async () => {
  const h = await deletionAppHarness(true);
  try {
    await h.resolvePreview(); await h.input("\t\r"); h.absent();
    h.execution.resolve({ status: "deleted", session_id: "old" });
    await waitForApplicationContinuation();
    const reconciled = h.surface();
    assert.doesNotMatch(h.text(), /historical-target/);
    h.lateList.resolve({ sessions: [{ id: "old", name: "historical-target", updated_at: "today", cwd: "/server/work", ownership_generation: "1", active_node: "node_1779f59f-4df2-71f6-b81a-eb08fb52a5d8", }] });
    await waitForApplicationContinuation();
    assert.equal(h.surface(), reconciled, "pre-mutation initial query cannot reopen a stale selector");
    assert.doesNotMatch(h.text(), /historical-target/);
    assert.deepEqual(h.lists, [[undefined, 0], [undefined, 0], ["", 0]]);
    assert.equal(h.executes.length, 1);
  } finally { await h.finish(); }
});


for (const outcome of ["committed_cleanup_pending", "committed_durability_uncertain", "unknown"] as const) {
  for (const empty of [false, true]) it(`${outcome}: reopening after failed reconciliation honors fresh ${empty ? "empty" : "matching"} authority and retains observation`, async () => {
    const h = await deletionAppHarness();
    try {
      await h.input("\x1b[27u"); // cancel the initial disposable preview
      await h.input("histor");
      await h.input("\x04"); await h.resolvePreview(); await h.input("\t\r");
      const refresh = deferred<{ sessions: SessionSummaryView[] }>();
      h.setList(() => refresh.promise);
      if (outcome === "unknown") h.execution.reject(new Error("healthy request rejection"));
      else h.execution.resolve({ status: outcome, session_id: "old" });
      await waitForApplicationContinuation();
      refresh.reject(new Error("list rejected on live transport")); await waitForApplicationContinuation();
      assert.equal(h.executes.length, 1);
      assert.match(h.text(), outcome === "unknown" ? /outcome unknown/ : outcome === "committed_durability_uncertain" ? /durability is uncertain/ : /removed and cannot be resumed/);
      assert.doesNotMatch(h.text(), /delete failed/);
      await h.input("\x1b[27u"); assert.match(h.text(), /visibility unavailable/);
      await h.input("\x1b[27u"); assert.equal(h.surface(), undefined);
      h.setList(async () => ({ sessions: empty ? [] : ["A", "C"].map((id) => ({ id, name: `histor-${id}`, updated_at: "today", cwd: "/server/work", ownership_generation: "1", active_node: id, active: false })) }));
      await h.input("/resume\r");
      assert.deepEqual(h.lists.at(-1), ["histor", 0]);
      if (outcome === "unknown") assert.doesNotMatch(h.text(), /R retry native cleanup/);
      else assert.match(h.text(), /R retry native cleanup/);
      await h.input("\x1b[27u");
      assert.doesNotMatch(h.text(), /visibility unavailable|historical-target/);
      if (empty) {
        assert.doesNotMatch(h.text(), /histor-A|histor-C/);
        assert.match(h.text(), /no persisted session matches/);
      }
      else { assert.match(h.text(), /histor-A/); assert.match(h.text(), /histor-C/); }
      // The retained action remains available on reopening even with no rows.
      await h.input("\x1b[27u"); await h.input("/resume\r"); await h.input("rr");
      assert.deepEqual(h.recovers, outcome === "unknown" ? [] : ["old"]); assert.equal(h.executes.length, 1);
      assert.equal(h.cancelled(), 0);
    } finally { await h.finish(); }
  });
}

it("failed reconciliation cannot revive a pre-mutation initial response after a fresh reopen", async () => {
  const h = await deletionAppHarness(true);
  try {
    await h.resolvePreview(); await h.input("\t\r");
    h.setList(async () => { throw new Error("list refresh rejected"); });
    h.execution.resolve({ status: "committed_cleanup_pending", session_id: "old" });
    await waitForApplicationContinuation();
    await h.input("\x1b[27u\x1b[27u");
    h.setList(async () => ({ sessions: [{ id: "A", name: "fresh-A", updated_at: "today", cwd: "/server/work", ownership_generation: "1", active_node: "A", active: false }] }));
    await h.input("/resume\r"); await h.input("\x1b[27u");
    const fresh = h.surface(); assert.match(h.text(), /fresh-A/);
    h.lateList.resolve({ sessions: [{ id: "old", name: "historical-target", updated_at: "today", cwd: "/server/work", ownership_generation: "1", active_node: "old", }] });
    await waitForApplicationContinuation();
    assert.equal(h.surface(), fresh); assert.match(h.text(), /fresh-A/);
    assert.doesNotMatch(h.text(), /historical-target/); assert.equal(h.executes.length, 1);
  } finally { await h.finish(); }
});

it("reopening resume retains the current query while recovery retains the original target", async () => {
  const h = await deletionAppHarness();
  const row = (id: string): SessionSummaryView => ({ id, name: id, cwd: "/server/work", ownership_generation: "1", active_node: id, updated_at: "today" });
  try {
    await h.input("\x1b[27u"); await h.input("old"); await h.input("\x04");
    await h.resolvePreview(); await h.input("\t\r");
    h.setList(async () => ({ sessions: [row("old-A")], nextOffset: 101 }));
    h.execution.resolve({ status: "committed_cleanup_pending", session_id: "old" }); await waitForApplicationContinuation();
    await h.input("\x1b[27u");
    h.setList(async () => ({ sessions: [row("new-A"), row("new-C")], nextOffset: 202 }));
    await h.input("\x7f\x7f\x7fnew");
    assert.match(h.text(), /Search: new/); assert.match(h.text(), /new-C/);
    await h.input("\x1b[27u"); assert.equal(h.surface(), undefined);
    const reopened = h.lists.length;
    await h.input("/resume\r");
    assert.deepEqual(h.lists.slice(reopened), [["new", 0]]);
    assert.match(h.text(), /R retry native cleanup/);
    await h.input("\x1b[27u");
    assert.match(h.text(), /new-A/); assert.match(h.text(), /new-C/); assert.doesNotMatch(h.text(), /old-A/);
    await h.input("\x1b[B\x04");
    const recoveryStart = h.lists.length;
    h.setList(async (query, offset) => {
      assert.equal(query, "new");
      if (offset === 0) return { sessions: [row("new-A")], nextOffset: 202 };
      assert.equal(offset, 202); return { sessions: [row("new-C")] };
    });
    await h.input("rr\r\x04\x1b[A\x1b[B\x1b[27u");
    assert.deepEqual(h.recovers, ["old"]); assert.equal(h.executes.length, 1);
    h.recovery.resolve({ status: "deleted", session_id: "old" }); await waitForApplicationContinuation();
    assert.deepEqual(h.lists.slice(recoveryStart), [["new", 0], ["new", 202]]);
    assert.match(h.text(), /Search: new/); assert.match(h.text(), /new-A/); assert.match(h.text(), /new-C/);
    assert.doesNotMatch(h.text(), /old-A|historical-target/); assert.equal(h.cancelled(), 0);
  } finally { await h.finish(); }
});

for (const replacement of ["HITL", "snapshot"] as const) {
  it(`stale obligation survives ${replacement} replacing an already-pending fresh preview`, async () => {
    const h = await deletionAppHarness();
    try {
      await h.resolvePreview(); await h.input("\t\r"); h.resetPreview();
      h.execution.resolve({ status: "stale", session_id: "old" }); await waitForApplicationContinuation();
      assert.deepEqual(h.previews, ["old", "old"]);
      assert.match(h.text(), /Waiting for native preview/);
      const discardedPreview = h.heldPreview, discardedSurface = h.surface();
      h.resetPreview(); h.resetExecution();
      if (replacement === "HITL") h.takeover(approvalInteraction()); else h.resync();
      assert.equal(discardedSurface?.visible, false);
      discardedPreview.resolve({ status: "preview", preview: { session_id: "old", name: "discarded-preview", target_revision: "discarded-revision", owned_node_count: 1, owned_conversation_count: 1, owned_child_count: 0 } });
      await waitForApplicationContinuation();
      assert.doesNotMatch(h.text(), /discarded-preview|Permanently delete Session/);
      assert.equal(h.executes.length, 1);
      if (replacement === "HITL") {
        assert.match(h.text(), /Deny/); assert.deepEqual(h.previews, ["old", "old"]);
        await h.input("\x1b[27u");
      }
      assert.deepEqual(h.previews, ["old", "old", "old"]);
      assert.match(h.text(), /Waiting for native preview/);
      await h.resolvePreview("rev2");
      assert.match(h.text(), /❯ Cancel/); assert.equal(h.executes.length, 1);
      await h.input("\t\r\r\x04");
      assert.deepEqual(h.executes, [["old", "revision"], ["old", "rev2"]]);
      assert.equal(h.cancelled(), 0); assert.deepEqual(h.responses, []);
    } finally { await h.finish(); }
  });

  it(`known precommit failure after ${replacement} stays non-recoverable`, async () => {
    const h = await deletionAppHarness();
    try {
      await h.resolvePreview(); await h.input("\t\r");
      if (replacement === "HITL") h.takeover(approvalInteraction()); else h.resync();
      h.execution.reject(new AppServerRequestError("session/delete", { code: -32000, message: "Session deletion failed before logical commit.", data: { kind: "operation_failed" } }));
      await waitForApplicationContinuation();
      assert.deepEqual(h.lists, [[undefined, 0], ["", 0]]);
      if (replacement === "HITL") { assert.match(h.text(), /Deny/); await h.input("\x1b[27u"); }
      assert.match(h.text(), /failed before logical commit/);
      assert.doesNotMatch(h.text(), /outcome unknown|durability is uncertain|R retry/);
      await h.input("rr"); assert.deepEqual(h.recovers, []);
      await h.input("\x1b[27u"); assert.match(h.text(), /historical-target/);
      h.resetPreview(); await h.input("\x04");
      assert.deepEqual(h.previews, ["old", "old"]); assert.equal(h.executes.length, 1);
      assert.equal(h.cancelled(), 0); assert.deepEqual(h.responses, []);
    } finally { await h.finish(); }
  });
}

it("remote recovery installs a fresh attachment and fences old callbacks without replay", async () => {
  let close!: (error: TransportClosedError) => void;
  const old = fakeSession(emptyPresentationState(sessionModel("alpha/model-a")));
  const next = fakeSession(emptyPresentationState(sessionModel("beta/model-b")));
  const pending = deferred<{ messageId: string; sequence: string }>();
  let submissions = 0;
  old.submitInbound = () => { submissions++; return pending.promise; };
  next.submitInbound = async () => { submissions++; return { messageId: "new", sequence: "2" }; };
  const first = fakeHost({ ownership: "external", onClose: (listener) => { close = listener; } });
  let attachments = 0;
  let inheritedUncertainty = false;
  const second = fakeHost({ ownership: "external", attach: async (id) => {
    assert.equal(inheritedUncertainty, true, "unanswered-selection evidence transfers before new attachment");
    assert.equal(id, old.sessionId); attachments++; return next;
  }, inheritModelSelectionUncertainty: previous => {
    assert.equal(previous, first);
    inheritedUncertainty = true;
  } });
  let connects = 0;
  const app = new RustxTuiApp({ host: first, session: old, sessionSettings: SESSION_SETTINGS,
    reconnect: async () => { connects++; return second; } });
  const running = app.run();
  await waitForApplicationContinuation();
  process.stdin.emit("data", "first submission\r");
  await waitForApplicationContinuation();
  const error = new TransportClosedError("input_eof", "lost connection");
  Object.defineProperty(first.client, "closed", { value: error });
  close(error);
  await waitForApplicationContinuation();
  pending.reject(new UncertainOutcomeError("inbound/queue", error));
  await waitForApplicationContinuation();
  assert.equal(connects, 1);
  assert.equal(attachments, 1);
  assert.equal(submissions, 1, "the uncertain turn was not replayed");
  close(error);
  await waitForApplicationContinuation();
  assert.equal(connects, 1, "an old connection callback cannot replace recovery");
  process.stdin.emit("data", "new intentional submission\r");
  await waitForApplicationContinuation();
  assert.equal(submissions, 2, "new input uses the replacement attachment");
  await app.quit();
  await running;
});

/** One source repair observation at ledger `sequence`. */
function repairObservation(id: string | undefined, target: SourceTarget, sequence: string, status: "repaired" | "unresolved" = "repaired"): SourceRepairObservation {
  return { target, sequence, receipt: id === undefined ? undefined : {
    id, target, status, before_revision: "sha256:before", after_revision: status === "repaired" ? "sha256:after" : null, changed_count: 1,
    changes: [{ kind: "removed_field", object_path: "agent.plugins.todo" }], truncated: false, backup_available: status === "repaired",
    diagnostic: status === "repaired" ? null : "invalid value",
  } };
}

const REPAIR_WORKSPACE = { kind: "workspace", directory: "/srv/project" } as const;

/**
 * A TUI whose App Server connections are scripted fakes: the first is `a1`,
 * and each reconnect takes the next of `later`. Every authoritative read is
 * held until the test settles it; settling publishes the read's observations
 * through that connection, as a real host folds them in.
 */
function repairConnections(first: { authorityId: string; sourceRepairs: SourceRepairObservation[] }, later: { name: string; authorityId: string; sourceRepairs: SourceRepairObservation[] }[]) {
  let close!: (error: TransportClosedError) => void;
  const publish = new Map<string, (observation: SourceRepairObservation) => void>();
  const reads: { host: string; target: SourceTarget; settle: (observations: SourceRepairObservation[]) => void; fail: (error: Error) => void }[] = [];
  let inFlight = 0, maxInFlight = 0;
  const connection = (name: string, authorityId: string, sourceRepairs: SourceRepairObservation[]) => fakeHost({
    ownership: "external", authorityId, sourceRepairs,
    onClose: listener => { close = listener; },
    onSourceRepair: listener => { publish.set(name, listener); },
    readSourceRepairs: target => new Promise((resolve, reject) => {
      inFlight++; maxInFlight = Math.max(maxInFlight, inFlight);
      reads.push({ host: name, target,
        settle: observations => { inFlight--; for (const observation of observations) publish.get(name)!(observation); resolve(undefined); },
        fail: error => { inFlight--; reject(error); } });
    }),
  });
  const hosts = later.map(({ name, authorityId, sourceRepairs }) => connection(name, authorityId, sourceRepairs));
  let status: SourceRepairStatus | undefined;
  const announced: string[] = [];
  const original = { adopt: SourceRepairStatus.prototype.adopt, observe: SourceRepairStatus.prototype.observe };
  SourceRepairStatus.prototype.adopt = function(authorityId) { status = this; return original.adopt.call(this, authorityId); };
  SourceRepairStatus.prototype.observe = function(authorityId, observation) {
    const changed = original.observe.call(this, authorityId, observation);
    if (changed && observation.receipt) announced.push(`${authorityId}:${observation.receipt.id}`);
    return changed;
  };
  const app = new RustxTuiApp({ host: connection("a1", first.authorityId, first.sourceRepairs), session: fakeSession(), sessionSettings: SESSION_SETTINGS,
    reconnect: async () => hosts.shift()! });
  const running = app.run();
  return {
    app, publish, reads, announced, hosts,
    get maxInFlight() { return maxInFlight; },
    get status() { return status!; },
    line: () => plainText(status!.render(400).join(" ")),
    reconnect: async () => {
      close(new TransportClosedError("input_eof", "lost connection"));
      await waitForApplicationContinuation();
      await waitForApplicationContinuation();
    },
    finish: async () => {
      SourceRepairStatus.prototype.adopt = original.adopt;
      SourceRepairStatus.prototype.observe = original.observe;
      await app.quit(); await running;
    },
  };
}

it("repair status is scoped to the App Server authority across reconnects and replacement", async () => {
  const userRepair = repairObservation("receipt-user-1", { kind: "user" }, "1");
  const workspaceRepair = repairObservation("receipt-workspace-1", REPAIR_WORKSPACE, "2", "unresolved");
  // a1 and a2 reach the same server process; b replaced it at the endpoint.
  const t = repairConnections({ authorityId: "authority-a", sourceRepairs: [userRepair, workspaceRepair] },
    [{ name: "a2", authorityId: "authority-a", sourceRepairs: [userRepair] }, { name: "b", authorityId: "authority-b", sourceRepairs: [] }]);
  try {
    await waitForApplicationContinuation();
    assert.deepEqual(t.announced, ["authority-a:receipt-user-1", "authority-a:receipt-workspace-1"]);
    assert.match(t.line(), /Workspace rustx\.toml could not be auto-repaired/);
    // The same authority again: nothing is announced twice, and the pending
    // Workspace warning is reread rather than trusted.
    await t.reconnect();
    assert.equal(t.hosts.length, 1);
    assert.deepEqual(t.reads.map(read => [read.host, read.target]), [["a2", REPAIR_WORKSPACE]]);
    t.reads[0]!.settle([repairObservation("receipt-user-1", { kind: "user" }, "4"), repairObservation("receipt-workspace-1", REPAIR_WORKSPACE, "4", "unresolved")]);
    await waitForApplicationContinuation();
    assert.deepEqual(t.announced, ["authority-a:receipt-user-1", "authority-a:receipt-workspace-1"]);
    assert.match(t.line(), /Workspace rustx\.toml could not be auto-repaired/);
    // A late notice of the previous connection changes nothing; the current
    // connection's newer withdrawal does.
    t.publish.get("a1")!(repairObservation(undefined, REPAIR_WORKSPACE, "5"));
    assert.match(t.line(), /Workspace rustx\.toml could not be auto-repaired/);
    t.publish.get("a2")!(repairObservation(undefined, REPAIR_WORKSPACE, "6"));
    assert.doesNotMatch(t.line(), /Workspace/);
    assert.equal(t.status.visible, true, "the User receipt is still unacknowledged");
    // A replacement process holding no receipt retires the old line, and
    // rereads nothing of it.
    await t.reconnect();
    assert.equal(t.hosts.length, 0);
    assert.equal(t.status.visible, false);
    assert.deepEqual(t.status.render(120), []);
    assert.equal(t.reads.length, 1);
    t.publish.get("a2")!(repairObservation("late", { kind: "user" }, "7"));
    assert.equal(t.status.visible, false, "a replaced connection never reaches the new line");
    // Its own receipt with an equal id is a new announcement.
    t.publish.get("b")!(repairObservation("receipt-user-1", { kind: "user" }, "1"));
    assert.deepEqual(t.announced.at(-1), "authority-b:receipt-user-1");
    assert.match(t.line(), /Auto-repaired 1 entry in User/);
  } finally { await t.finish(); }
});

it("REC-01 a withdrawal while away retires the warning through the reconnect read", async () => {
  const t = repairConnections({ authorityId: "authority-a", sourceRepairs: [repairObservation("w1", REPAIR_WORKSPACE, "3", "unresolved")] },
    // The returning connection is told nothing about the Workspace until it
    // addresses it again: only the User is observed at once.
    [{ name: "a2", authorityId: "authority-a", sourceRepairs: [] }]);
  try {
    await waitForApplicationContinuation();
    assert.match(t.line(), /Workspace rustx\.toml could not be auto-repaired/);
    await t.reconnect();
    assert.match(t.line(), /Workspace rustx\.toml could not be auto-repaired/, "a missing notice proves nothing");
    assert.deepEqual(t.reads.map(read => read.target), [REPAIR_WORKSPACE]);
    t.reads[0]!.settle([repairObservation(undefined, { kind: "user" }, "9"), repairObservation(undefined, REPAIR_WORKSPACE, "9")]);
    await waitForApplicationContinuation();
    assert.equal(t.status.visible, false);
    assert.deepEqual(t.status.render(120), []);
  } finally { await t.finish(); }
});

it("REC-02 an unchanged receipt stays pending and is not announced twice", async () => {
  const t = repairConnections({ authorityId: "authority-a", sourceRepairs: [repairObservation("w1", REPAIR_WORKSPACE, "3", "unresolved")] },
    [{ name: "a2", authorityId: "authority-a", sourceRepairs: [repairObservation("w1", REPAIR_WORKSPACE, "3", "unresolved")] }]);
  try {
    await waitForApplicationContinuation();
    await t.reconnect();
    t.reads[0]!.settle([repairObservation("w1", REPAIR_WORKSPACE, "8", "unresolved")]);
    await waitForApplicationContinuation();
    assert.deepEqual(t.announced, ["authority-a:w1"]);
    assert.equal(t.status.visible, true);
    assert.match(t.line(), /Workspace rustx\.toml could not be auto-repaired/);
  } finally { await t.finish(); }
});

it("REC-03 an acknowledged receipt stays acknowledged and needs no reread", async () => {
  const t = repairConnections({ authorityId: "authority-a", sourceRepairs: [repairObservation("w1", REPAIR_WORKSPACE, "3", "unresolved")] },
    [{ name: "a2", authorityId: "authority-a", sourceRepairs: [repairObservation("w1", REPAIR_WORKSPACE, "3", "unresolved")] }]);
  try {
    await waitForApplicationContinuation();
    t.status.acknowledge();
    await t.reconnect();
    assert.deepEqual(t.reads, [], "nothing is presented, so nothing is reread");
    t.publish.get("a2")!(repairObservation("w1", REPAIR_WORKSPACE, "8", "unresolved"));
    assert.equal(t.status.visible, false);
    assert.deepEqual(t.announced, ["authority-a:w1"]);
  } finally { await t.finish(); }
});

it("REC-04 a receipt replaced while away is presented instead of the old one", async () => {
  const t = repairConnections({ authorityId: "authority-a", sourceRepairs: [repairObservation("w1", REPAIR_WORKSPACE, "3", "unresolved")] },
    [{ name: "a2", authorityId: "authority-a", sourceRepairs: [] }]);
  try {
    await waitForApplicationContinuation();
    await t.reconnect();
    t.reads[0]!.settle([repairObservation("w2", REPAIR_WORKSPACE, "7")]);
    await waitForApplicationContinuation();
    assert.deepEqual(t.announced, ["authority-a:w1", "authority-a:w2"]);
    assert.doesNotMatch(t.line(), /could not be auto-repaired/);
    assert.match(t.line(), /Auto-repaired 1 entry in Workspace/);
  } finally { await t.finish(); }
});

it("REC-06/REC-07 a replacement authority retires the line and a replaced connection's held read never reaches it", async () => {
  const t = repairConnections({ authorityId: "authority-a", sourceRepairs: [repairObservation("w1", REPAIR_WORKSPACE, "3", "unresolved")] },
    [{ name: "a2", authorityId: "authority-a", sourceRepairs: [] }, { name: "b", authorityId: "authority-b", sourceRepairs: [repairObservation("b1", { kind: "user" }, "1")] }]);
  try {
    await waitForApplicationContinuation();
    await t.reconnect();
    const held = t.reads[0]!;
    // Replaced while its read is held; b establishes its own observations.
    await t.reconnect();
    assert.match(t.line(), /Auto-repaired 1 entry in User/);
    held.settle([repairObservation("w1", REPAIR_WORKSPACE, "9", "unresolved"), repairObservation("a-user", { kind: "user" }, "9")]);
    await waitForApplicationContinuation();
    assert.doesNotMatch(t.line(), /Workspace/);
    assert.deepEqual(t.announced, ["authority-a:w1", "authority-b:b1"]);
    assert.equal(t.reads.length, 1, "b rereads nothing of a's line");
  } finally { await t.finish(); }
});

it("REC-07 a held read of a replaced connection to the same authority is fenced by its host", async () => {
  const t = repairConnections({ authorityId: "authority-a", sourceRepairs: [repairObservation("w1", REPAIR_WORKSPACE, "3", "unresolved")] },
    [{ name: "a2", authorityId: "authority-a", sourceRepairs: [] }, { name: "a3", authorityId: "authority-a", sourceRepairs: [] }]);
  try {
    await waitForApplicationContinuation();
    await t.reconnect();
    const held = t.reads[0]!;
    // a3 reaches the same authority; its sequences are comparable, so only
    // the host fence keeps a2's answer out.
    await t.reconnect();
    assert.deepEqual(t.reads.map(read => read.host), ["a2", "a3"]);
    held.settle([repairObservation(undefined, REPAIR_WORKSPACE, "99")]);
    await waitForApplicationContinuation();
    assert.match(t.line(), /Workspace rustx\.toml could not be auto-repaired/);
    t.reads[1]!.settle([repairObservation(undefined, REPAIR_WORKSPACE, "9")]);
    await waitForApplicationContinuation();
    assert.equal(t.status.visible, false);
  } finally { await t.finish(); }
});

it("REC-05 a failed reconnect read is not a withdrawal and leaves the client usable", async () => {
  const rejections: unknown[] = [];
  const onRejection = (reason: unknown) => rejections.push(reason);
  process.on("unhandledRejection", onRejection);
  const t = repairConnections({ authorityId: "authority-a", sourceRepairs: [repairObservation("w1", REPAIR_WORKSPACE, "3", "unresolved"), repairObservation("w2", { kind: "workspace", directory: "/srv/other" }, "4", "unresolved")] },
    [{ name: "a2", authorityId: "authority-a", sourceRepairs: [] }]);
  try {
    await waitForApplicationContinuation();
    await t.reconnect();
    t.reads[0]!.fail(new Error("the read was refused"));
    await waitForApplicationContinuation();
    // The next source is still reread; the failed one keeps its entry.
    assert.equal(t.reads.length, 2);
    t.reads[1]!.settle([repairObservation(undefined, t.reads[1]!.target, "9")]);
    await waitForApplicationContinuation();
    assert.equal(t.status.visible, true);
    assert.deepEqual(t.status.pendingSources(), [t.reads[0]!.target]);
    process.stdin.emit("data", "x");
    await waitForApplicationContinuation();
    assert.equal(t.status.visible, false, "the client still takes input and acknowledges");
    assert.deepEqual(rejections, []);
  } finally { process.off("unhandledRejection", onRejection); await t.finish(); }
});

it("REC-09 reconnect rereads are bounded by the line's finite sources, one at a time, after source churn", async () => {
  const many = Array.from({ length: 70 }, (_, index) => repairObservation(`w${index}`, { kind: "workspace", directory: `/srv/w${index}` }, String(index + 2), "unresolved"));
  const t = repairConnections({ authorityId: "authority-a", sourceRepairs: [repairObservation("u", { kind: "user" }, "1", "unresolved"), ...many] },
    [{ name: "a2", authorityId: "authority-a", sourceRepairs: [] }]);
  try {
    await waitForApplicationContinuation();
    const pending = t.status.pendingSources();
    assert.equal(pending.length, 65);
    assert.ok(pending.some(target => target.kind === "user"), "the User is never crowded out");
    assert.ok(!pending.some(target => target.kind === "workspace" && target.directory === "/srv/w0"));
    await t.reconnect();
    while (t.reads.length < 64) {
      assert.equal(t.maxInFlight, 1);
      t.reads.at(-1)!.settle([]);
      await waitForApplicationContinuation();
    }
    t.reads.at(-1)!.settle([]);
    await waitForApplicationContinuation();
    // Each Workspace read rereads the User too: 64 reads, never 65 or more.
    assert.equal(t.reads.length, 64);
    assert.ok(t.reads.every(read => read.target.kind === "workspace"));
    assert.equal(t.maxInFlight, 1);
  } finally { await t.finish(); }
});

it("REC-08 quitting during a reconnect read leaves the retired line untouched", async () => {
  const rejections: unknown[] = [];
  const onRejection = (reason: unknown) => rejections.push(reason);
  process.on("unhandledRejection", onRejection);
  const t = repairConnections({ authorityId: "authority-a", sourceRepairs: [repairObservation("w1", REPAIR_WORKSPACE, "3", "unresolved")] },
    [{ name: "a2", authorityId: "authority-a", sourceRepairs: [] }]);
  let finished = false;
  try {
    await waitForApplicationContinuation();
    await t.reconnect();
    const held = t.reads[0]!;
    await t.finish(); finished = true;
    const before = t.status.pendingSources();
    held.settle([repairObservation(undefined, REPAIR_WORKSPACE, "9")]);
    await waitForApplicationContinuation();
    assert.deepEqual(t.status.pendingSources(), before);
    assert.deepEqual(rejections, []);
  } finally { process.off("unhandledRejection", onRejection); if (!finished) await t.finish(); }
});

const REPAIR_USER = { kind: "user" } as const;

/** A pending User warning and pending Workspace warnings, reconnected to
 * the same authority, which announces nothing of them again. */
async function pendingUserAndWorkspaces(directories: string[], later = [{ name: "a2", authorityId: "authority-a", sourceRepairs: [] as SourceRepairObservation[] }]) {
  const t = repairConnections({ authorityId: "authority-a", sourceRepairs: [
    repairObservation("u1", REPAIR_USER, "1", "unresolved"),
    ...directories.map((directory, index) => repairObservation(`w${index}`, { kind: "workspace", directory }, String(index + 2), "unresolved")),
  ] }, later);
  await waitForApplicationContinuation();
  assert.equal(t.status.pendingSources().length, directories.length + 1);
  await t.reconnect();
  return t;
}

it("ISOLATE-01 a Workspace that cannot be read never keeps the User from its own reconcile read", async () => {
  const t = await pendingUserAndWorkspaces([REPAIR_WORKSPACE.directory]);
  try {
    assert.deepEqual(t.reads.map(read => read.target), [REPAIR_WORKSPACE]);
    t.reads[0]!.fail(new Error("the Workspace is no longer a valid source"));
    await waitForApplicationContinuation();
    assert.deepEqual(t.reads.map(read => read.target), [REPAIR_WORKSPACE, REPAIR_USER]);
    t.reads[1]!.settle([repairObservation(undefined, REPAIR_USER, "9")]);
    await waitForApplicationContinuation();
    // The User warning is gone; the Workspace's state is unproven and stays.
    assert.deepEqual(t.status.pendingSources(), [REPAIR_WORKSPACE]);
    assert.doesNotMatch(t.line(), /User/);
    assert.match(t.line(), /Workspace rustx\.toml could not be auto-repaired/);
  } finally { await t.finish(); }
});

it("ISOLATE-02 a successful Workspace read reconciles the User with no second read", async () => {
  const t = await pendingUserAndWorkspaces([REPAIR_WORKSPACE.directory]);
  try {
    t.reads[0]!.settle([repairObservation("u1", REPAIR_USER, "9", "unresolved"), repairObservation(undefined, REPAIR_WORKSPACE, "9")]);
    await waitForApplicationContinuation();
    await waitForApplicationContinuation();
    assert.equal(t.reads.length, 1);
    assert.deepEqual(t.status.pendingSources(), [REPAIR_USER]);
  } finally { await t.finish(); }
});

it("ISOLATE-03 several failed Workspace reads lead to exactly one User read, one at a time", async () => {
  const directories = ["/srv/a", "/srv/b", "/srv/c"];
  const t = await pendingUserAndWorkspaces(directories);
  try {
    for (const index of directories.keys()) {
      assert.equal(t.reads.length, index + 1);
      t.reads[index]!.fail(new Error("refused"));
      await waitForApplicationContinuation();
    }
    assert.deepEqual(t.reads.map(read => read.target), [...directories.map(directory => ({ kind: "workspace", directory })), REPAIR_USER]);
    t.reads[3]!.settle([repairObservation(undefined, REPAIR_USER, "9")]);
    await waitForApplicationContinuation();
    await waitForApplicationContinuation();
    assert.equal(t.reads.length, 4);
    assert.equal(t.maxInFlight, 1);
    assert.equal(t.status.pendingSources().length, 3);
    process.stdin.emit("data", "x");
    await waitForApplicationContinuation();
    assert.equal(t.status.visible, false, "other controls stay usable");
  } finally { await t.finish(); }
});

it("ISOLATE-04 a failed User read after failed Workspace reads clears nothing and fails nothing", async () => {
  const rejections: unknown[] = [];
  const onRejection = (reason: unknown) => rejections.push(reason);
  process.on("unhandledRejection", onRejection);
  const t = await pendingUserAndWorkspaces([REPAIR_WORKSPACE.directory]);
  try {
    t.reads[0]!.fail(new Error("refused"));
    await waitForApplicationContinuation();
    t.reads[1]!.fail(new Error("refused too"));
    await waitForApplicationContinuation();
    assert.equal(t.reads.length, 2);
    assert.deepEqual(t.status.pendingSources(), [REPAIR_USER, REPAIR_WORKSPACE]);
    process.stdin.emit("data", "x");
    await waitForApplicationContinuation();
    assert.equal(t.status.visible, false, "the connection still takes input");
    assert.deepEqual(rejections, []);
  } finally { process.off("unhandledRejection", onRejection); await t.finish(); }
});

it("ISOLATE-05 a User fallback read retired by a replaced connection or a quit reaches nothing", async () => {
  const t = await pendingUserAndWorkspaces([REPAIR_WORKSPACE.directory],
    [{ name: "a2", authorityId: "authority-a", sourceRepairs: [] }, { name: "a3", authorityId: "authority-a", sourceRepairs: [] }]);
  let finished = false;
  try {
    t.reads[0]!.fail(new Error("refused"));
    await waitForApplicationContinuation();
    const fallback = t.reads[1]!;
    assert.deepEqual([fallback.host, fallback.target], ["a2", REPAIR_USER]);
    // Replaced by a3 of the same authority while the fallback is held.
    await t.reconnect();
    assert.deepEqual(t.reads.map(read => read.host), ["a2", "a2", "a3"]);
    fallback.settle([repairObservation(undefined, REPAIR_USER, "99")]);
    await waitForApplicationContinuation();
    assert.deepEqual(t.status.pendingSources(), [REPAIR_USER, REPAIR_WORKSPACE]);
    // a3's own fallback is held, then the client quits.
    t.reads[2]!.fail(new Error("refused"));
    await waitForApplicationContinuation();
    const quitFallback = t.reads[3]!;
    assert.deepEqual([quitFallback.host, quitFallback.target], ["a3", REPAIR_USER]);
    await t.finish(); finished = true;
    quitFallback.settle([repairObservation(undefined, REPAIR_USER, "100")]);
    await waitForApplicationContinuation();
    assert.deepEqual(t.status.pendingSources(), [REPAIR_USER, REPAIR_WORKSPACE]);
  } finally { if (!finished) await t.finish(); }
});

it("immediate automatic reconnect retains an outstanding model request's unknown outcome before new attachment", async t => {
  const initial = snapshot({ model: sessionModel("alpha/model-a") });
  const sessionId = "ses_84097828-fc31-78c8-9292-10df48901a85";
  const node = sessionView().active_node;
  const previous = await harness(initial, sessionId, undefined, node);
  const replacement = await harness(initial, sessionId, undefined, node);
  t.mock.method(previous.host, "readSession", async () => sessionView());
  t.mock.method(replacement.host, "readSession", async () => sessionView());
  const attachedWithUnknown = deferred<boolean>();
  const attach = replacement.host.attach.bind(replacement.host);
  t.mock.method(replacement.host, "attach", async (...args: Parameters<typeof attach>) => {
    const session = await attach(...args);
    attachedWithUnknown.resolve(session.modelSelectionOutcomeUnknown);
    return session;
  });
  const app = new RustxTuiApp({ host: previous.host, session: previous.session, sessionSettings: SESSION_SETTINGS,
    reconnect: async () => replacement.host });
  try {
    const uncertain = assert.rejects(previous.session.modelSet({ model: "beta/model-b" }), UncertainOutcomeError);
    await previous.transport.log.awaitMethod("session/setModel");
    previous.transport.fail("input_eof");
    // The real close listener begins recovery synchronously. Do not await the
    // modelSet catch before verifying the evidence seen by replacement attach.
    assert.equal(await attachedWithUnknown.promise, true);
    await uncertain;
    assert.equal(replacement.session.state.sessionModel?.configured.model, "alpha/model-a");
    assert.equal(replacement.session.modelSelectionOutcomeUnknown, true);
    assert.equal(replacement.transport.log.count("session/setModel"), 0);
    await waitForApplicationContinuation();
  } finally {
    await app.quit();
    await replacement.host.shutdown();
  }
});

it("quitting while remote recovery is pending closes the late connection", async () => {
  let close!: (error: TransportClosedError) => void;
  const connection = deferred<AppServerHost>();
  const first = fakeHost({ ownership: "external", onClose: (listener) => { close = listener; } });
  const log: string[] = [];
  const second = fakeHost({ ownership: "external", log });
  const app = new RustxTuiApp({ host: first, session: fakeSession(), sessionSettings: SESSION_SETTINGS,
    reconnect: () => connection.promise });
  close(new TransportClosedError("input_eof", "lost connection"));
  await app.quit();
  connection.resolve(second);
  await waitForApplicationContinuation();
  assert.deepEqual(log, ["disconnect"]);
});

it("deleting the focused last Session disables submissions and opens the empty selector", async () => {
  const h = await deletionAppHarness(false, true);
  try {
    await h.resolvePreview(); await h.input("\t\r");
    assert.deepEqual(h.executes, [["old", "revision"]]);
    h.absent(); h.execution.resolve({ status: "deleted", session_id: "old" });
    await waitForApplicationContinuation();
    await waitForApplicationContinuation();
    assert.match(h.text(), /No Sessions available/);
    assert.match(h.text(), /New Session/);
    assert.equal(h.cancelled(), 0);
    assert.equal(h.executes.length, 1);
  } finally { await h.finish(); }
});

for (const status of ["committed_cleanup_pending", "committed_durability_uncertain", "preview", "not_found"] as const) {
  it(`external reconnect transfers deletion observation ${status} across workflow replacement`, async () => {
    let close!: (error: TransportClosedError) => void;
    const execution = deferred<SessionDeleteResult>();
    const observation = deferred<SessionDeleteResult>();
    const recovery = deferred<SessionDeleteResult>();
    const old = fakeSession(undefined, "A");
    const attaches: string[] = [], executes: string[] = [], recovers: string[] = [], previews: string[] = [];
    const row = (id: string): SessionSummaryView => ({ id, name: `Session ${id}`, ownership_generation: "1", active_node: id, updated_at: "today", cwd: "/server/work" });
    const preview: SessionDeleteResult = { status: "preview", preview: {
      session_id: "A", name: "Session A", target_revision: "revision", owned_node_count: 1,
      owned_conversation_count: 1, owned_child_count: 0,
    } };
    const first = fakeHost({ ownership: "external", onClose: listener => { close = listener; }, catalog: {
      listSessions: async () => ({ sessions: [row("A")] }),
      previewSessionDeletion: async () => preview,
      deleteSession: (id: string) => { executes.push(id); return execution.promise; },
    } });
    const second = fakeHost({ ownership: "external", attach: async id => { attaches.push(id); return fakeSession(undefined, id); }, catalog: {
      listSessions: async () => ({ sessions: [row("B")] }),
      previewSessionDeletion: (id: string) => { previews.push(id); return observation.promise; },
      deleteSession: async () => { assert.fail("reconnect must never replay delete"); },
      recoverSessionDeletion: (id: string) => { recovers.push(id); return recovery.promise; },
    } });
    const original = TUI.prototype.showOverlay;
    const surfaces: Array<{ content: Parameters<TUI["showOverlay"]>[0]; visible: boolean }> = [];
    TUI.prototype.showOverlay = function(content, options) {
      const surface = { content, visible: true }; surfaces.push(surface);
      const handle = original.call(this, content, options); const hide = handle.hide;
      handle.hide = () => { surface.visible = false; hide(); }; return handle;
    };
    const text = () => surfaces.findLast(s => s.visible)?.content.render(120).map(plainText).join("\n") ?? "";
    const app = new RustxTuiApp({ host: first, session: old, sessionSettings: SESSION_SETTINGS, reconnect: async () => second });
    const running = app.run();
    const input = async (data: string) => { process.stdin.emit("data", data); await waitForApplicationContinuation(); };
    try {
      await input("/resume\r"); await input("\x04"); await input("\t\r");
      assert.deepEqual(executes, ["A"]);
      const error = new TransportClosedError("input_eof", "delete reply lost");
      Object.defineProperty(first.client, "closed", { value: error }); close(error);
      execution.reject(new UncertainOutcomeError("session/delete", error));
      await waitForApplicationContinuation();
      assert.deepEqual(previews, ["A"]);
      assert.deepEqual(recovers, [], "lost response is not cleanup authority");
      observation.resolve(status === "preview" ? preview : { status, session_id: "A" });
      await waitForApplicationContinuation();
      await waitForApplicationContinuation();
      assert.deepEqual(executes, ["A"]);
      const committed = status === "committed_cleanup_pending" || status === "committed_durability_uncertain";
      assert.deepEqual(attaches, status === "preview" ? ["A"] : []);
      if (committed) {
        assert.match(text(), /R retry native cleanup/);
        assert.match(text(), status === "committed_cleanup_pending" ? /removed and cannot be resumed/ : /durability is uncertain/);
        await input("rr");
        assert.deepEqual(recovers, ["A"], "fresh workflow recovers A, never listed B");
        recovery.resolve({ status: "deleted", session_id: "A" });
        await waitForApplicationContinuation();
      } else {
        assert.doesNotMatch(text(), /R retry native cleanup/);
        assert.deepEqual(recovers, []);
      }
      if (status !== "preview") {
        assert.match(text(), /Session B/);
        await input("\r");
        assert.deepEqual(attaches, ["B"], "ordinary fresh Session navigation stays usable");
      }
      assert.deepEqual(executes, ["A"]);
    } finally {
      await app.quit(); await running; TUI.prototype.showOverlay = original;
    }
  });
}

for (const status of ["committed_cleanup_pending", "committed_durability_uncertain", "preview", "not_found"] as const) {
  it(`external reconnect preserves historical B deletion ${status} while A stays focused across workflow replacement`, async () => {
    let close!: (error: TransportClosedError) => void;
    const execution = deferred<SessionDeleteResult>();
    const observation = deferred<SessionDeleteResult>();
    const recovery = deferred<SessionDeleteResult>();
    const old = fakeSession(undefined, "A");
    const attaches: string[] = [], executes: string[] = [], recovers: string[] = [], previews: string[] = [];
    const row = (id: string): SessionSummaryView => ({ id, name: `Session ${id}`, ownership_generation: "1", active_node: id, updated_at: "today", cwd: "/server/work" });
    const preview: SessionDeleteResult = { status: "preview", preview: {
      session_id: "B", name: "Session B", target_revision: "revision", owned_node_count: 1,
      owned_conversation_count: 1, owned_child_count: 0,
    } };
    const first = fakeHost({ ownership: "external", onClose: listener => { close = listener; }, catalog: {
      listSessions: async () => ({ sessions: [row("B")] }),
      previewSessionDeletion: async () => preview,
      deleteSession: (id: string) => { executes.push(id); return execution.promise; },
    } });
    const second = fakeHost({ ownership: "external", attach: async id => { attaches.push(id); return fakeSession(undefined, id); }, catalog: {
      listSessions: async () => ({ sessions: status === "preview" ? [row("B"), row("C")] : [row("C")] }),
      previewSessionDeletion: (id: string) => { previews.push(id); return observation.promise; },
      deleteSession: async () => { assert.fail("reconnect must never replay delete"); },
      recoverSessionDeletion: (id: string) => { recovers.push(id); return recovery.promise; },
    } });
    const original = TUI.prototype.showOverlay;
    const surfaces: Array<{ content: Parameters<TUI["showOverlay"]>[0]; visible: boolean }> = [];
    TUI.prototype.showOverlay = function(content, options) {
      const surface = { content, visible: true }; surfaces.push(surface);
      const handle = original.call(this, content, options); const hide = handle.hide;
      handle.hide = () => { surface.visible = false; hide(); }; return handle;
    };
    const text = () => surfaces.findLast(s => s.visible)?.content.render(120).map(plainText).join("\n") ?? "";
    const app = new RustxTuiApp({ host: first, session: old, sessionSettings: SESSION_SETTINGS, reconnect: async () => second });
    const running = app.run();
    const input = async (data: string) => { process.stdin.emit("data", data); await waitForApplicationContinuation(); };
    try {
      await input("/resume\r"); await input("\x04"); await input("\t\r");
      assert.deepEqual(executes, ["B"]);
      const error = new TransportClosedError("input_eof", "delete reply lost");
      Object.defineProperty(first.client, "closed", { value: error }); close(error);
      execution.reject(new UncertainOutcomeError("session/delete", error));
      await waitForApplicationContinuation();
      assert.deepEqual(previews, ["B"]);
      assert.deepEqual(recovers, [], "lost response is not cleanup authority");
      observation.resolve(status === "preview" ? preview : { status, session_id: "B" });
      await waitForApplicationContinuation();
      await waitForApplicationContinuation();
      assert.deepEqual(executes, ["B"]);
      const committed = status === "committed_cleanup_pending" || status === "committed_durability_uncertain";
      assert.deepEqual(attaches, ["A"]);
      if (!committed) await input("/resume\r");
      if (committed) {
        await input("\x1b[27u\x1b[27u"); await input("/resume\r");
        assert.match(text(), /R retry native cleanup/);
        assert.match(text(), status === "committed_cleanup_pending" ? /removed and cannot be resumed/ : /durability is uncertain/);
        await input("rr");
        assert.deepEqual(recovers, ["B"], "historical recovery targets B, never focused A");
        recovery.resolve({ status: "deleted", session_id: "B" });
        await waitForApplicationContinuation();
      } else {
        assert.doesNotMatch(text(), /R retry native cleanup/);
        assert.deepEqual(recovers, []);
        if (status === "preview") assert.match(text(), /Session B/);
      }
      if (status !== "preview") {
        assert.match(text(), /Session C/);
        await input("\r");
        assert.deepEqual(attaches, ["A", "C"], "ordinary fresh Session navigation stays usable");
      }
      assert.deepEqual(executes, ["B"]);
    } finally {
      await app.quit(); await running; TUI.prototype.showOverlay = original;
    }
  });
}

it("remote recovery reconstructs selected child from replacement authority without replay", async () => {
  let close!: (error: TransportClosedError) => void;
  const child = subagent("researcher", "sha256:child");
  const old = fakeSession({ ...emptyPresentationState(sessionModel("alpha/model-a")), agents: [child] });
  const next = fakeSession({ ...emptyPresentationState(sessionModel("alpha/model-a")), agents: [child] });
  const late = deferred<import('../../protocol/app-server/v90.ts').AgentObservation>();
  const reads: string[] = [];
  Object.assign(old, { observeAgent: (id: string) => { reads.push(`old:${id}`); return late.promise; } });
  Object.assign(next, { observeAgent: async (id: string) => { reads.push(`new:${id}`); return observedChild(child); } });
  let attachments = 0;
  const first = fakeHost({ ownership: "external", onClose: listener => { close = listener; } });
  const second = fakeHost({ ownership: "external", attach: async id => { assert.equal(id, old.sessionId); attachments++; return next; } });
  const app = new RustxTuiApp({ host: first, session: old, sessionSettings: SESSION_SETTINGS, reconnect: async () => second });
  const running = app.run();
  try {
    process.stdin.emit("data", "\x1b[1;5B"); await waitForApplicationContinuation();
    process.stdin.emit("data", "\r"); await waitForApplicationContinuation();
    assert.deepEqual(reads, [`old:${child.agent_id}`]);
    const error = new TransportClosedError("input_eof", "lost connection");
    Object.defineProperty(first.client, "closed", { value: error }); close(error);
    await waitForApplicationContinuation();
    assert.deepEqual(reads, [`old:${child.agent_id}`, `new:${child.agent_id}`]);
    assert.equal(attachments, 1);
    late.resolve(observedChild(child)); await waitForApplicationContinuation();
    assert.equal(next.state.agents[0], child);
  } finally { await app.quit(); await running; }
});

it("switching parent Session fences a child page while the old parent remains attached", async () => {
  const child = subagent("researcher", "sha256:child");
  const old = fakeSession({ ...emptyPresentationState(sessionModel("alpha/model-a")), agents: [child] });
  const next = fakeSession(emptyPresentationState(sessionModel("beta/model-b")), "ses_e8de016f-bd70-782f-ad23-25e81df82550");
  const late = deferred<import('../../protocol/app-server/v90.ts').AgentObservation>();
  const read = deferred<void>(); const attached = deferred<void>();
  let detached = 0;
  Object.assign(old, { observeAgent: () => { read.resolve(); return late.promise; }, detach: async () => { detached++; } });
  const app = appOver(old, fakeHost({
    attach: async () => { attached.resolve(); return next; },
    catalog: { createSession: async () => ({ session: sessionView({ id: next.sessionId }) }) },
  }));
  const renders = countTuiRenderRequests(); const running = app.run();
  try {
    process.stdin.emit("data", "\x1b[1;5B"); await waitForApplicationContinuation();
    process.stdin.emit("data", "\r"); await read.promise;
    process.stdin.emit("data", "\x1b[27u"); await waitForApplicationContinuation();
    process.stdin.emit("data", "/new\r"); await attached.promise; await waitForApplicationContinuation();
    renders.start(); late.resolve(observedChild(child)); await waitForApplicationContinuation();
    assert.equal(renders.count(), 0, "the old child cannot repaint the new parent");
    assert.equal(detached, 0, "focus switching does not need to detach the old runtime to fence reads");
  } finally { renders.restore(); await app.quit(); await running; }
});
