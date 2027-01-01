import { afterEach, expect, it, vi } from 'vitest';
import { localeController } from '../src/locale/controller';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import type { ForegroundToolExecution, QuestionSpecification, QuestionnaireSubmission } from '../../protocol/app-server/v109';
import { Questionnaire } from '../src/app/agent/Questionnaire';
import { askUserRecord, askUserRow } from '../src/bindings/ask-user';
import { QuestionRow } from '../src/presentation/agent/QuestionRow';
import { AgentTranscript } from '../src/app/agent/AgentTranscript';
import { snapshot } from './fixture';

afterEach(cleanup);

const choice = (header: string, labels: string[], multi = false): QuestionSpecification => ({
  header, question: `${header}?`,
  answer: multi
    ? { type: 'multi_choice', min_selected: 1, max_selected: labels.length, allow_custom: true, options: labels.map(label => ({ label, description: `${label} trade-off` })) }
    : { type: 'single_choice', allow_custom: true, options: labels.map(label => ({ label, description: `${label} trade-off` })) },
});
function flow(questions: QuestionSpecification[]) {
  const result: { submitted?: QuestionnaireSubmission; declined: number } = { declined: 0 };
  render(<Questionnaire questions={questions} disabled={false} onSubmit={value => { result.submitted = value; }} onDecline={() => { result.declined++; }}/>);
  return result;
}
const primary = (name: string) => screen.getByRole('button', { name }) as HTMLButtonElement;

it('returns to the first overlong field and keeps later answers', () => {
  const result = flow([{ header: 'ID', question: 'ID?', answer: { type: 'text', max_length: 2 } }, choice('Next', ['A', 'B'])]);
  fireEvent.change(screen.getByRole('textbox'), { target: { value: '😀尾x' } });
  fireEvent.click(primary('Next question'));
  fireEvent.click(screen.getByRole('radio', { name: 'B' }));
  fireEvent.click(primary('Submit'));
  expect(result.submitted).toBeUndefined();
  expect(screen.getByRole('status').textContent).toContain('2 Unicode scalars');
  const field = screen.getByRole('textbox') as HTMLTextAreaElement;
  expect(field.value).toBe('😀尾x');
  fireEvent.change(field, { target: { value: '😀尾' } });
  fireEvent.keyDown(field, { key: 'Enter' });
  fireEvent.click(primary('Submit'));
  expect(result.submitted?.answers).toEqual([
    { question_index: 0, answer: { type: 'text', value: { value: '😀尾' } } },
    { question_index: 1, answer: { type: 'option', value: { option_index: 1 } } },
  ]);
});

for (const question of [choice('Single', ['A', 'B']), choice('Multi', ['A', 'B'], true),
  { header: 'Notes', question: 'Notes?', answer: { type: 'text' } } as const]) {
  it(`keeps an oversized ${question.header} draft editable until corrected`, () => {
    const result = flow([question]);
    const field = screen.getByRole('textbox') as HTMLTextAreaElement;
    const valid = '😀'.repeat(4094) + 'e\u0301';
    fireEvent.change(field, { target: { value: valid + '尾' } });
    fireEvent.click(primary('Submit'));
    expect(result.submitted).toBeUndefined();
    expect(screen.getByRole('status').textContent).toContain('4096 Unicode scalars');
    expect(field.value).toBe(valid + '尾');
    fireEvent.change(field, { target: { value: valid } });
    fireEvent.keyDown(field, { key: 'Enter' });
    expect(result.submitted?.answers[0]?.answer).toEqual(question.answer.type === 'text'
      ? { type: 'text', value: { value: valid } } : { type: 'custom', value: { answer: valid } });
  });
}

it('seeds all marked multi-choice indices and Enter submits the draft rather than the focused option', () => {
  const result = flow([choice('Checks', ['First（推荐）', 'Unmarked', 'Third (Recommended)'], true)]);
  const unmarked = screen.getByRole('checkbox', { name: 'Unmarked' });
  expect(screen.getByRole('checkbox', { name: 'Third' }).getAttribute('aria-checked')).toBe('true');
  expect(document.getElementById(unmarked.getAttribute('aria-describedby')!)?.textContent).toBe('Unmarked trade-off');
  fireEvent.keyDown(unmarked, { key: 'Enter' });
  expect(result.submitted).toEqual({ answers: [{ question_index: 0, answer: { type: 'options', value: { option_indices: [0, 2] } } }] });
});

it('renders a submitted ask_user_question receipt at settlement with native labels and skipped questions visible', () => {
  const current = snapshot();
  const receipt = { attempt_id: 'attempt', turn_id: 'turn', interaction_id: 'ask', timestamp: '2026-11-03T06:44:00Z' };
  current.transcript.entries = [
    { cursor: '1', item: { ...receipt, type: 'interaction_requested', event_id: 'ask-start', subject: { type: 'questionnaire',
      invocation_id: { caller: 'agent', call_id: 'call' }, requester: { tool_id: 'tool-ask-user', tool_name: 'ask_user_question', origin: 'builtin' },
      questionnaire: { questions: [choice('Skipped', ['A']), choice('Checks', ['Browser', 'Unit'], true)] } } } },
    { cursor: '2', item: { ...receipt, type: 'interaction_settled', event_id: 'ask-end', settlement: { type: 'questionnaire_submitted',
      submission: { answers: [{ question_index: 1, answer: { type: 'options', value: { option_indices: [1, 0] } } }] } } } },
  ];
  render(<AgentTranscript snapshot={current}/>);
  const bubble = screen.getByRole('article', { name: 'Recorded answers' });
  expect(Array.from(bubble.querySelectorAll('dd'), answer => answer.textContent)).toEqual(['Not answered', 'Unit, Browser']);
  expect(bubble.querySelector('time')?.dateTime).toBe(receipt.timestamp);
  expect(bubble.querySelector('[aria-expanded]')).toBeNull();
});

it('a recommended first choice is the implicit draft and a single choice advances to the next question', () => {
  const result = flow([choice('Direction', ['Keep (Recommended)', 'Drop']), choice('Coverage', ['Unit', 'Browser'], true)]);
  expect(screen.getByRole('radio', { name: 'Keep' }).getAttribute('aria-checked')).toBe('true');
  expect(screen.getByText('Recommended')).toBeTruthy();
  fireEvent.click(screen.getByRole('radio', { name: 'Drop' }));
  expect(screen.getByText('Coverage?')).toBeTruthy();
  expect(screen.getByText('2 / 2')).toBeTruthy();
  expect(primary('Submit').disabled).toBe(true);
  fireEvent.click(screen.getByRole('checkbox', { name: 'Unit' }));
  fireEvent.click(screen.getByRole('checkbox', { name: 'Browser' }));
  fireEvent.click(primary('Submit'));
  expect(result.submitted).toEqual({ answers: [
    { question_index: 0, answer: { type: 'option', value: { option_index: 1 } } },
    { question_index: 1, answer: { type: 'options', value: { option_indices: [0, 1] } } },
  ] });
});

it('the always-visible custom row replaces the selection and Enter continues while Shift+Enter breaks a line', () => {
  const result = flow([choice('Direction', ['Keep', 'Drop']), choice('Scope', ['Small', 'Large'])]);
  fireEvent.click(screen.getByRole('radio', { name: 'Keep' }));
  fireEvent.click(screen.getByRole('button', { name: 'Previous question' }));
  const custom = screen.getByPlaceholderText('Type your answer') as HTMLTextAreaElement;
  fireEvent.change(custom, { target: { value: 'Neither' } });
  expect(screen.getByRole('radio', { name: 'Keep' }).getAttribute('aria-checked')).toBe('false');
  fireEvent.keyDown(custom, { key: 'Enter', shiftKey: true });
  expect(screen.getByText('Direction?')).toBeTruthy();
  fireEvent.keyDown(custom, { key: 'Enter' });
  expect(screen.getByText('Scope?')).toBeTruthy();
  fireEvent.click(screen.getByRole('radio', { name: 'Large' }));
  fireEvent.click(primary('Submit'));
  expect(result.submitted).toEqual({ answers: [
    { question_index: 0, answer: { type: 'custom', value: { answer: 'Neither' } } },
    { question_index: 1, answer: { type: 'option', value: { option_index: 1 } } },
  ] });
});

it('a skipped question is omitted, an unvisited one blocks submission on its own page, and dismiss declines the set', () => {
  const result = flow([choice('First', ['A', 'B']), choice('Second', ['C', 'D']), choice('Third', ['E', 'F'])]);
  fireEvent.click(screen.getByRole('button', { name: 'Skip' }));
  expect(screen.getByText('Second?')).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: 'Next question' }));
  fireEvent.click(screen.getByRole('radio', { name: 'F' }));
  fireEvent.click(primary('Submit'));
  expect(result.submitted).toBeUndefined();
  expect(screen.getByText('Second?')).toBeTruthy();
  expect(screen.getByRole('status').textContent).toBe('Please complete this question first.');
  fireEvent.click(screen.getByRole('radio', { name: 'C' }));
  fireEvent.click(primary('Submit'));
  expect(result.submitted).toEqual({ answers: [
    { question_index: 1, answer: { type: 'option', value: { option_index: 0 } } },
    { question_index: 2, answer: { type: 'option', value: { option_index: 1 } } },
  ] });
  fireEvent.click(screen.getByRole('button', { name: 'Dismiss all questions' }));
  expect(result.declined).toBe(1);
});

it('collapsing keeps the header strip and the draft', () => {
  flow([choice('Direction', ['Keep', 'Drop']), choice('Scope', ['Small', 'Large'])]);
  fireEvent.click(screen.getByRole('radio', { name: 'Keep' }));
  fireEvent.click(screen.getByRole('button', { name: 'Collapse the question card' }));
  expect(screen.getByText('Scope?')).toBeTruthy();
  expect(screen.queryByRole('radio')).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: 'Expand the question card' }));
  fireEvent.click(screen.getByRole('button', { name: 'Previous question' }));
  expect(screen.getByRole('radio', { name: 'Keep' }).getAttribute('aria-checked')).toBe('true');
});

const asked = JSON.stringify({ questions: [
  { id: 'direction', header: 'Direction', question: 'Which direction?' },
  { id: 'scope', header: 'Scope', question: 'Which scope?', multi_select: true, options: [{ label: 'Unit' }, { label: 'Browser' }] },
] });
const call = (state: ForegroundToolExecution['state']): ForegroundToolExecution =>
  ({committed_result_deferred:false,occurrence:{locator:{type:'by_message_id' as const,message_id:'m'},block_index:0},assembly_complete:true, message_id: 'm', block_index: 0, call_id: 'call-ask', tool_id: 'tool-ask-user', name: 'ask_user_question', state });
const settled = (status: { type: string }, value?: unknown) => call({ type: 'settled', arguments: asked,
  result: { status, duration_ms: "0", content: value === undefined ? [] : [{ type: 'json', value }] } } as ForegroundToolExecution['state']);

it('the native ask_user_question record projects its verdict and pairs answers by authored ID', () => {
  expect(askUserRow(call({ type: 'running', arguments: '{"questions":[' }))).toEqual({ id: 'call-ask', verdict: 'waiting' });
  expect(askUserRow(settled({ type: 'success' }, { answers: [
    { id: 'scope', selected: ['Unit', 'Browser'] }, { id: 'direction', selected: [] },
  ] }))).toEqual({ id: 'call-ask', verdict: 'answered', answered: 1, total: 2, questions: [
    { question: 'Which direction?', answers: [] }, { question: 'Which scope?', answers: ['Unit', 'Browser'] },
  ] });
  expect(askUserRow(settled({ type: 'success' }, { answers: [{ id: 'scope', selected: [] }, { id: 'direction', selected: [] }] }))).toMatchObject({ verdict: 'answered', answered: 0 });
  expect(askUserRow(settled({ type: 'cancelled' }))).toEqual({ id: 'call-ask', verdict: 'interrupted', questions: ['Which direction?', 'Which scope?'] });
  expect(askUserRow(settled({ type: 'failed' }))).toBeUndefined();
  expect(askUserRow(settled({ type: 'success' }, { answers: [{ id: 'unknown', selected: [] }, { id: 'direction', selected: [] }] }))).toBeUndefined();
  expect(askUserRow(settled({ type: 'success' }, { answers: [{ id: 'scope', selected: [] }, { id: 'scope', selected: [] }] }))).toBeUndefined();
});

it('the question row summarizes the verdict and expands to the read-only record', () => {
  const row = askUserRow(settled({ type: 'success' }, { answers: [{ id: 'direction', custom: 'Fly a plane', selected: [] }, { id: 'scope', selected: [] }] }))!;
  render(<QuestionRow row={row}/>);
  expect(screen.getByText('Ask question')).toBeTruthy();
  expect(screen.getByText('1/2 answered')).toBeTruthy();
  expect(screen.queryByText('Fly a plane')).toBeNull();
  fireEvent.click(screen.getByText('1/2 answered'));
  expect(screen.getByText('Which direction?')).toBeTruthy();
  expect(screen.getByText('Fly a plane')).toBeTruthy();
  expect(screen.getByText('Not answered')).toBeTruthy();
  cleanup();
  render(<QuestionRow row={askUserRow(call({ type: 'running', arguments: asked }))!}/>);
  expect(screen.getByText('waiting')).toBeTruthy();
});

it('ask_user_question interaction audits are told by the call row, while other questionnaires keep their audit', async () => {
  const s = snapshot();
  const questionnaire = { questions: [{ header: 'Direction', question: '[Which direction?](https://example.test/)', answer: { type: 'single_choice' as const, allow_custom: true, options: [{ label: 'Keep', description: 'Keep it.' }, { label: 'Drop', description: 'Drop it.' }] } }] };
  const requested = (interaction_id: string, tool_id: string) => ({ type: 'interaction_requested' as const, event_id: `${interaction_id}-requested`, timestamp: '2026-10-06T00:00:00Z', attempt_id: 'a', turn_id: 't', interaction_id,
    subject: { type: 'questionnaire' as const, invocation_id: { caller: 'agent' as const, call_id: `${interaction_id}-call` }, requester: { tool_id, tool_name: tool_id, origin: interaction_id === 'ask' ? 'builtin' as const : { mcp: { server_id: 'calendar' } } }, questionnaire } });
  const settled = (interaction_id: string) => ({ type: 'interaction_settled' as const, event_id: `${interaction_id}-settled`, timestamp: '2026-10-06T00:00:01Z', attempt_id: 'a', turn_id: 't', interaction_id, settlement: { type: 'questionnaire_declined' as const } });
  s.transcript = { entries: [requested('ask', 'tool-ask-user'), settled('ask'), requested('elicit', 'mcp-elicitation'), settled('elicit')].map((item, index) => ({ cursor: String(index + 1), item })) } as typeof s.transcript;
  const ui = render(<AgentTranscript snapshot={s}/>);
  expect(ui.container.querySelectorAll('[data-interaction-audit]')).toHaveLength(1);
  fireEvent.click(ui.getByRole('button', { name: /Question · mcp-elicitation/ }));
  expect(ui.getByText('[Which direction?](https://example.test/)')).toBeTruthy();
  expect(ui.queryByRole('link')).toBeNull();
  expect(ui.container.textContent).not.toContain('interaction_requested');
  expect(ui.container.textContent).not.toContain('tool-ask-user');
});

it('opens an MCP destination only on request and waits for a separate answer', () => {
  const url = 'https://example.test/login?state=123';
  const open = vi.spyOn(window, 'open').mockReturnValue(null);
  const onSubmit = vi.fn();
  try {
    render(<Questionnaire mcpServer="calendar" questions={[{ header: 'External link', question: 'Sign in', answer: {
      type: 'single_choice', external_url: url, allow_custom: false, options: ['Completed', 'Decline', 'Cancel'].map(label => ({ label, description: '' })),
    } }]} disabled={false} onSubmit={onSubmit} onDecline={vi.fn()}/>);
    expect(screen.getByText(/MCP · calendar/)).toBeTruthy();
    expect(screen.getByText(url)).toBeTruthy();
    act(() => localeController.setLocale('zh'));
    expect(screen.getByText(/MCP · calendar · 外部链接/)).toBeTruthy();
    for (const name of ['已完成', '拒绝', '取消']) expect(screen.getByRole('radio', { name })).toBeTruthy();
    expect(screen.getByText('请求服务器取消此操作。')).toBeTruthy();
    act(() => localeController.setLocale('en'));
    expect(open).not.toHaveBeenCalled();
    fireEvent.click(primary('Open in browser'));
    expect(open).toHaveBeenCalledWith(url, '_blank', 'noopener,noreferrer');
    expect(onSubmit).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('radio', { name: 'Completed' }));
    fireEvent.click(primary('Submit'));
    expect(onSubmit).toHaveBeenCalledWith({ answers: [{ question_index: 0, answer: { type: 'option', value: { option_index: 0 } } }] });
  } finally { open.mockRestore(); act(() => localeController.setLocale('en')); }
});

it.each([['Decline', 1], ['Cancel', 2]] as const)('selects focused %s on Enter and waits for Submit', (name, option_index) => {
  const onSubmit = vi.fn();
  const onDecline = vi.fn();
  render(<Questionnaire mcpServer="calendar" questions={[{ header: 'External link', question: 'Sign in', answer: {
    type: 'single_choice', external_url: 'https://example.test/login', allow_custom: false,
    options: ['Completed', 'Decline', 'Cancel'].map(label => ({ label, description: '' })),
  } }]} disabled={false} onSubmit={onSubmit} onDecline={onDecline}/>);
  fireEvent.click(screen.getByRole('radio', { name: 'Completed' }));
  const option = screen.getByRole('radio', { name });
  option.focus();
  fireEvent.keyDown(option, { key: 'Enter' });
  expect(option.getAttribute('aria-checked')).toBe('true');
  expect(onSubmit).not.toHaveBeenCalled();
  fireEvent.click(primary('Submit'));
  expect(onSubmit).toHaveBeenCalledWith({ answers: [{ question_index: 0, answer: { type: 'option', value: { option_index } } }] });
  fireEvent.click(primary('Dismiss all questions'));
  expect(onDecline).toHaveBeenCalledTimes(1);
  expect(onSubmit).toHaveBeenCalledTimes(1);
});

it('keeps invalid email drafts editable', () => {
  const result = flow([{ header: 'Email', question: 'Email?', answer: { type: 'text', format: 'email' } }]);
  fireEvent.change(screen.getByRole('textbox'), { target: { value: 'a@@example.test' } });
  fireEvent.click(primary('Submit'));
  expect(result.submitted).toBeUndefined();
  expect(screen.getByRole('status').textContent).toContain('valid email');
});

it('keeps unsafe destinations inert and server suggestions unselected', () => {
  render(<Questionnaire mcpServer="calendar" questions={[{ header: 'Sign in', question: 'Sign in?', answer: {
    type: 'single_choice', external_url: 'javascript:alert(1)', allow_custom: false,
    options: [{ label: 'Completed (Recommended)', description: 'Finished.' }],
  } }]} disabled={false} onSubmit={vi.fn()} onDecline={vi.fn()}/>);
  expect(screen.queryByRole('button', { name: 'Open in browser' })).toBeNull();
  expect(primary('Submit').disabled).toBe(true);
});

it('maps reversed answer IDs to native indices, preserving labels, skipped fields and custom answers', () => {
  const label = 'Quick (Recommended)';
  const review = (selected: string[], custom?: string) => call({ type: 'settled', arguments: JSON.stringify({ questions: [
    { id: 'mode', question: 'Choose a review', header: 'Review', options: [{ label, description: 'Check changed files' }, { label: 'Full' }] },
    { id: 'notes', question: 'Any constraints?' },
  ] }), result: { status: { type: 'success' }, duration_ms: '0', content: [{ type: 'json', value: {
    answers: [{ id: 'notes', selected: [] }, { id: 'mode', selected, custom }],
  } }] } });
  const tool = review([label]);
  expect(askUserRow(tool)).toMatchObject({ answered: 1, total: 2, questions: [
    { question: 'Choose a review', answers: [label] }, { question: 'Any constraints?', answers: [] },
  ] });
  const record = askUserRecord(tool)!;
  expect(record.questions.map(question => question.header)).toEqual(['Review', 'notes']);
  const ui = render(<Questionnaire questions={record.questions} record={record.submission} onClose={() => {}}/>);
  const quick = screen.getByRole('radio', { name: 'Quick' });
  expect(quick.getAttribute('aria-checked')).toBe('true');
  expect((quick as HTMLButtonElement).disabled).toBe(true);
  expect(screen.getByText('Check changed files')).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: 'Next question' }));
  expect(screen.getByText('Not answered')).toBeTruthy();
  ui.unmount();
  const live = flow(record.questions);
  const custom = screen.getByPlaceholderText('Type your answer');
  fireEvent.change(custom, { target: { value: 'Only tests' } });
  fireEvent.keyDown(custom, { key: 'Enter' });
  fireEvent.click(screen.getByRole('button', { name: 'Skip' }));
  expect(live.submitted).toEqual({ answers: [{ question_index: 0, answer: { type: 'custom', value: { answer: 'Only tests' } } }] });
  expect(askUserRecord(review([], 'Only tests'))?.submission).toEqual(live.submitted);
  expect(askUserRecord(review([label], 'Only tests'))).toBeUndefined();
});
