import { execFileSync } from 'node:child_process';
import { realpathSync } from 'node:fs';

export class OfficeFonts {
  readonly families = new Set<string>();
  cjk = false;
  readonly glyphs = new Set<number>();

  add(name?: string) {
    const family = name?.trim();
    if (family && family.length <= 128 && !family.startsWith('+') && this.families.size < 64) {
      this.families.add(family.toLowerCase());
    }
  }

  text(value: string) {
    this.cjk ||= /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}]/u.test(value);
    if (this.glyphs.size >= 512 || !/[^\x00-\xff]/u.test(value)) return;
    for (const character of value) {
      const code = character.codePointAt(0)!;
      if (code > 255 && !/[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}]/u.test(character)) this.glyphs.add(code);
      if (this.glyphs.size >= 512) break;
    }
  }
}

const sans = ['arial', 'liberation sans', 'dejavu sans'];
const cjk = ['microsoft yahei', 'microsoft yahei ui', 'noto sans cjk sc', 'noto sans sc', 'source han sans sc', 'simhei'];
const systemFont = /^\/usr\/(?:local\/)?share\/fonts\/.*\.(?:ttf|otf|ttc|otc)$/i;

function fontconfig(command: string, args: string[]) {
  return execFileSync(command, args, {
    encoding: 'utf8', timeout: 1000, maxBuffer: 2 * 1024 * 1024, stdio: ['ignore', 'pipe', 'ignore'],
  });
}

export function selectFonts(request: OfficeFonts, listing: string, genericSans?: () => string[]): string[] {
  const available = new Map<string, string>();
  const coverage = new Map<string, string>();
  for (const line of listing.split('\n')) {
    const [names, file, charset] = line.split('\t');
    if (!file || !systemFont.test(file)) continue;
    if (charset) coverage.set(file, charset);
    for (const name of names.toLowerCase().split(',')) available.set(name, file);
  }
  const files = new Set<string>();
  function include(names: string[]) {
    for (const name of names) {
      const file = available.get(name);
      if (file) { files.add(file); return; }
    }
  }
  for (const name of request.families) {
    // Reserve two slots for the text fallback families.
    if (files.size >= 14) break;
    if (name === 'calibri' || name === 'calibri light') include([name, 'carlito']);
    else if (name === 'cambria') include([name, 'caladea']);
    else if (name === 'times new roman') include([name, 'liberation serif']);
    else if (name === 'courier new' || name === 'courier') include([name, 'courier new', 'liberation mono']);
    else if (name === 'symbol') include([name, 'standard symbols ps']);
    else if (name === 'noto sans sc') include([name, 'noto sans cjk sc']);
    else include([name]);
  }
  include(sans);
  if (!sans.some(name => available.has(name)) && genericSans) {
    const installed = new Set(available.values());
    const fallback = genericSans().find(file => installed.has(file));
    if (fallback) files.add(fallback);
  }
  if (request.cjk && !cjk.some(name => files.has(available.get(name) ?? ''))) include(cjk);
  const missing = new Set(request.glyphs);
  function cover(file: string) {
    if (!missing.size) return;
    const charset = coverage.get(file);
    if (!charset) return;
    const before = missing.size;
    for (const range of charset.split(' ')) {
      const [low, high = low] = range.split('-').map(hex => Number.parseInt(hex, 16));
      for (const code of missing) if (low <= code && code <= high) missing.delete(code);
      if (!missing.size) break;
    }
    if (missing.size < before) files.add(file);
  }
  for (const file of files) cover(file);
  if (missing.size) {
    const rank = (file: string) => file.includes('NotoSans') && !file.includes('UI-') && file.endsWith('-Regular.ttf') ? 0 : 1;
    for (const file of [...coverage.keys()].sort((a, b) => rank(a) - rank(b))) {
      if (!missing.size || files.size >= 16) break;
      cover(file);
    }
  }
  return [...files];
}

export function systemFonts(request: OfficeFonts): string[] {
  if (process.platform !== 'linux') return [];
  try {
    const format = request.glyphs.size ? '%{family}\\t%{file}\\t%{charset}\\n' : '%{family}\\t%{file}\\n';
    const listing = fontconfig('/usr/bin/fc-list', [':weight=80:slant=0:width=100', '-f', format]);
    const genericSans = () => fontconfig('/usr/bin/fc-match', ['-s', '-f', '%{file}\\n', 'sans-serif']).split('\n');
    const paths = selectFonts(request, listing, genericSans).flatMap(file => {
      try {
        const path = realpathSync(file);
        return systemFont.test(path) ? [path] : [];
      } catch { return []; }
    });
    if (!paths.length) throw new Error('No system fonts');
    return paths;
  } catch {
    throw new Error('converter_unavailable');
  }
}
