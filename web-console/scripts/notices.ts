import { readFileSync, readdirSync, realpathSync, existsSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
const root = resolve(import.meta.dirname, '..');
function locate(from: string, name: string): string {
  for (let at = from; ; at = dirname(at)) {
    const candidate = join(at, 'node_modules', name, 'package.json');
    if (existsSync(candidate)) return realpathSync(candidate);
    if (dirname(at) === at) throw new Error(`Missing installed dependency ${name}`);
  }
}
const packages = new Map<string, string>();
/** Reviewed packages that declare a license but publish no license file. Each
 * is pinned to one exact version and one declared license, so an upgrade or a
 * license change fails closed instead of inheriting this record. */
const declaredOnly: Record<string, { license: string | undefined; notice: string }> = {
  '@lobehub/icons-static-svg 1.102.0': { license: 'MIT', notice: readFileSync(join(root, 'licenses/lobehub-icons-static-svg-1.102.0.txt'), 'utf8') },
  '@uiw/react-codemirror 4.25.12': { license: 'MIT', notice: readFileSync(join(root, 'licenses/react-codemirror-4.25.12.txt'), 'utf8') },
  '@uiw/codemirror-extensions-basic-setup 4.25.12': { license: 'MIT', notice: readFileSync(join(root, 'licenses/react-codemirror-4.25.12.txt'), 'utf8') },
  '@fortune-sheet/core 1.0.4': { license: 'MIT', notice: readFileSync(join(root, 'licenses/fortune-sheet-1.0.4.txt'), 'utf8') },
  '@fortune-sheet/react 1.0.4': { license: 'MIT', notice: readFileSync(join(root, 'licenses/fortune-sheet-1.0.4.txt'), 'utf8') },
  'brotli 1.3.3': { license: 'MIT', notice: readFileSync(join(root, 'licenses/brotli-1.3.3.txt'), 'utf8') },
  'dfa 1.2.0': { license: 'MIT', notice: 'License: MIT, as declared in the published package manifest. This distribution contains no standalone license text. Project: https://github.com/devongovett/dfa' },
  'fontkit 2.0.4': { license: 'MIT', notice: 'License: MIT, as declared in the published package manifest and README. This distribution contains no standalone license text. Project: https://github.com/foliojs/fontkit' },
  'isarray 1.0.0': { license: 'MIT', notice: readFileSync(join(root, 'licenses/isarray-1.0.0.txt'), 'utf8') },
  'saxes 5.0.1': { license: 'ISC', notice: readFileSync(join(root, 'licenses/saxes-5.0.1.txt'), 'utf8') },
  'binary 0.3.0': { license: 'MIT', notice: readFileSync(join(root, 'licenses/binary-0.3.0.txt'), 'utf8') },
  'chainsaw 0.1.0': { license: 'MIT/X11', notice: readFileSync(join(root, 'licenses/chainsaw-0.1.0.txt'), 'utf8') },
  'buffers 0.1.1': { license: undefined, notice: readFileSync(join(root, 'licenses/buffers-0.1.1.txt'), 'utf8') },
  '@nodable/entities 3.1.0': { license: 'MIT', notice: readFileSync(join(root, 'licenses/nodable-entities-3.1.0.txt'), 'utf8') },
  'saxes 6.0.0': { license: 'ISC', notice: readFileSync(join(root, 'licenses/saxes-6.0.0.txt'), 'utf8') },
  '@iconify-json/lucide 1.2.144': { license: 'ISC', notice: readFileSync(join(root, 'licenses/iconify-json-lucide-1.2.144.txt'), 'utf8') },
  '@lit-labs/ssr-dom-shim 1.6.0': { license: 'BSD-3-Clause', notice: readFileSync(join(root, 'licenses/lit-ssr-dom-shim-1.6.0.txt'), 'utf8') },
  'client-only 0.0.1': {
    license: 'MIT',
    notice: 'License: MIT, as declared in the package manifest; the published package contains no license file.\n'
      + 'An empty marker module (index.js is empty; error.js throws a fixed message) published by the React project, https://github.com/facebook/react. Required by react-aria-components.',
  },
};
const playgroundLicenseRoot = join(root, 'licenses/playground');
const playgroundManifests = JSON.parse(readFileSync(join(playgroundLicenseRoot, 'published-manifests.json'), 'utf8')) as
  Record<string, { license: string; upstream: string; file?: string }>;
for (const [name, source] of Object.entries(playgroundManifests)) {
  const notice = source.file ? readFileSync(join(playgroundLicenseRoot, source.file), 'utf8')
    : `License: ${source.license}, as declared in the published package manifest. No standalone license text in the distribution. Project: ${source.upstream}`;
  declaredOnly[name] = { license: source.license, notice };
}
function visit(file: string) {
  const pkg = JSON.parse(readFileSync(file, 'utf8'));
  const key = `${pkg.name} ${pkg.version}`;
  if (packages.has(key)) return;
  const files = readdirSync(dirname(file)).filter(name => /^(license|licence|copying|notice)(\.|$)/i.test(name) || name === 'LICENSE-MIT.txt').sort();
  const declared = declaredOnly[key];
  if (!files.length && declared) {
    if (pkg.license !== declared.license) throw new Error(`Declared license changed: ${key}`);
    packages.set(key, declared.notice);
    for (const name of Object.keys(pkg.dependencies ?? {})) visit(locate(dirname(file), name));
    return;
  }
  if (!files.length) throw new Error(`Missing license text: ${key}`);
  // License wording is preserved. Normalize line endings here and trailing
  packages.set(key, files.map(name => readFileSync(join(dirname(file), name), 'utf8').replace(/\r\n/g, '\n')).join('\n'));
  for (const name of Object.keys(pkg.dependencies ?? {})) visit(locate(dirname(file), name));
}
const manifest = JSON.parse(readFileSync(join(root, 'package.json'), 'utf8'));
for (const name of Object.keys(manifest.dependencies)) visit(locate(root, name));
for (const [name, version] of Object.entries(manifest.optionalDependencies)) {
  if (name.startsWith('@deepseek-ai/libreoffice-kit-linux-')) {
    packages.set(`${name} ${version}`, 'MPL-2.0. The installed Linux engine includes licenses/ for LibreOffice and third-party notices and sources/ for source and build information.');
  }
}
// PDF.js ships separately licensed font/CMap data, now included in the lazy reader.
const pdfPackage = locate(root, 'pdfjs-dist'), pdfVersion = JSON.parse(readFileSync(pdfPackage, 'utf8')).version;
for (const asset of ['cmaps/LICENSE', 'standard_fonts/LICENSE_FOXIT', 'standard_fonts/LICENSE_LIBERATION']) {
  packages.set(`pdfjs-dist ${pdfVersion} (${asset})`, readFileSync(join(dirname(pdfPackage), asset), 'utf8'));
}
// The CAD package's compiled OCCT closure has its own distributed license text.
const cadPackage = locate(root, 'occt-import-js');
const cadVersion = JSON.parse(readFileSync(cadPackage, 'utf8')).version;
for (const asset of ['dist/license.occt-import-js.txt', 'dist/license.occt.txt']) {
  packages.set(`occt-import-js ${cadVersion} (${asset})`, readFileSync(join(dirname(cadPackage), asset), 'utf8').replace(/\r\n/g, '\n'));
}
packages.set('Lucide 0.468.0 (vendored git-fork and wrench icons)', readFileSync(join(root, 'public/LICENSE-Lucide.txt'), 'utf8'));
packages.set('MiSans 4.009 (bundled UI font, src/presentation/theme/fonts/MiSansVF.ttf)', readFileSync(join(root, 'licenses/misans-4.009.txt'), 'utf8'));
packages.set('JetBrains Mono 2.304 (bundled code font, src/presentation/theme/fonts/JetBrainsMono[wght].ttf)', readFileSync(join(root, 'licenses/jetbrains-mono-2.304.txt'), 'utf8'));
packages.set('CopilotKit A2UI Playground (catalog renderers, examples and styles)', readFileSync(join(root, 'src/presentation/markdown/vendor/playground/LICENSE'), 'utf8'));
packages.set('coss ui 11f4620 (vendored Playground primitives and palette)', readFileSync(join(root, 'src/presentation/markdown/vendor/playground/components/ui/LICENSE'), 'utf8'));
packages.set('Google A2UI Express parser (vendored)', readFileSync(join(root, 'src/presentation/markdown/vendor/a2ui-express/LICENSE'), 'utf8'));
const output = 'Production install dependency notices for rustX Web Console\nIncludes the complete pinned install closure; only selected modules enter the browser bundle.\nModified CAD runtime source and rebuild instructions: cad-runtime-source/README.md\n\n' + [...packages].sort(([a], [b]) => a.localeCompare(b)).map(([name, license]) => `===== ${name} =====\n${license.trim().replace(/[ \t]+$/gm, '')}\n`).join('\n');
const path = join(root, 'public/THIRD-PARTY-NOTICES.txt');
if (process.argv.includes('--write')) writeFileSync(path, output);
else if (readFileSync(path, 'utf8') !== output) throw new Error('Dependency notices drifted: run node scripts/notices.ts --write');
console.log(`Verified notices for ${packages.size} production packages`);
