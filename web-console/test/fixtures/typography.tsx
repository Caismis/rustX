import { createRoot } from 'react-dom/client';
import WorkbenchTerminal from '../../src/app/components/WorkbenchTerminal';
import type { WorkbenchRequest, WorkbenchResult } from '../../shared/workspaces/workbench';
import '../../src/components/ui/coss.css';
import '../../src/presentation/theme/reset.css';
import '../../src/presentation/theme/base.css';

/** One terminal line of 40 Latin cells and Chinese wide cells; later polls
 * hold until the terminal is disposed. Resizes are counted so the font swap
 * is observed as a refit, never as a restarted session. */
const resizes: { cols: number; rows: number }[] = [];
(window as unknown as { terminalResizes: typeof resizes }).terminalResizes = resizes;
let polled = false;
async function call(request: WorkbenchRequest, signal?: AbortSignal): Promise<WorkbenchResult> {
  if (request.kind === 'resize') resizes.push({ cols: request.cols, rows: request.rows });
  if (request.kind !== 'poll') return {};
  if (!polled) { polled = true; return { output: `${'M'.repeat(40)}\r\n中文路径 ok\r\n`, cursor: 1 }; }
  return new Promise((_, reject) => signal?.addEventListener('abort', () => reject(signal.reason)));
}
createRoot(document.getElementById('root')!).render(<div style={{ width: 800, height: 300, display: 'grid', gridTemplateColumns: 'minmax(0, 1fr)' }}><WorkbenchTerminal id="typography" call={call}/></div>);
