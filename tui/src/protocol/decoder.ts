/** The sole untrusted-JSON → generated DTO boundary for App Server v96. */
import { readFileSync } from "node:fs";
import { Ajv2020 } from "ajv/dist/2020.js";
import { fullFormats } from "ajv-formats/dist/formats.js";
import type { ProtocolMessage, ServerOutput } from "../../../protocol/app-server/v96.ts";

const schema = JSON.parse(readFileSync(
  new URL("../../../protocol/app-server/v96.schema.json", import.meta.url),
  "utf8",
));
const ajv = new Ajv2020({
  strictTypes: false,
  formats: {
    "date-time": fullFormats["date-time"],
    int32: true, int64: true, uint: true, uint8: true, uint16: true,
    uint32: true, uint64: true, double: true,
  },
});
const validate = ajv.compile<ProtocolMessage>(schema);

const validateOutput = ajv.compile<ServerOutput>({...schema, anyOf:[{$ref:'#/$defs/ServerOutput'}]});
export function decodeServerOutput(record: unknown): ServerOutput | undefined {
  try { return validateOutput(record) ? record : undefined; } catch { return undefined; }
}

export function decodeProtocolMessage(record: unknown): ProtocolMessage | undefined {
  try {
    return validate(record) ? record : undefined;
  } catch {
    return undefined;
  }
}
