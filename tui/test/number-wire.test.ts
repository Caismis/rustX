/**
 * The exact `Number` wire representation of the Runtime Client protocol.
 *
 * The property under test is the one the protocol depends on:
 *
 * ```text
 * finiteNumberFromWire(finiteNumberToWire(x)) === x
 * ```
 *
 * for every finite binary64, with no dependence on JavaScript choosing a
 * particular decimal spelling for a `number`. The Rust side asserts the same
 * property over the same representative values in
 * `src/events/interaction.rs`, and the two meet on the shared fixture bytes
 * exercised by `protocol-questionnaire-number.test.ts`.
 */

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { describe, it } from "node:test";
import * as fc from "fast-check";
import { propertyRuns } from "../../protocol/app-server/test-support/property-runs.ts";

import {
  FINITE_NUMBER_WIRE_CHARS,
  FiniteNumberWireError,
  finiteNumberDecimal,
  finiteNumberFromWire,
  finiteNumberToWire,
  readIntegerDraft,
  readNumberDraft,
} from "../../protocol/app-server/number.ts";

const REPRESENTATIVE: Array<[label: string, value: number]> = [
  ["0", 0],
  ["-0", -0],
  ["1", 1],
  ["-1", -1],
  ["0.1", 0.1],
  ["1.5", 1.5],
  ["-2.75", -2.75],
  ["1e-300", 1e-300],
  ["2^53 - 1", 2 ** 53 - 1],
  ["2^53", 2 ** 53],
  ["2^53 + 2", 2 ** 53 + 2],
  ["2^54", 2 ** 54],
  ["2^63", 2 ** 63],
  ["-2^63", -(2 ** 63)],
  ["2^1000", 2 ** 1000],
  ["Number.MAX_VALUE", Number.MAX_VALUE],
  ["Number.MIN_VALUE", Number.MIN_VALUE],
  ["-Number.MAX_VALUE", -Number.MAX_VALUE],
];

describe("the canonical Number wire representation", () => {
  it("compares binary64 and i64 with Rust and independent decimal bounds", async () => {
    const runs = propertyRuns("A");
    const cases = [
      ...REPRESENTATIVE.map(([, value]) => ({ value, integer: "-0" })),
      ...[-(2n ** 63n), -(2n ** 53n), 0n, 2n ** 53n, 2n ** 63n].flatMap(bound =>
        [-1n, 0n, 1n].map(offset => ({ value: Number(bound + offset), integer: String(bound + offset) }))),
      ...await fc.sample(fc.record({
        value: fc.double({ noNaN: true, noDefaultInfinity: true }),
        integer: fc.bigInt({ min: -(2n ** 64n), max: 2n ** 64n }).map(String),
      }), runs),
    ];
    const input = cases.map(({ value, integer }) => {
      const bytes = Buffer.alloc(8);
      bytes.writeDoubleBE(value);
      return `${bytes.toString("hex")} ${integer}`;
    });
    const rows = execFileSync("cargo", ["run", "--quiet", "--locked", "-p", "rustx-types", "--example", "number_wire"], {
      cwd: new URL("../../", import.meta.url), input: input.join("\n"), encoding: "utf8", maxBuffer: cases.length * 1024,
    }).trimEnd().split("\n");
    assert.equal(rows.length, cases.length);
    cases.forEach(({ value, integer }, index) => {
      const context = `seed ${runs.seed}, ${input[index]}`;
      const [wire, decimal, decoded, exact] = JSON.parse(rows[index]!);
      const expected = value === 0 ? "0000000000000000" : input[index]!.slice(0, 16);
      assert.equal(wire, expected, context);
      assert.equal(decoded, Object.is(value, -0) ? null : expected, context);
      assert.equal(finiteNumberToWire(value), expected, context);
      assert.equal(finiteNumberFromWire(wire), value === 0 ? 0 : value, context);
      for (const text of [decimal, finiteNumberDecimal(value)]) {
        if (Number.isInteger(value)) assert.equal(text, BigInt(value).toString(), context);
        assert.equal(Number(text), value === 0 ? 0 : value, context);
      }
      const n = BigInt(integer);
      const accepted = integer !== "-0" && BigInt.asIntN(64, n) === n;
      const draft = readIntegerDraft(integer);
      assert.equal(exact, accepted ? integer : null, context);
      assert.equal(draft.kind === "value" ? draft.wire : null, exact, context);
      assert.equal(readNumberDraft(`${integer}0e-1`).kind, BigInt(Number(n)) === n ? "value" : "inexact", context);
    });
  });

  it("round-trips every representative finite binary64 exactly", () => {
    const pinned: Record<string, string> = {
      "2^53": "4340000000000000",
      "2^53 + 2": "4340000000000001",
      "2^54": "4350000000000000",
      "2^63": "43e0000000000000",
      "-2^63": "c3e0000000000000",
      "2^1000": "7e70000000000000",
      "Number.MAX_VALUE": "7fefffffffffffff",
      "Number.MIN_VALUE": "0000000000000001",
    };
    for (const [label, value] of REPRESENTATIVE) {
      const expected = pinned[label];
      if (expected !== undefined) assert.equal(finiteNumberToWire(value), expected, label);
    }

    for (const [label, value] of REPRESENTATIVE) {
      const wire = finiteNumberToWire(value);
      assert.equal(wire.length, FINITE_NUMBER_WIRE_CHARS, label);
      assert.match(wire, /^[0-9a-f]{16}$/, label);
      const decoded = finiteNumberFromWire(wire);
      assert.ok(
        Object.is(decoded, value === 0 ? 0 : value),
        `${label}: ${wire} decoded to ${decoded}`,
      );
      assert.equal(finiteNumberToWire(decoded), wire, label);
    }
  });

  it("pins the wire spelling of the value JSON.stringify cannot preserve", () => {
    // The concrete failure this representation exists to close. `2^63` is an
    // exact binary64 — a power of two — but its shortest round-tripping
    // decimal is a different mathematical integer, so a JSON number cannot
    // carry binary64 identity across the protocol.
    const two63 = 2 ** 63;
    assert.equal(JSON.stringify(two63), "9223372036854776000");
    assert.notEqual(JSON.stringify(two63), "9223372036854775808");
    assert.equal(BigInt(two63).toString(), "9223372036854775808");

    assert.equal(finiteNumberToWire(two63), "43e0000000000000");
    assert.equal(finiteNumberFromWire("43e0000000000000"), two63);
    assert.equal(finiteNumberToWire(-two63), "c3e0000000000000");
    assert.equal(finiteNumberFromWire("c3e0000000000000"), -two63);
    assert.equal(
      JSON.stringify({ value: finiteNumberToWire(two63) }),
      '{"value":"43e0000000000000"}',
    );
  });

  it("canonicalizes negative zero rather than carrying two spellings", () => {
    assert.equal(finiteNumberToWire(-0), "0000000000000000");
    assert.equal(finiteNumberToWire(0), "0000000000000000");
    assert.ok(Object.is(finiteNumberFromWire("0000000000000000"), 0));
    assert.throws(
      () => finiteNumberFromWire("8000000000000000"),
      (error: unknown) =>
        error instanceof FiniteNumberWireError && /negative zero/.test(error.message),
    );
  });

  it("refuses every non-canonical spelling and every non-finite value", () => {
    for (const malformed of [
      "",
      "0",
      "43E0000000000000",
      "0x43e0000000000000",
      "43e000000000000",
      "43e00000000000000",
      " 43e0000000000000",
      "43e000000000000g",
      "9223372036854775808",
    ]) {
      assert.throws(
        () => finiteNumberFromWire(malformed),
        FiniteNumberWireError,
        `${JSON.stringify(malformed)} is not a canonical binary64 value`,
      );
    }
    for (const nonFinite of [
      "7ff0000000000000",
      "fff0000000000000",
      "7ff8000000000000",
      "7fffffffffffffff", // a signalling NaN payload
    ]) {
      assert.throws(
        () => finiteNumberFromWire(nonFinite),
        (error: unknown) =>
          error instanceof FiniteNumberWireError && /finite/.test(error.message),
        `${nonFinite} does not name a finite value`,
      );
    }
    for (const nonFinite of [Number.NaN, Infinity, -Infinity]) {
      assert.throws(() => finiteNumberToWire(nonFinite), FiniteNumberWireError);
    }
  });

  it("presents a whole number as the decimal a human can type back", () => {
    assert.equal(finiteNumberDecimal(2 ** 63), "9223372036854775808");
    assert.equal(finiteNumberDecimal(-(2 ** 63)), "-9223372036854775808");
    assert.equal(finiteNumberDecimal(2 ** 53), "9007199254740992");
    assert.equal(finiteNumberDecimal(0), "0");
    assert.equal(finiteNumberDecimal(-0), "0");
    assert.equal(finiteNumberDecimal(1500), "1500");
    // Fractions keep the shortest round-tripping spelling, which denotes the
    // same binary64.
    assert.equal(finiteNumberDecimal(0.1), "0.1");
    assert.equal(finiteNumberDecimal(-2.75), "-2.75");
    assert.equal(finiteNumberDecimal(1e-300), "1e-300");
  });
});
