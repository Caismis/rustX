/** Host-owned, content-addressed successful conversions. Source authority is
 * always checked by the operation before these bytes may reach a caller. */
export class OfficePreviewCache {
  private readonly entries = new Map<string, { pdf: Buffer; workspaceVersion?: string }>();
  private bytes = 0;
  private readonly maxEntries: number;
  private readonly maxBytes: number;
  constructor(maxEntries = 8, maxBytes = 128 * 1024 * 1024) {
    if (!Number.isSafeInteger(maxEntries) || maxEntries < 1 || !Number.isSafeInteger(maxBytes) || maxBytes < 1) throw new Error('Invalid Office preview cache budget');
    this.maxEntries = maxEntries; this.maxBytes = maxBytes;
  }
  getWorkspace(extension: string, version: string) {
    const prefix = `${extension}:`;
    for (const [key, entry] of this.entries) {
      if (entry.workspaceVersion === version && key.startsWith(prefix)) {
        this.entries.delete(key); this.entries.set(key, entry);
        return { digest: key.slice(prefix.length), pdf: entry.pdf };
      }
    }
  }
  get(key: string, workspaceVersion?: string): Buffer | undefined {
    const value = this.entries.get(key);
    if (!value) return;
    if (workspaceVersion) value.workspaceVersion = workspaceVersion;
    this.entries.delete(key); this.entries.set(key, value);
    return value.pdf;
  }
  retain(key: string, value: Buffer, workspaceVersion?: string) {
    if (value.byteLength > this.maxBytes) return;
    const previous = this.entries.get(key);
    if (previous) { this.entries.delete(key); this.bytes -= previous.pdf.byteLength; }
    while (this.entries.size >= this.maxEntries || this.bytes + value.byteLength > this.maxBytes) {
      const oldest = this.entries.keys().next().value!;
      this.bytes -= this.entries.get(oldest)!.pdf.byteLength; this.entries.delete(oldest);
    }
    this.entries.set(key, { pdf: value, workspaceVersion }); this.bytes += value.byteLength;
  }
  clear() { this.entries.clear(); this.bytes = 0; }
}
