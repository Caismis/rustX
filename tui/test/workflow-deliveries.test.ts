import assert from "node:assert/strict";
import { it } from "node:test";
import { deliveryIdentity, pageDeliveries } from "../src/presentation/deliveries.ts";
import { mergeTranscriptPage, reduce, replaceFromSnapshot } from "../src/presentation/projection.ts";
import type { RuntimeClientTranscriptEntry, SessionFileReference, ToolInvocationId } from "../src/protocol/app-server.ts";
import { harness } from "./support/app-server-harness.ts";
import { snapshot, userMessage } from "./support/fixtures.ts";
import { transcriptString } from "./support/render.ts";

function delivery(sequence: number, visit: number, deferred = false) {
  const conversation_id = snapshot().conversation_id;
  const invocation: ToolInvocationId = {
    caller: "workflow",
    node: {
      block: {
        run: { conversation_id, origin: { type: "tool", attempt_id: "attempt" }, invocation: "4" },
        definition: { workflow_id: "report", blocks: ["loop", "body"] }, invocations: [],
      },
      node: "present", visit,
    },
  };
  const file: SessionFileReference = {
    scope: { conversation_id, device: "1", inode: "2" }, path: "out/report.txt", name: "report.txt",
    mime_type: "text/plain", snapshot: { artifact_id: `artifact_${sequence}`, invocation },
  };
  const domain = `workflow.journal:${sequence}.deliveries`;
  const locator = { type: "by_workflow_delivery" as const, sequence };
  const entry: RuntimeClientTranscriptEntry = {
    cursor: String(visit * 2 + 1),
    item: { type: "workflow_delivery", sequence, invocation, after_nodes: visit + 1, head: {
      domain, total: "1", next_offset: null,
      items: [{ index: 0, locator, file: deferred ? null : file, metadata_deferred: deferred,
        metadata_domain: `${domain}.0.metadata`, encoded_bytes: String(Buffer.byteLength(JSON.stringify(file))) }],
    } },
  };
  return { entry, file, locator };
}

it("shows each committed Workflow visit in transcript order on live refresh, replay and overlapping history", () => {
  const first = delivery(11, 0).entry, second = delivery(19, 1).entry;
  const between: RuntimeClientTranscriptEntry = { cursor: "2", item: { type: "message", message: userMessage("m", "between visits") } };
  const transcript = { entries: [first, between, second] };
  const live = reduce(replaceFromSnapshot(snapshot({ transcript: { entries: [first] } }), "0"), {
    cursor: "1", event: { type: "read_domains_updated", transcript, trace: { records: [] }, occupancy: null, todos: null },
  });
  const cold = replaceFromSnapshot(snapshot({ transcript }), "1");
  const text = transcriptString(live);
  assert.match(text, /workflow report · loop\/body\/present · 4:0 · delivery 11.*out\/report.txt.*between visits.*4:1 · delivery 19.*out\/report.txt/s);
  assert.equal(text.match(/\/files to open or save/g)?.length, 2);
  assert.deepEqual(pageDeliveries(transcript, cold.conversationId).records.map(row => row.file?.snapshot?.artifact_id),
    ["artifact_19", "artifact_11"]);
  assert.equal(transcriptString(cold), text);
  assert.equal(transcriptString(mergeTranscriptPage(cold, { entries: [first] })), text);
  const deferred = replaceFromSnapshot(snapshot({ transcript: { entries: [delivery(21, 2, true).entry] } }), "2");
  assert.match(transcriptString(deferred), /Metadata deferred · \/files to read/);
});

it("/files keeps same-path Workflow snapshots separate and reads each original locator", async () => {
  const deliveries = [delivery(19, 1), delivery(11, 0)];
  const h = await harness(snapshot());
  try {
    const pending = h.session.deliveryPage();
    const [request] = await h.transport.log.awaitMethod("conversation/checkpointPage");
    h.transport.respond(request!.id, { type: "checkpoint_page", page: {
      cursor: "0", read_cut: h.session.checkpoint!.read_cut, domain: "transcript.entries", total: "2",
      items: deliveries.map(({ entry }, i) => ({ offset: String(i), identity: entry.cursor, value: entry, content: [], deferred: false })),
      next_offset: null, collections: [],
    } });
    const { records } = await pending;
    assert.deepEqual(records.map(deliveryIdentity), ["Workflow 19#1/1", "Workflow 11#1/1"]);
    for (const [i, { file, locator }] of deliveries.entries()) {
      const reading = h.session.readDelivery(records[i]!);
      const read = (await h.transport.log.awaitMethod("delivery/read", i + 1))[i]!;
      assert.deepEqual(read.params, { target: h.target, locator, delivery_index: 0 });
      h.transport.respond(read.id, { type: "session_file_bytes", file, data: "" });
      assert.deepEqual((await reading).file, file);
    }
    const wrongSnapshot = h.session.readDelivery(records[0]!);
    const requestAgain = (await h.transport.log.awaitMethod("delivery/read", 3))[2]!;
    h.transport.respond(requestAgain.id, { type: "session_file_bytes", file: deliveries[1]!.file, data: "" });
    await assert.rejects(wrongSnapshot, /file identity changed/);
  } finally {
    h.client.close();
  }
});
