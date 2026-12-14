/**
 * The TUI consumes the generated #288 DTOs, not a hand-maintained wire mirror.
 *
 * `protocol/app-server/fixtures.json` is written by Rust from the authoritative
 * App Server DTOs. This suite feeds those exact bytes through the client's real
 * classification path, so the contract under test is "the client understands
 * what Rust actually serializes" rather than "two transcriptions of the
 * protocol agree with each other".
 *
 * Runtime decoding uses the same generated schema as the TypeScript DTOs.
 */

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { describe, it } from "node:test";

import { decodeProtocolMessage } from "../src/protocol/decoder.ts";
import { AppServerRequestError, isResyncRequired } from '../src/app-server/client.ts';

import {
  compareExact,
  describeRpcError,
  isFailure,
  isNotification,
  isResponse,
  isSuccess,
} from "../src/protocol/app-server.ts";

const FIXTURE_URL = new URL(
  "../../protocol/app-server/fixtures.json",
  import.meta.url,
);
const encoded = readFileSync(FIXTURE_URL, "utf8");
const fixtures = (JSON.parse(encoded) as unknown[]).map((record) => {
  const decoded = decodeProtocolMessage(record);
  assert.ok(decoded, "every Rust fixture satisfies the generated runtime contract");
  return decoded;
});

it('decodes optional Model reasoning order without changing Profile identities', () => {
  for (const id of ['ordered-model', 'unconfigured-model']) {
    const fixture = JSON.parse(encoded).find((record: { id?: string }) => record.id === id);
    assert.ok(fixture, id);
    assert.ok(decodeProtocolMessage(fixture));
    const model = fixture.params.mutation.mutation.authored;
    assert.deepEqual(Object.keys(model.profiles), ['a-high', 'z-low']);
    assert.equal(model.default_profile, 'a-high');
    if (id === 'ordered-model') assert.deepEqual(model.reasoning_profile_order, ['z-low', 'a-high']);
    else assert.equal(Object.hasOwn(model, 'reasoning_profile_order'), false);
    // The strict structural boundary delegates permutation validation to native.
    model.reasoning_profile_order = [42];
    assert.equal(decodeProtocolMessage(fixture), undefined);
  }
});

it('typed InvalidRange is a source range failure rather than a resync',()=>{
  const error={code:-32000,message:'Invalid source range',data:{kind:'invalid_range' as const}};
  assert.equal(describeRpcError(error),'the requested range is outside the retained source');
  const failure=new AppServerRequestError('conversation/contentRead',error);
  assert.equal(failure.kind,'invalid_range');
  assert.equal(isResyncRequired(failure),false);
});

it('typed SteerUnavailable formats clearly without triggering resync', () => {
  const error = { code: -32000, message: 'The expected Turn is no longer active or steerable', data: { kind: 'steer_unavailable' as const } };
  assert.equal(describeRpcError(error), 'the expected Turn is no longer active or steerable');
  const failure = new AppServerRequestError('turn/steer', error);
  assert.equal(failure.kind, 'steer_unavailable');
  assert.equal(isResyncRequired(failure), false);
});

describe("Rust-produced App Server fixtures", () => {
  it("decodes Hosted result descriptors and body frames", () => {
    const uploads = JSON.parse(readFileSync(new URL("host-upload-fixtures.json", FIXTURE_URL), "utf8")) as unknown[];
    assert.ok(uploads.length > 0);
    for (const frame of uploads) assert.ok(decodeProtocolMessage(frame), JSON.stringify(frame));
  });

  it("classifies every message as a request, a response, or a notification", () => {
    assert.ok(fixtures.length > 0, "the generated fixture set is not empty");
    for (const message of fixtures) {
      const record = message;
      const request = "method" in record && "id" in record;
      assert.ok(
        request || isResponse(record) || isNotification(record),
        `unclassified fixture: ${JSON.stringify(message)}`,
      );
      // The classes are mutually exclusive: a response is never routed as a
      // notification, and a notification never settles a pending request.
      assert.ok(!(isResponse(record) && isNotification(record)));
    }
  });

  it("separates a correlated result from a correlated failure", () => {
    const responses = fixtures.filter(isResponse);
    assert.ok(responses.length > 0);
    for (const response of responses) {
      assert.notEqual(
        isFailure(response),
        isSuccess(response),
        "a response carries exactly one of result or error",
      );
      if (isFailure(response)) {
        // Every typed failure renders without throwing, and never degrades to
        // a bare numeric code.
        const described = describeRpcError(response.error);
        assert.equal(typeof described, "string");
        assert.ok(described.length > 0);
      }
    }
  });

  it("carries exact u64 domains as canonical decimal text above 2^53", () => {
    // 9007199254740993 is 2^53 + 1: the first integer a JSON number cannot
    // represent. Finding it only inside quotes is the whole point of the
    // exact domains.
    assert.ok(
      encoded.includes('"9007199254740993"'),
      "an exact domain crosses the wire as text",
    );
    JSON.parse(encoded, (_key, value: unknown) => {
      // Opaque Trace cursors may contain digits inside a larger string.
      // Inspect JSON value types instead of treating every digit run as u64.
      if (typeof value === "number" && Number.isInteger(value)) {
        assert.ok(Number.isSafeInteger(value), "no exact domain crosses the wire as an unsafe JSON number");
      }
      return value;
    });
  });

  it("orders exact domains numerically, never lexicographically", () => {
    assert.equal(compareExact("9", "10"), -1);
    assert.equal(compareExact("9007199254740993", "9007199254740992"), 1);
    assert.equal(compareExact("42", "42"), 0);
  });

  it("preserves an attachment target's four distinct identity domains", () => {
    const target = fixtures
      .map((message) => message as { params?: { target?: Record<string, string> } })
      .map((message) => message.params?.target)
      .find((candidate) => candidate !== undefined);
    assert.ok(target, "the fixture set addresses an attachment");
    // Session, Conversation, runtime incarnation and attachment are separate
    // domains. A client that collapsed any two of them would let a stale
    // incarnation's events reach its replacement.
    assert.deepEqual(Object.keys(target).sort(), [
      "attachment_id",
      "conversation_id",
      "runtime_incarnation",
      "session_id",
    ]);
  });
});
