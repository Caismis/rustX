export type ByteReader = (offset: number, current: () => boolean) => Promise<{ bytes: Uint8Array; next?: number }>;

/** Await each write before admitting the next native range. */
export async function streamOriginal(read: ByteReader, sink: { write(bytes: Uint8Array): Promise<unknown>; close(): Promise<unknown>; abort(): Promise<unknown> }, current: () => boolean) {
  try {
    let offset: number | undefined = 0;
    while (offset !== undefined) {
      if (!current()) throw Error('Content view was replaced.');
      const chunk = await read(offset, current);
      if (!current()) throw Error('Content view was replaced.');
      await sink.write(chunk.bytes);
      offset = chunk.next;
    }
    if (!current()) throw Error('Content view was replaced.');
    await sink.close();
  } catch (error) {
    await sink.abort();
    throw error;
  }
}
