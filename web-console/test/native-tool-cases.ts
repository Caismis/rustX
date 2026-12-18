import type { ForegroundToolExecution, TodoSnapshot, ToolExecutionResult } from '../../protocol/app-server/v100';

const text = (value: string): ToolExecutionResult['content'] => [{ type: 'text', text: value }];
const json = (value: unknown): ToolExecutionResult['content'] => [{ type: 'json', value: value as never }];
export function nativeTool(id: string, name: string, args: object, content: ToolExecutionResult['content'], todo?: TodoSnapshot): ForegroundToolExecution {
  return { call_id: name, tool_id: id, name, message_id: `message-${name}`, block_index: 0, occurrence: { locator: { type: 'by_message_id', message_id: `message-${name}` }, block_index: 0 }, assembly_complete: true, committed_result_deferred: false,
    state: { type: 'settled', arguments: JSON.stringify(args), result: { status: { type: 'success' }, duration_ms: '30000', content, ...(todo && { todo_effects: [{ snapshot: todo }] }) } } };
}
export const goalResult = { goal: { id: 'goal-native', revision: 3, objective: '核对原生工具的显示与交互', phase: 'blocked', blockedReason: '等待构建环境恢复', maxGoalRounds: 10, roundsStarted: 3 }, activation: 'disarmed' };
export const jobResult = { job: { id: 'exec-native-sleep', kind: 'bash', label: 'sleep 30', owner_agent_id: 'root', status: 'completed', started_at: null, exit_code: 0 },
  output: '开始: 2026-10-19 23:03:13 CST\n结束: 2026-10-19 23:03:43 CST\n', truncated: false, timed_out: false };
const todo: TodoSnapshot = { todos: [{ content: '核对原生工具注册表', status: 'completed' }, { content: '检查聊天流和轨迹', status: 'in_progress' }], counts: { pending: 0, inProgress: 1, completed: 1 } };
export const nativeToolCases = [
  nativeTool('tool-bash', 'bash', { command: 'printf done', description: '核对命令输出' }, json({ output: 'done\n' })),
  nativeTool('tool-read', 'read', { path: '/workspace/report.md', offset: 5 }, text('report line 5\nreport line 6')),
  nativeTool('tool-write', 'write', { path: '/workspace/report.md', content: 'new report\n' }, text('Successfully wrote to /workspace/report.md')),
  nativeTool('tool-edit', 'edit', { path: '/workspace/report.md', edits: [{ oldText: 'old report', newText: 'new report' }] }, text('Successfully replaced text in /workspace/report.md.')),
  nativeTool('tool-find', 'find', { pattern: '*.md' }, text('report.md\nnotes.md')),
  nativeTool('tool-grep', 'grep', { pattern: 'report' }, text('report.md:5: report\nnotes.md:2: report')),
  nativeTool('tool-ls', 'ls', { path: '/workspace' }, text('report.md\nnotes.md')),
  nativeTool('tool-present', 'present', { files: [{ path: '/workspace/report.md' }] }, text('Presented report.md')),
  nativeTool('tool-ask-user', 'ask_user_question', { questions: [{ id: 'mode', question: '选择展示模式', header: '模式', options: [{ label: '标准' }, { label: '紧凑' }] }] }, json({ answers: [{ id: 'mode', selected: ['标准'] }] })),
  nativeTool('tool-job_list', 'job_list', {}, json({ jobs: [jobResult.job] })),
  nativeTool('tool-job_output', 'job_output', { job_id: jobResult.job.id }, json(jobResult)),
  nativeTool('tool-job_kill', 'job_kill', { job_id: jobResult.job.id }, json({ job: jobResult.job, outcome: 'already_finished' })),
  nativeTool('tool-subagent', 'subagent', { agent: 'explore', description: '核对原生工具', prompt: '检查源代码中的注册表' }, json({ agent_id: 'child-native', status: 'running', agent: 'explore', activation_id: 'activation-first' })),
  nativeTool('tool-list_agents', 'list_agents', {}, json({ running: 1, agents: [{ agent_id: 'child-native', description: '核对原生工具', status: 'running', agent: 'explore' }] })),
  nativeTool('tool-send_message', 'send_message', { agent_id: 'child-native', message: '请继续检查工具详情' }, json({ agent_id: 'child-native', activation_id: 'activation-first', activation_started: false })),
  nativeTool('tool-wait_agent', 'wait_agent', { agent_id: 'child-native' }, json({ agent_id: 'child-native', reason: 'agent_completed', status: 'completed' })),
  nativeTool('tool-interrupt_agent', 'interrupt_agent', { agent_id: 'child-native' }, json({ agent_id: 'child-native', activation_id: 'activation-first', outcome: 'stopped', background_job_ids: [] })),
  ...['create_goal', 'get_goal', 'update_goal'].map(name => nativeTool(`native.${name}`, name, name === 'create_goal' ? { objective: goalResult.goal.objective } : name === 'update_goal' ? { action: 'blocked', goal_id: goalResult.goal.id, revision: goalResult.goal.revision, blocked_reason: goalResult.goal.blockedReason } : {}, json(goalResult))),
  nativeTool('tool-todo-write', 'todo_write', { todos: todo.todos }, text('0 pending, 1 in progress, 1 completed'), todo),
  nativeTool('tool-workflow-review', 'review', { source: '/workspace/report.md' }, json({ report: 'Workflow-defined output', score: 1 })),
];
