import { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { OriginalViewer } from '../../src/app/agent/OriginalViewer';
import { ToolPresentation } from '../../src/app/agent/ToolPresentation';
import { PagedOriginal, TEXT_PAGE } from '../../src/client/content-text';
import { Tool } from '../../src/app/agent/Tool';
import type { ForegroundToolExecution } from '../../../protocol/app-server/v100';
import '../../src/components/ui/coss.css';
import '../../src/presentation/theme/base.css';
import '../../src/presentation/theme/typography.css';
import '../../src/presentation/theme/reset.css';

const command = Array.from({ length: 36 }, (_, index) => `    printf 'command ${index + 1}\\n'`).join('\n');
const output = Array.from({ length: 48 }, (_, index) => `result ${index + 1}    preserved alignment`).join('\n') + '\n';
const tool = (id: string, name: string, args: object, text: string, toolId = 'tool-bash'): ForegroundToolExecution => ({committed_result_deferred:false,occurrence:{locator:{type:'by_message_id' as const,message_id:`message-${id}`},block_index:0},assembly_complete:true,
  message_id: `message-${id}`, call_id: id, block_index: 0, tool_id: toolId, name,
  state: { type: 'settled', arguments: JSON.stringify(args), result: { status: { type: 'success' }, exit_code: 0, duration_ms: "4", content: [{ type: 'text', text }] } },
});
const bash = tool('long-bash', 'bash', { command, description: 'Apply corrections and back up the document' }, output);
const generic = tool('generic', 'exa_search', { query: Array.from({ length: 40 }, (_, index) => `query ${index + 1}`) }, output, 'mcp.exa.search');
// Supply genuinely multiline original arguments to exercise the IN scrollport.
generic.state.arguments = JSON.stringify(JSON.parse(generic.state.arguments), null, 2);
const read = tool('read', 'read', { path: '/workspace/report.md' }, 'one\ntwo\nthree', 'tool-read');
const edit = tool('edit', 'edit', { path: '/workspace/report.md', edits: [{ oldText: 'one', newText: 'two' }] }, 'Updated report.md', 'tool-edit');
const search = tool('search', 'grep', { pattern: 'report' }, 'report.md:1:one\nreport.md:2:two', 'tool-grep');
function PagedMcp() {
  const bytes = new TextEncoder().encode(('x'.repeat(1024) + '\n').repeat(200));
  const original = new PagedOriginal(async offset => {
    const end = Math.min(offset + TEXT_PAGE, bytes.length);
    return { bytes: bytes.slice(offset, end), next: end < bytes.length ? end : undefined };
  }, bytes.length);
  return <ToolPresentation panelId="paged" sourceName="catalog" tool={{
    tool_id: 'mcp:sha256:paged', name: 'lookup', state: { type: 'assembled', arguments: '' },
    committed_result: { status: { type: 'success' }, duration_ms: '9', content: [
      { type: 'text', text: 'Found one document' }, { type: 'json', value: { matches: 1 } },
    ] },
  }} placeholder={<OriginalViewer source={original} owned={() => true}/>}/>;
}

function Fixture() {
  const [running, setRunning] = useState(false);
  if (location.search === '?paged-mcp') return <main><PagedMcp/></main>;
  return <main style={{ maxWidth: 760, margin: '24px auto', padding: 16 }}>
    <h1>Tool details</h1>
    <button type="button" onClick={() => setRunning(value => !value)}>Toggle running</button>
    <Tool tool={running ? { ...bash, state: { type: 'running', arguments: bash.state.arguments } } : bash}/>
    <Tool tool={generic}/><Tool tool={read}/><Tool tool={edit}/><Tool tool={search}/>
    <Tool tool={{ ...tool('failure', 'bash', { command: 'false', description: 'Original description' }, 'Native failure'), state: { type: 'settled', arguments: "{\"command\":\"false\"}", result: { status: { type: 'failed', error: 'Native failure' }, exit_code: 1, duration_ms: "4" } } }}/>
  </main>;
}
createRoot(document.getElementById('root')!).render(<Fixture/>);
