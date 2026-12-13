import { createRoot } from 'react-dom/client';
import type { CatalogRule } from '../../../protocol/app-server/v91';
import { App } from '../../src/app/App';
import { schedulerFixture, task, workflowFixture, nodeA } from '../scheduler-fixture';
import { localeController } from '../../src/locale/controller';
import { sourceReceipt } from '../fixture';
import '../../src/components/ui/coss.css';
import '../../src/presentation/theme/base.css';
import '../../src/presentation/theme/gradient-shadow-text.css';
import '../../src/presentation/theme/design-platform.css';
import '../../src/presentation/theme/reset.css';
import '../../src/app/console.css';
const params = new URLSearchParams(location.search), zh = params.get('locale') === 'zh';
localeController.setLocale(zh ? 'zh' : 'en');
document.body.toggleAttribute('data-ds-dark-theme', params.get('theme') === 'dark');
const daily = task(zh ? '检查仓库最新变更' : 'Review repository changes');
daily.prompt = zh ? '检查仓库最新变更，汇总需要关注的事项，并给出下一步建议。' : 'Review the latest repository changes, summarize anything that needs attention, and suggest next steps.';
const paused = task(zh ? '整理研究笔记' : 'Organize research notes', 'A', '2'); paused.status = 'paused';
paused.rrule = 'DTSTART:20261001T100000Z\nRRULE:FREQ=HOURLY'; paused.timezone = 'UTC'; paused.scheduledAt = paused.scheduledAtLocal = null;
const once = task(zh ? '准备发布说明' : 'Prepare release notes', 'B', '3'); once.rrule = 'DTSTART:20281103T020000Z\nRRULE:FREQ=DAILY;COUNT=1';
once.target = { kind: 'new' }; once.timezone = 'UTC'; once.scheduledAt = once.scheduledAtLocal = '2028-11-03T02:00:00Z';
const workflow = workflowFixture().task; workflow.id = '4'; workflow.title = zh ? '每周代码评审摘要' : 'Weekly code review summary';
const f = schedulerFixture(params.has('empty') ? [] : [daily, paused, once, workflow]);
f.server.nodeSnapshots.set(nodeA, f.server.snapshots.get('A')!);
f.server.workspaceHost.classifyLocations = async cwds => cwds.map(cwd => ({ authorized: true, workspaceId: cwd.endsWith('/B') ? 'workspace-b' : 'workspace-a' }));
const readWorkspace = f.server.workspaceHost.configureWorkspace!;
f.server.workspaceHost.configureWorkspace = async (id, endpoint, operation) => {
  const result = await readWorkspace(id, endpoint, { kind: 'read' });
  if (result.kind !== 'read') throw Error('read');
  const projection = result.projection;
  if (operation.kind === 'write') return { kind: 'write', commit: { acknowledgement: sourceReceipt(projection), reread: { status: 'observed', projection } } };
  if (operation.kind === 'model_probe') return { kind: 'model_probe', outcome: 'connected' };
  if (operation.kind === 'mcp_probe') return { kind: 'mcp_probe', result: { id: operation.id, revision: operation.expected_revision, outcome: 'reachable' } };
  return { kind: operation.kind, projection };
};
if (params.has('hooks')) {
  // One unbreakable tool identity exercises the stacked-card table layout.
  const rules: CatalogRule[] = [
    { id: 'review', phase: 'pre_tool_use', handler: 'command', tool_id: `mcp:repository:${'long_tool_name_'.repeat(6)}check`, source: 'user', source_file: '/home/me/.config/rustx/hooks/review.hook.toml', status: 'active' },
    { id: 'unavailable', phase: 'stop', handler: 'mcp_tool', source: 'user', source_file: '/home/me/.config/rustx/hooks/check.hook.toml', status: 'handler_unavailable' },
  ];
  f.server.handlers.set('hooks/list', () => ({ type: 'hook_catalog', rules }));
}
await f.server.connect();
localStorage.removeItem('rustx-console-view-v3');
Object.assign(window, { schedulerFixture: {
  requests: () => f.server.requests.map(row => row.request),
  changeTitle: () => { const row = f.rows.get(daily.id)!; f.rows.set(row.id, { ...row, title: zh ? '其他窗口已修改' : 'Changed in another window', revision: String(BigInt(row.revision) + 1n) }); f.notify(); },
} });
Object.assign(window, { schedulerRecovery: {
  hold: (held: boolean) => { if (held) f.server.held.add('schedule/command'); else f.server.held.delete('schedule/command'); },
  reconnect: async () => { f.server.socket.close(); await f.server.connect(); },
  complete: () => { const request = f.server.requests.filter(row => row.request.method === 'schedule/command').at(-1)?.request; if (!request) throw Error('No retained command'); f.server.reply(request); },
  commands: () => f.server.requests.flatMap(row => row.request.method === 'schedule/command' ? [row.request.params.command] : []),
} });
createRoot(document.getElementById('root')!).render(<App client={f.server.client} workspaceHost={f.server.workspaceHost}/>);
