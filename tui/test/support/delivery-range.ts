import type { DeliveryRangeReader } from "../../src/app-server/delivery-files.ts";

/** Script one immutable source using the ordinary delivery/range wire representation. */
export function deliveryReader(bytes: Buffer): DeliveryRangeReader {
  return async (offset, length, signal) => {
    signal.throwIfAborted();
    const data = bytes.subarray(offset, offset + length);
    return {
      version: "original", bytes: bytes.length, offset,
      data: data.toString("base64"), eof: offset + data.length === bytes.length,
    };
  };
}
