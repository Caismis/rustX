import { parentPort, workerData } from 'node:worker_threads';
import { inspectOoxml } from './ooxml.ts';
import { OfficeFonts, systemFonts } from './office-fonts.ts';
try {
  const fonts = new OfficeFonts();
  inspectOoxml(workerData.bytes, workerData.extension, fonts);
  parentPort!.postMessage({ result: systemFonts(fonts) });
}
catch (error) {
  const code = error instanceof Error ? error.message : '';
  parentPort!.postMessage({ error: ['too_large', 'archive_rejected', 'parser_limit', 'converter_unavailable'].includes(code) ? code : 'malformed' });
}
