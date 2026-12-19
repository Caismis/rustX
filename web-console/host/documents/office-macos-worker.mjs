import { createReadStream } from 'node:fs';
import { pipeline } from 'node:stream/promises';
import { pathToFileURL } from 'node:url';
const [entry, inputPath] = process.argv.slice(2);
const { createConverter } = await import(pathToFileURL(entry).href);
const converter = await createConverter({
  fontMetadataCacheDirectory: false,
  fontDirectories: ['/System/Library/Fonts', '/Library/Fonts'],
  timeoutMs: 60000, maxInputBytes: 50 * 1024 * 1024, maxOutputBytes: 100 * 1024 * 1024,
  maxArchiveEntries: 10000, maxUncompressedBytes: 250 * 1024 * 1024, maxImageResolution: 192,
});
try {
  const outputPath = process.cwd() + '/output.pdf';
  await converter.render({ inputPath, outputPath });
  await pipeline(createReadStream(outputPath), process.stdout);
} finally { await converter.dispose(); }
