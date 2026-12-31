import { appendFileSync } from 'node:fs';

// Playwright emits its JSON only at the end. Preserve progress on job timeout.
export default class Progress {
  onTestEnd(test, result) {
    const event = { id: test.id, status: result.status };
    if (result.error) event.error = result.error.message?.slice(0, 300);
    appendFileSync(`${process.env.PLAYWRIGHT_JSON_OUTPUT_FILE}.events`, `${JSON.stringify(event)}\n`);
  }
}
