import { copyFile, mkdtemp, realpath, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { OfficeSettlementError } from './office-cgroup.ts';
import { OOXML_LIMITS } from './archive.ts';
import { runOfficeSandbox } from './office-sandbox.ts';
import { DERIVED_PDF_MAX_BYTES } from '../../shared/documents.ts';

const linuxCommand = `set -eu
export HOME=/tmp/profile TMPDIR=/tmp/profile LD_LIBRARY_PATH=/input/program/program
export SAL_DISABLE_PRINTERLIST=1 SAL_DISABLE_DEFAULTPRINTER=1
mkdir -p "$HOME/user"
printf '%s' '<oor:items xmlns:oor="http://openoffice.org/2001/registry"><item oor:path="/org.openoffice.Office.Common/Security/Scripting"><prop oor:name="MacroSecurityLevel" oor:op="fuse"><value>3</value></prop></item>
</oor:items>' > "$HOME/user/registrymodifications.xcu"
printf '%s' '<fontconfig><alias binding="same"><family>Noto Sans SC</family><accept><family>Noto Sans CJK SC</family></accept></alias></fontconfig>' > "$HOME/fonts.conf"
/input/bin/dsoffice --program-directory "$LD_LIBRARY_PATH" --profile-directory "$HOME" \\
  --output-path /tmp/output.pdf --format pdf --recalculate false --max-image-resolution 192 "$@" >/tmp/result
cat /tmp/output.pdf`;

async function renderLinux(bytes: Buffer, extension: string, signal: AbortSignal, fonts: string[]) {
  let directory: string;
  try {
    const manifest = import.meta.resolve(`@deepseek-ai/libreoffice-kit-linux-${process.arch}-glibc/prebuilds.json`);
    directory = dirname(fileURLToPath(manifest));
  } catch { throw new Error('converter_unavailable'); }
  return runOfficeSandbox(directory, ['/usr/bin/sh', '-c', linuxCommand, 'rustx-office',
    '--input-bytes', String(bytes.length), '--input-format', `.${extension}`, '--max-output-bytes', String(DERIVED_PDF_MAX_BYTES),
    ...fonts.flatMap(path => ['--font-file', path])], signal, bytes);
}

async function renderMac(bytes: Buffer, extension: string, signal: AbortSignal) {
  const { runMacOfficeSandbox } = await import('./office-macos.ts');
  const entry = fileURLToPath(import.meta.resolve('@deepseek-ai/libreoffice-kit'));
  const modules = await realpath(new URL('../../node_modules', import.meta.url)), node = await realpath(process.execPath);
  const directory = await realpath(await mkdtemp(join(tmpdir(), 'rustx-office-')));
  try {
    const worker = join(directory, 'worker.mjs'), input = join(directory, `source.${extension}`);
    await copyFile(new URL('./office-macos-worker.mjs', import.meta.url), worker);
    await writeFile(input, bytes, { mode: 0o600, flag: 'wx', signal });
    return await runMacOfficeSandbox(directory, ['/bin/sh', '-c', 'ulimit -f 524288; ulimit -n 128; exec "$@"',
      'rustx-office', node, worker, entry, input], [modules, resolve(dirname(node), '..'), '/bin/sh'], signal);
  } finally {
    await rm(directory, { recursive: true, force: true }).catch(() => { throw new OfficeSettlementError(); });
  }
}

export class OfficeConverter {
  private active?: Promise<Buffer>;
  private readonly lifetime = new AbortController();

  async render(bytes: Buffer, extension: 'docx' | 'pptx', signal: AbortSignal, fonts: string[] = []): Promise<Buffer> {
    signal.throwIfAborted();
    if (bytes.length > OOXML_LIMITS.source) throw new Error('too_large');
    if (this.lifetime.signal.aborted) throw new Error('converter_unavailable');
    if (this.active) throw new Error('capacity');
    const demand = AbortSignal.any([signal, this.lifetime.signal]);
    const work = process.platform === 'linux' ? renderLinux(bytes, extension, demand, fonts)
      : process.platform === 'darwin' ? renderMac(bytes, extension, demand) : Promise.reject(new Error('converter_unavailable'));
    this.active = work;
    try {
      const pdf = await work;
      if (demand.aborted) throw new Error('obsolete');
      if (pdf.subarray(0, 5).toString() !== '%PDF-') throw new Error('converter_failure');
      return pdf;
    } catch (error) {
      if (error instanceof OfficeSettlementError) this.lifetime.abort();
      throw error;
    } finally { this.active = undefined; }
  }
  async dispose(): Promise<void> {
    this.lifetime.abort();
    try { await this.active; } catch (error) { if (error instanceof OfficeSettlementError) throw error; }
  }
}
