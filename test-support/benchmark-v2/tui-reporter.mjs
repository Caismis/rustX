import { relative } from 'node:path';

export default async function* report(events) {
  for await (const { type, data } of events) {
    if (type !== 'test:pass' && type !== 'test:fail') continue;
    const { file, name, skip, todo, details } = data;
    const status = skip || todo ? 'skipped' : type === 'test:pass' ? 'passed' : 'failed';
    const error = details.error?.cause ?? details.error;
    yield `OWNER ${JSON.stringify([relative(process.cwd(), file), name, status, error?.message ?? details.error?.message, details.error?.failureType])}\n`;
  }
}
