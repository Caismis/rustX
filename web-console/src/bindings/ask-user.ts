import { parseModelToolCall } from '../../../protocol/app-server/model-tool-call';
import type { QuestionSpecification, QuestionnaireSubmission } from '../../../protocol/app-server/v105';
import type { QuestionRowView } from '../presentation/agent/QuestionRow';
import type { CardTool } from './tools';

const record = (value: unknown): value is Record<string, unknown> => typeof value === 'object' && value !== null && !Array.isArray(value);
const strings = (value: unknown): value is string[] => Array.isArray(value) && value.every(item => typeof item === 'string');

function questions(raw: string) {
  const items = parseModelToolCall(raw)?.arguments.questions;
  if (!Array.isArray(items) || !items.length) return;
  const questions: (QuestionSpecification & { id: string })[] = [];
  const ids = new Set<string>();
  for (const item of items) {
    if (!record(item) || typeof item.id !== 'string' || !item.id.trim() || ids.has(item.id) || typeof item.question !== 'string' || !item.question.trim()
      || item.options !== undefined && !Array.isArray(item.options)) return;
    ids.add(item.id);
    const options: { label: string; description: string }[] = [];
    for (const option of item.options ?? []) {
      if (!record(option) || typeof option.label !== 'string' || !option.label.trim()) return;
      options.push({ label: option.label, description: typeof option.description === 'string' ? option.description : '' });
    }
    if (new Set(options.map(option => option.label)).size !== options.length) return;
    questions.push({ id: item.id, question: item.question, header: typeof item.header === 'string' && item.header.trim() ? item.header : item.id,
      answer: !options.length ? { type: 'text' } : item.multi_select === true
        ? { type: 'multi_choice', options, allow_custom: true, min_selected: 0, max_selected: options.length }
        : { type: 'single_choice', options, allow_custom: true } });
  }
  return questions;
}

/** Public results use authored IDs. Only the native questionnaire panel uses indices. */
export function askUserRecord(tool: CardTool) {
  if (tool.state.type !== 'settled' || tool.state.result.status.type !== 'success') return;
  const body = tool.committed_result ?? tool.state.result;
  const block = body.content?.length === 1 ? body.content[0] : undefined;
  const value = block?.type === 'json' ? block.value : undefined;
  const asked = questions(tool.state.arguments);
  if (!asked || body.status.type !== 'success' || !record(value) || !Array.isArray(value.answers) || value.answers.length !== asked.length) return;
  const byId = new Map<string, { selected: string[]; custom?: string }>();
  for (const entry of value.answers) {
    if (!record(entry) || typeof entry.id !== 'string' || byId.has(entry.id) || !strings(entry.selected)
      || entry.custom !== undefined && (typeof entry.custom !== 'string' || entry.selected.length > 0)) return;
    byId.set(entry.id, { selected: entry.selected, custom: entry.custom });
  }
  const answers: QuestionnaireSubmission['answers'] = [];
  const rows: { question: string; answers: string[] }[] = [];
  for (const [question_index, question] of asked.entries()) {
    const entry = byId.get(question.id);
    if (!entry) return;
    const { selected, custom } = entry, shape = question.answer;
    rows.push({ question: question.question, answers: custom === undefined ? selected : [custom] });
    if (custom !== undefined) {
      answers.push({ question_index, answer: shape.type === 'text' ? { type: 'text', value: { value: custom } } : { type: 'custom', value: { answer: custom } } });
    } else if (selected.length) {
      if (shape.type !== 'single_choice' && shape.type !== 'multi_choice') return;
      const indices = selected.map(label => shape.options.findIndex(option => option.label === label));
      if (indices.includes(-1) || new Set(indices).size !== indices.length || shape.type === 'single_choice' && indices.length !== 1) return;
      answers.push({ question_index, answer: shape.type === 'single_choice' ? { type: 'option', value: { option_index: indices[0]! } } : { type: 'options', value: { option_indices: indices } } });
    }
  }
  return { questions: asked, submission: { answers }, rows };
}

export function askUserRow(tool: CardTool, result = askUserRecord(tool)): QuestionRowView | undefined {
  const id = tool.call_id ?? undefined;
  if (tool.state.type !== 'settled') return { id, verdict: 'waiting' };
  if (tool.state.result.status.type === 'cancelled') {
    const asked = questions(tool.state.arguments);
    return asked && { id, verdict: 'interrupted', questions: asked.map(item => item.question) };
  }
  if (result) return { id, verdict: 'answered', answered: result.submission.answers.length, total: result.rows.length, questions: result.rows };
}
