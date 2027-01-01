// A single view's visible batch, measured outside the request and SQL clocks.
export function encoding(rows) {
    if (!rows.length) return { visible_entries: 0, visible_bytes: 0, encode_ns: 0 };
    const visible_bytes = Buffer.byteLength(JSON.stringify(rows));
    const samples = [];
    for (let i = 0; i < 11; i++) {
        const start = process.hrtime.bigint();
        const size = Buffer.byteLength(JSON.stringify(rows));
        samples.push(Number(process.hrtime.bigint() - start));
        if (size !== visible_bytes) throw Error('unstable view');
    }
    samples.sort((a, b) => a - b);
    return { visible_entries: rows.length, visible_bytes, encode_ns: samples[5] };
}
