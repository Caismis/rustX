import { registrationId } from "./support/app-server-peer.ts";
import { domainReceipt } from './support/fixtures.ts';
import assert from "node:assert/strict";
import { test } from "node:test";
import { describeRpcError } from "../src/protocol/app-server.ts";
import { METHOD_POLICY } from "../../protocol/app-server/method-policy.ts";
import { reduce, replaceFromSnapshot } from "../src/presentation/projection.ts";
import { cycleSubagentSelection, hasSubagentSelection } from "../src/ui/subagent-navigation.ts";
import { renderSubagentDetail } from "../src/ui/components/activity.ts";
import { backgroundExecution, runtimeCursor, snapshot, subagent } from "./support/fixtures.ts";
import { harness, nextRequest } from "./support/app-server-harness.ts";

test("one selected Agent survives active, stopping, inactive, resume and reconnect", () => {
  const first = subagent("reviewer", "frozen-profile", "active", {
    agent_id: "agent-stable", activation_id: "activation-a", current_activation: "activation-a",
  });
  let state = replaceFromSnapshot(snapshot({ agents: [first] }), runtimeCursor(1));
  const selected = cycleSubagentSelection(state.agents, undefined, 1);
  const stages = [
    { ...first, state: "stopping" as const, activation_state: "stopping" as const },
    { ...first, state: "inactive" as const, current_activation: null, activation_state: "interrupted" as const },
    { ...first, activation_id: "activation-b", current_activation: "activation-b" },
  ];
  for (const [index, agent] of stages.entries()) {
    state = reduce(state, { cursor: runtimeCursor(index + 2), event: { type: "agent_updated", position:0, agent } });
    assert.equal(state.agents.length, 1);
    assert.equal(hasSubagentSelection(state.agents, selected), true);
    assert.equal(state.agents[0]?.child_conversation_id, first.child_conversation_id);
    assert.equal(state.agents[0]?.profile_digest, first.profile_digest);
  }
  const reconnected = replaceFromSnapshot(snapshot({ agents: [stages[2]!] }), runtimeCursor(4));
  assert.deepEqual(reconnected.agents, state.agents);
  assert.equal(hasSubagentSelection(reconnected.agents, selected), true);
  assert.match(renderSubagentDetail(state.agents[0]!), /activation-b/);
});

test("one finite Job projects active to terminal and reconstructs terminal on reconnect", () => {
  const job = backgroundExecution("exec_c8536561-1a50-7edc-a396-b3a459465efb", "running");
  let state = replaceFromSnapshot(snapshot({ jobs: [job] }), runtimeCursor(1));
  const terminal = { ...job, state: "succeeded" as const };
  state = reduce(state, { cursor: runtimeCursor(2), event: { type: "job_updated", position:0, job: terminal } });
  assert.deepEqual(state.jobs, [terminal]);
  assert.deepEqual(replaceFromSnapshot(snapshot({ jobs: [terminal] }), runtimeCursor(2)).jobs, state.jobs);
});

for (const state of ["active", "inactive"] as const) {
  test(`send-message with ${state} projection invokes the same atomic owner operation`, async () => {
    const h = await harness(snapshot({ agents: [subagent("worker", "frozen", state)] }));
    const sending = h.dispatcher.submit("/send-message agent-child follow up");
    const request = await nextRequest(h, "agent/sendMessage");
    assert.deepEqual(request.params, { target: h.target, agent_id: "agent-child", message: "follow up", attachments: [] });
    h.transport.respond(request.id, { type: "agent_message", agent_id: "agent-child", activation_id: "activation-next", resumed: state === "inactive" });
    await sending;
    assert.equal(h.transport.transportCount("agent/status"), 0);
    assert.equal(h.transport.transportCount("inbound/queue"), 0);
    h.client.close();
  });
}

test('agent-answer reads an older activation without changing the current selection', async () => {
  const resumed = subagent('worker', 'frozen', 'active', { activation_id: 'activation-b', current_activation: 'activation-b' });
  const h = await harness(snapshot({ agents: [resumed] }));
  const pending = h.dispatcher.submit('/agent-answer agent-child activation-a');
  const request = await nextRequest(h, 'agent/answer');
  assert.deepEqual(request.params, { target: h.target, agent_id: 'agent-child', activation_id: 'activation-a' });
  h.transport.respond(request.id, { type: 'agent_answer', receipt: { status: 'completed', report: 'First answer' } });
  const result = await pending;
  assert.equal(result.kind, 'inspect');
  assert.match(result.body, /First answer/);
  assert.equal(h.session.state.agents[0]?.current_activation, 'activation-b');
  assert.equal(h.transport.transportCount('inbound/queue'), 0);
  h.client.close();
});

test("wait-agent retains the returned captured activation while an Agent has resumed", async () => {
  const h = await harness();
  const waiting = h.session.waitAgent("agent-child");
  const request = await nextRequest(h, "agent/wait");
  const resumed = subagent("worker", "frozen", "active", { activation_id: "activation-b", current_activation: "activation-b" });
  h.session.applyNotification({ jsonrpc: "2.0", method: "session/event", params: { registration_id: registrationId(h.target), target: h.target, cursor: "1", event: { type: "agent_updated", position: 0, agent: resumed } } });
  h.transport.respond(request.id, { type: "agent_wait", agent_id: "agent-child", activation_id: "activation-a", outcome: "succeeded" });
  const settled = await waiting;
  assert.equal(settled.activation_id, "activation-a");
  assert.equal(h.session.state.agents[0]?.current_activation, "activation-b");
  assert.equal(h.transport.transportCount("agent/wait"), 1);
  h.client.close();
});

test("T10 T13 response loss is read failure and cannot silently retarget an Agent wait", () => {
  assert.equal(METHOD_POLICY["agent/wait"].effect, "read");
  assert.equal(METHOD_POLICY["job/wait"].effect, "read");
});

test("interrupt forwards stable identity and never removes the resumable Agent row", async () => {
  const agent = subagent("worker", "frozen");
  const h = await harness(snapshot({ agents: [agent] }));
  const interrupting = h.dispatcher.submit("/interrupt-agent agent-child");
  const request = await nextRequest(h, "agent/interrupt");
  assert.deepEqual(request.params, { target: h.target, agent_id: "agent-child" });
  h.transport.respond(request.id, { type: "agent_interruption_accepted", agent_id: agent.agent_id, activation_id: agent.activation_id });
  await interrupting;
  assert.deepEqual(h.session.state.agents, [agent], "control responses do not invent lifecycle events");
  h.client.close();
});

for (const [command, method] of [["/job-status", "job/status"], ["/job-wait", "job/wait"], ["/job-cancel", "job/cancel"]] as const) {
  test(`${command} addresses one finite Job without optimistic lifecycle changes`, async () => {
    const job = backgroundExecution("exec_c8536561-1a50-7edc-a396-b3a459465efb", "running");
    const h = await harness(snapshot({ jobs: [job] }));
    const controlling = h.dispatcher.submit(`${command} ${job.job_id}`);
    const request = await nextRequest(h, method);
    assert.deepEqual(request.params, { target: h.target, job_id: job.job_id });
    assert.deepEqual(h.session.state.jobs, [job]);
    h.transport.respond(request.id, method === "job/cancel" ? { type: "job_cancellation_accepted", job_id: job.job_id } : domainReceipt('jobs.'+({ ...job, state: "cancelled" }).job_id,[{ ...job, state: "cancelled" }]));
    await controlling;
    assert.deepEqual(h.session.state.jobs, [job], "only owner notifications or snapshots update lifecycle projection");
    h.client.close();
  });
}


test("Stopping rejection is transient and leaves resume admission to the owner", () => {
  assert.match(describeRpcError({ code: -32000, message: "Agent is stopping or admitting an activation; retry after settlement", data: { kind: "agent_stopping", agent_id: "agent-child" } }), /retry after it becomes inactive/);
});

for (const outcome of ["cancelled", "succeeded"] as const) {
  test(`interrupt captures ${outcome} on A without overwriting resumed B`, async () => {
    const first = subagent("worker", "frozen", "active", { activation_id: "activation-a", current_activation: "activation-a" });
    const h = await harness(snapshot({ agents: [first] }));
    const settling = h.session.waitAgent(first.agent_id);
    const wait = await nextRequest(h, "agent/wait");
    const interrupting = h.session.interruptAgent(first.agent_id);
    const request = await nextRequest(h, "agent/interrupt");
    const resumed = { ...first, activation_id: "activation-b", current_activation: "activation-b" };
    h.session.applyNotification({ jsonrpc: "2.0", method: "session/event", params: { registration_id: registrationId(h.target), target: h.target, cursor: "1", event: { type: "agent_updated", position: 0, agent: resumed } } });
    h.transport.respond(request.id, { type: "agent_interruption_accepted", agent_id: first.agent_id, activation_id: "activation-a" });
    h.transport.respond(wait.id, { type: "agent_wait", agent_id: first.agent_id, activation_id: "activation-a", outcome });
    const result = await interrupting;
    assert.equal(result.activation_id, "activation-a");
    assert.equal('outcome' in result, false, "intent is independent from physical settlement");
    assert.equal((await settling).outcome, outcome);
    assert.equal(h.session.state.agents[0]?.current_activation, "activation-b");
    h.client.close();
  });
}

for (const command of ["/wait-agent", "/interrupt-agent"] as const) {
  test(`${command} distinguishes a rolled-back admission from a committed activation`, async () => {
    const agent = subagent("worker", "frozen", "admitting", { current_activation: "reserved-b", activation_state: "succeeded" });
    const h = await harness(snapshot({ agents: [agent] }));
    const controlling = h.dispatcher.submit(`${command} agent-child`);
    const request = await nextRequest(h, command === "/wait-agent" ? "agent/wait" : "agent/interrupt");
    if (command === "/interrupt-agent") {
      h.transport.respond(request.id, { type: "agent_interruption_accepted", agent_id: agent.agent_id, activation_id: "reserved-b" });
      assert.match(JSON.stringify(await controlling), /interruption intent accepted for reserved-b/);
      const settling = h.session.waitAgent(agent.agent_id);
      const wait = await nextRequest(h, "agent/wait");
      h.transport.respond(wait.id, { type: "agent_wait", agent_id: agent.agent_id, activation_id: "reserved-b", outcome: null });
      assert.equal((await settling).outcome, null, "only the wait proves admission rollback");
    } else {
      h.transport.respond(request.id, { type: "agent_wait", agent_id: agent.agent_id, activation_id: "reserved-b", outcome: null });
      assert.match(JSON.stringify(await controlling), /ended before an activation committed/);
    }
    assert.deepEqual(h.session.state.agents, [agent]);
    h.client.close();
  });
}

for (const [ownerState, activationState] of [["admitting", "stopping"], ["unavailable", "interrupted"]] as const) {
  test(`live ${ownerState} Agent state agrees with a fresh snapshot despite ${activationState} activation`, () => {
    const owner = subagent("worker", "frozen", ownerState, { activation_state: activationState });
    const live = reduce(replaceFromSnapshot(snapshot(), runtimeCursor(0)), { cursor: runtimeCursor(1), event: { type: "agent_updated", position:0, agent: owner } });
    const fresh = replaceFromSnapshot(snapshot({ agents: [owner] }), runtimeCursor(1));
    assert.deepEqual(live.agents, fresh.agents);
    assert.equal(live.agents[0]?.state, ownerState);
    if (ownerState === "unavailable") {
      assert.match(renderSubagentDetail(owner), /requires explicit repair/);
      const message = describeRpcError({ code: -32000, message: "Agent is unavailable; physical settlement, publication, or workspace authority requires explicit repair", data: { kind: "agent_settlement", agent_id: owner.agent_id } });
      assert.match(message, /requires explicit repair/);
      assert.doesNotMatch(message, /retry/);
    }
  });
}

for (const [command, method] of [["/job-wait", "job/wait"], ["/job-cancel", "job/cancel"]] as const) {
  test(`${command} finishes on typed publication abandonment without inventing terminal state`, async () => {
    const job = backgroundExecution("exec_c8536561-1a50-7edc-a396-b3a459465efb", "publishing_terminal");
    const h = await harness(snapshot({ jobs: [job] }));
    const controlling = h.dispatcher.submit(`${command} ${job.job_id}`);
    let request = await nextRequest(h, method);
    let settling = controlling;
    if (method === "job/cancel") {
      h.transport.respond(request.id, { type: "job_cancellation_accepted", job_id: job.job_id });
      await controlling;
      assert.deepEqual(h.session.state.jobs, [job], "intent never invents a terminal publication");
      settling = h.dispatcher.submit(`/job-wait ${job.job_id}`);
      request = await nextRequest(h, "job/wait");
    }
    h.transport.respondError(request.id, { code: -32000, message: "Publication failed", data: { kind: "job_publication_abandoned", job_id: job.job_id } });
    const result = await settling;
    assert.match(JSON.stringify(result), /terminal publication was abandoned/);
    assert.deepEqual(h.session.state.jobs, [job]);
    assert.equal(h.transport.transportCount(method), 1);
    h.client.close();
  });
}

test('/jobs ignores a late page after a fresh filter selection', async () => {
  const h = await harness();
  let release!: () => void;
  const first = new Promise<void>(resolve => { release = resolve; });
  const empty = { jobs: [], returned: 0, matched: '0', limit: 64, truncated: false, next_cursor: null };
  h.session.listJobs = async active => {
    if (active) return empty;
    await first;
    return { ...empty, matched: '65', truncated: true, next_cursor: 'stale-cut' };
  };
  const stale = h.dispatcher.submit('/jobs');
  assert.match(JSON.stringify(await h.dispatcher.submit('/jobs active')), /Returned 0 of 0/);
  release();
  assert.deepEqual(await stale, { kind: 'none' });
  assert.match(JSON.stringify(await h.dispatcher.submit('/jobs next')), /No next page/);
  h.client.close();
});

for (const activeOnly of [false, true]) {
  test(`/jobs follows the owner cursor to the end (active_only=${activeOnly})`, async () => {
    const h = await harness();
    const all = Array.from({ length: 129 }, (_, i) => backgroundExecution(`exec_00000000-0000-7000-8000-${(128 - i).toString(16).padStart(12, "0")}`, activeOnly ? 'running' : 'succeeded'));
    for (const offset of [0, 64, 128]) {
      const listing = h.dispatcher.submit(offset ? '/jobs next' : activeOnly ? '/jobs active' : '/jobs');
      const request = await nextRequest(h, 'job/list');
      assert.deepEqual(request.params, { target: h.target, active_only: activeOnly, ...(offset ? { cursor: `cut-${offset}` } : {}) });
      const jobs = all.slice(offset, offset + 64);
      const next = offset < 128 ? `cut-${offset + 64}` : null;
      h.transport.respond(request.id, { type: 'job_page', page: {
        jobs, returned: jobs.length, limit: 64, matched: '129', truncated: next !== null, next_cursor: next,
      } });
      const result = JSON.stringify(await listing);
      assert.ok(result.includes(`Returned ${jobs.length} of 129 Jobs (limit 64)`));
      for (const job of jobs) assert.ok(result.includes(job.job_id));
      assert.equal(result.includes('/jobs next'), next !== null);
    }
    assert.match(JSON.stringify(await h.dispatcher.submit('/jobs next')), /No next page/);
    assert.equal(h.transport.transportCount('job/list'), 3);
    h.client.close();
  });
}

for (const [kind, expected] of [["agent_not_delivered", "input was not delivered"], ["agent_delivery_unknown", "do not replay automatically"]] as const) {
  test(`send-message renders ${kind} without retrying or mutating owner state`, async () => {
    const agent = subagent("worker", "frozen", "inactive");
    const h = await harness(snapshot({ agents: [agent] }));
    const sending = h.dispatcher.submit("/send-message agent-child guidance");
    const request = await nextRequest(h, "agent/sendMessage");
    h.transport.respondError(request.id, { code: -32000, message: "Delivery failed", data: { kind, agent_id: agent.agent_id } });
    const result = await sending;
    assert.ok(JSON.stringify(result).includes(expected));
    assert.deepEqual(h.session.state.agents, [agent]);
    assert.equal(h.transport.transportCount("agent/sendMessage"), 1);
    h.client.close();
  });
}
