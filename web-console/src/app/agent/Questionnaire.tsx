import { useTranslation, useNotice } from '../../locale/react';
/* Copyright (c) 2026 DeepSeek. MIT. Source-derived; see PROVENANCE.md. */
import { useId, useImperativeHandle, useRef, useState, type Ref } from 'react';
import type { ChangeEvent, KeyboardEvent } from 'react';
import clsx from 'clsx';
import type { QuestionSpecification, QuestionnaireSubmission } from '../../../../protocol/app-server/v104';
import { externalDestination } from '../../../../protocol/app-server/questionnaire';
import { finiteNumberFromWire } from '../../../../protocol/app-server/number';
import { emptyDraft, submission, QuestionnaireValidationError, type QuestionDraft } from '../../bindings/questionnaire';
import { message } from '../../locale/translation';
import { Button } from '@/components/ui/button';
import { MarkdownText } from '../../presentation/markdown/MarkdownText';
import { IconCheckOutline14, IconChevronDownOutline14, IconChevronLeftOutline14, IconChevronRightOutline14, IconChevronUpOutline14, IconCloseOutline16, IconEditOutline16 } from '../../presentation/primitives/icons';
import { questionCss } from '../../presentation/agent/questionCss';
import { Textarea } from '@/components/ui/textarea';

export function parseRecommendedLabel(label: string) {
  const suffix = /\s*(?:\((?:recommended|推荐)\)|（(?:recommended|推荐)）)\s*$/i;
  return suffix.test(label) ? { label: label.replace(suffix, ''), recommended: true } : { label, recommended: false };
}
function initialDraft(question: QuestionSpecification): QuestionDraft {
  const shape = question.answer;
  const candidates = shape.type === 'multi_choice' ? shape.options : shape.type === 'single_choice' ? shape.options.slice(0, 1) : [];
  return { ...emptyDraft(), selected: candidates.flatMap((option, index) => parseRecommendedLabel(option.label).recommended ? [index] : []) };
}
const answered = (draft: QuestionDraft) => draft.selected.length > 0 || draft.text.trim() !== '' || draft.boolean !== undefined;
/** Return whether a text-field key event belongs to an active IME composition. */
function isComposing(event: KeyboardEvent<HTMLTextAreaElement>) {
  // keyCode 229 is the legacy IME-composition signal engines emit without isComposing.
  return event.nativeEvent.isComposing || Reflect.get(event.nativeEvent, 'keyCode') === 229;
}
function AnswerField({ variant, value, disabled, autoFocus, onChange, onKeyDown, placeholder }: {
  variant: 'inline' | 'block'; value: string; disabled: boolean; autoFocus?: boolean; placeholder: string;
  onChange: (event: ChangeEvent<HTMLTextAreaElement>) => void; onKeyDown: (event: KeyboardEvent<HTMLTextAreaElement>) => void;
}) {
  return <div className={clsx(questionCss.field, variant === 'inline' ? questionCss.customInline : questionCss.customBlock)}>
    <div aria-hidden className={questionCss.fieldMirror}>{`${value}\n`}</div>
    <Textarea unstyled className={questionCss.fieldInput} value={value} disabled={disabled} rows={1} autoFocus={autoFocus} aria-label={placeholder} placeholder={placeholder} onChange={onChange} onKeyDown={onKeyDown} />
  </div>;
}
/** Composer takeover for one pending native questionnaire. `status` is shown
 * only when the response lifecycle has something to say beyond waiting.
 * A Workflow Human Input passes its `form` heading: its question is then
 * Markdown shown above the actions, and it cannot be skipped. */
export type QuestionnaireProps = {
  questions: QuestionSpecification[]; mcpServer?: string; form?: { eyebrow: string; title: string }; status?: string; submitting?: boolean;
  ref?: Ref<{ reveal: () => void }>;
} & ({ record?: undefined; disabled: boolean; onSubmit: (value: QuestionnaireSubmission) => void; onDecline: () => void }
  | { record: QuestionnaireSubmission; onClose: () => void });

function recordedDrafts(questions: QuestionSpecification[], record: QuestionnaireSubmission): QuestionDraft[] {
  return questions.map((_, index) => {
    const answer = record.answers.find(entry => entry.question_index === index)?.answer;
    if (!answer) return { ...emptyDraft(), skipped: true };
    if (answer.type === 'option') return { ...emptyDraft(), selected: [answer.value.option_index] };
    if (answer.type === 'options') return { ...emptyDraft(), selected: answer.value.option_indices };
    if (answer.type === 'boolean') return { ...emptyDraft(), boolean: answer.value.value };
    return { selected: [], text: answer.type === 'custom' ? answer.value.answer
      : answer.type === 'number' ? String(finiteNumberFromWire(answer.value.value)) : String(answer.value.value) };
  });
}

export function Questionnaire(props: QuestionnaireProps) {
  const { questions, form, status, submitting = false, record } = props;
  const disabled = record !== undefined || ('disabled' in props && props.disabled);
  const tx = useTranslation();
  const id = useId();
  const surface = useRef<HTMLDivElement>(null);
  const [index, setIndex] = useState(0);
  const [expandedCopy, setExpandedCopy] = useState<Set<string>>(new Set());
  const copyToggle = (target: string, className: string) => {
    const expanded = expandedCopy.has(target);
    const label = tx(expanded ? 'interactions:questionnaire.collapse-text' : 'interactions:questionnaire.expand-text');
    return <button type="button" className={clsx(questionCss.iconButton, questionCss.copyToggle, className)} aria-label={label} title={label}
      aria-controls={target} aria-describedby={target} aria-expanded={expanded} onClick={() => setExpandedCopy(current => {
        const next = new Set(current); if (next.has(target)) next.delete(target); else next.add(target); return next;
      })}>{expanded ? <IconChevronUpOutline14/> : <IconChevronDownOutline14/>}</button>;
  };
  const [drafts, setDrafts] = useState<QuestionDraft[]>(() => record === undefined ? questions.map(question => props.mcpServer ? emptyDraft() : initialDraft(question)) : recordedDrafts(questions, record));
  const [minimized, setMinimized] = useState(false);
  useImperativeHandle(props.ref, () => ({ reveal: () => { setMinimized(false); surface.current?.scrollIntoView({ block: 'nearest' }); } }), []);
  const [error, setError] = useNotice();
  const question = questions[index];
  if (!question) return <p>{tx('interactions:questionnaire.invalid-empty-questionnaire-from-server')}</p>;
  const draft = drafts[index];
  const shape = question.answer;
  const destination = shape.type === 'single_choice' && props.mcpServer && record === undefined ? externalDestination(shape.external_url) : undefined;
  const header = destination ? tx('interactions:questionnaire.link-title') : question.header;
  const linkActions = destination ? [
    { label: tx('interactions:questionnaire.link-completed'), description: tx('interactions:questionnaire.link-completed-detail') },
    { label: tx('interactions:questionnaire.link-decline'), description: tx('interactions:questionnaire.link-decline-detail') },
    { label: tx('interactions:questionnaire.link-cancel'), description: tx('interactions:questionnaire.link-cancel-detail') },
  ] : undefined;
  const hasOptions = shape.type === 'single_choice' || shape.type === 'multi_choice';
  const multi = shape.type === 'multi_choice';
  const last = index === questions.length - 1;
  const titleId = `${id}-${index}`;
  const move = (next: number) => { setIndex(next); setError(''); };
  const updateDraft = (update: (current: QuestionDraft) => QuestionDraft, next = index) => {
    const values = drafts.map((item, i) => i === index ? update(item) : item);
    setDrafts(values); setIndex(next); setError('');
    return values;
  };
  const submitDrafts = (values: QuestionDraft[]) => {
    const missing = values.findIndex(item => !answered(item) && !item.skipped);
    if (missing >= 0) { setIndex(missing); setError(message('interactions:questionnaire.incomplete')); return; }
    if (props.record !== undefined) return;
    try {
      props.onSubmit(submission(tx, questions, values));
    } catch (cause) {
      if (cause instanceof QuestionnaireValidationError) {
        setIndex(cause.questionIndex);
        setError(cause.notice);
        requestAnimationFrame(() => surface.current?.querySelector('textarea')?.focus());
      } else setError(String(cause));
    }
  };
  const choose = (optionIndex: number) => updateDraft(current => ({
    selected: multi ? current.selected.includes(optionIndex) ? current.selected.filter(item => item !== optionIndex) : [...current.selected, optionIndex] : [optionIndex],
    text: '',
  }), !multi && !last ? index + 1 : index);
  const draftText = (event: ChangeEvent<HTMLTextAreaElement>) => updateDraft(() => ({ selected: [], text: event.target.value }));
  const continueFlow = () => {
    if (!answered(draft)) { setError(message('interactions:questionnaire.unanswered')); return; }
    if (!last) { move(index + 1); return; }
    submitDrafts(drafts);
  };
  const continueFromText = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (event.key !== 'Enter' || event.shiftKey || isComposing(event)) return;
    event.preventDefault(); continueFlow();
  };
  const skip = () => {
    const values = updateDraft(() => ({ ...emptyDraft(), skipped: true }), last ? index : index + 1);
    if (last) submitDrafts(values);
  };
  return <div className={questionCss.frame} ref={surface} data-question-record={record !== undefined || undefined}>
    <section className={clsx(questionCss.card, minimized && questionCss.cardMinimized)} aria-label={tx('interactions:questionnaire.questionnaire')}>
      <header className={questionCss.header}>
        <div className={questionCss.headingBlock}>
          <div className={questionCss.eyebrow}>{form?.eyebrow ?? (props.mcpServer ? tx('interactions:questionnaire.mcp-header', { server: props.mcpServer, header }) : header)}</div>
          {minimized && <h2 className={questionCss.titleCls} id={titleId}>{form?.title ?? question.question}</h2>}
        </div>
        <div className={questionCss.headerActions}>
          {(status || record !== undefined) && <span className={questionCss.waitStatus}>{record !== undefined ? tx('interactions:questionnaire.recorded') : status}</span>}
          <button type="button" className={questionCss.iconButton} aria-expanded={!minimized}
            aria-label={tx(minimized ? 'interactions:questionnaire.maximize' : 'interactions:questionnaire.minimize')}
            title={tx(minimized ? 'interactions:questionnaire.maximize' : 'interactions:questionnaire.minimize')}
            onClick={() => setMinimized(current => !current)}>
            {minimized ? <IconChevronUpOutline14/> : <IconChevronDownOutline14/>}
          </button>
          <button type="button" className={questionCss.iconButton} disabled={record === undefined && disabled}
            aria-label={tx(record === undefined ? 'interactions:questionnaire.dismiss' : 'interactions:questionnaire.close-record')} title={tx(record === undefined ? 'interactions:questionnaire.dismiss' : 'interactions:questionnaire.close-record')}
            onClick={() => props.record === undefined ? props.onDecline() : props.onClose()}>
            <IconCloseOutline16/>
          </button>
        </div>
      </header>
      {!minimized && <>
        <div className={questionCss.body} data-question-scroll>
          <div className={questionCss.questionTitle} data-expanded={expandedCopy.has(titleId) || undefined}><h2 className={clsx(questionCss.titleCls, questionCss.titlePreview)} id={titleId}>{form?.title ?? question.question}</h2>{copyToggle(titleId, questionCss.questionToggle)}</div>
          {form && <div className={questionCss.detail}><MarkdownText text={question.question}/></div>}
          {destination && <div className={questionCss.detail}>
            <strong>{destination.host}</strong>
            <p className="break-all" dir="ltr">{destination.href}</p>
            <Button variant="outline" disabled={disabled} onClick={() => window.open(destination.href, '_blank', 'noopener,noreferrer')}>
              {tx('interactions:questionnaire.open-link')}
            </Button>
          </div>}
          <div className={questionCss.options} role={shape.type === 'single_choice' ? 'radiogroup' : 'group'} aria-labelledby={titleId}>
            {hasOptions && shape.options.map((option, optionIndex) => {
              const selected = draft.selected.includes(optionIndex);
              const copy = linkActions?.[optionIndex] ?? option;
              const display = parseRecommendedLabel(copy.label);
              const descriptionId = `${titleId}-option-${optionIndex}`;
              const hasDescription = !!copy.description?.trim();
              return <div key={optionIndex}><div className={clsx(questionCss.optionRow, !disabled && questionCss.optionRowInteractive, selected && !multi && questionCss.optionSelected)} data-expanded={expandedCopy.has(descriptionId) || undefined}>
                <button type="button" className={questionCss.option} aria-describedby={hasDescription ? descriptionId : undefined}
                  role={multi ? 'checkbox' : 'radio'} aria-checked={selected}
                  onKeyDown={event => {
                    if (event.key !== 'Enter' || disabled) return;
                    event.preventDefault();
                    if (destination) choose(optionIndex);
                    else submitDrafts(drafts);
                  }}
                  aria-label={display.label} disabled={disabled} onClick={() => choose(optionIndex)}>
                  {multi ? <span className={clsx(questionCss.checkbox, selected && questionCss.checkboxChecked)} aria-hidden>{selected && <IconCheckOutline14 size={12} />}</span>
                    : <span className={questionCss.number}>{optionIndex + 1}</span>}
                  <span className={questionCss.optionCopy}><span className={questionCss.optionLine}>
                    <span className={questionCss.optionLabel}>{display.label}</span>{display.recommended && <span className={questionCss.badge}>{tx('interactions:questionnaire.recommended')}</span>}
                  </span>{hasDescription && <span className={questionCss.descriptionCls} id={descriptionId}>{copy.description}</span>}</span>
                </button>
                {hasDescription && copyToggle(descriptionId, questionCss.descriptionToggle)}</div>
                {option.preview && selected && <div className={questionCss.detail}><MarkdownText text={option.preview}/></div>}
              </div>;
            })}
            {shape.type === 'boolean' ? <div className="row">
              <Button variant={draft.boolean === true ? 'default' : 'outline'} disabled={disabled} onClick={() => updateDraft(() => ({ ...emptyDraft(), boolean: true }))}>{tx('interactions:questionnaire.true')}</Button>
              <Button variant={draft.boolean === false ? 'default' : 'outline'} disabled={disabled} onClick={() => updateDraft(() => ({ ...emptyDraft(), boolean: false }))}>{tx('interactions:questionnaire.false')}</Button>
            </div> : hasOptions ? shape.allow_custom && (record === undefined || draft.text !== '') && <div className={clsx(questionCss.customRow, draft.text !== '' && questionCss.optionSelected)}>
              {multi ? <span className={clsx(questionCss.checkbox, draft.text !== '' && questionCss.checkboxChecked)} aria-hidden>{draft.text !== '' && <IconCheckOutline14 size={12} />}</span>
                : <span className={questionCss.number} aria-hidden><IconEditOutline16 size={12}/></span>}
              <AnswerField variant="inline" value={draft.text} disabled={disabled} placeholder={tx('interactions:questionnaire.placeholder')} onChange={draftText} onKeyDown={continueFromText}/>
            </div> : (record === undefined || draft.text !== '') && <AnswerField key={index} variant="block" autoFocus={!disabled} value={draft.text} disabled={disabled} placeholder={tx('interactions:questionnaire.placeholder')} onChange={draftText} onKeyDown={continueFromText}/>}
          </div>
          {record !== undefined && draft.skipped && <p className={questionCss.reviewNote}>{tx('tools:ask.skipped')}</p>}
        </div>
        <footer className={questionCss.footer}>
          <div className={questionCss.pager}>
            <button type="button" className={questionCss.iconButton} aria-label={tx('interactions:questionnaire.previous-question')} disabled={index === 0} onClick={() => move(index - 1)}><IconChevronLeftOutline14 /></button>
            <span className={questionCss.progress}>{index + 1} / {questions.length}</span>
            <button type="button" className={questionCss.iconButton} aria-label={tx('interactions:questionnaire.next-question')} disabled={last} onClick={() => move(index + 1)}><IconChevronRightOutline14 /></button>
          </div>
          <div className={questionCss.feedback} role="status">{error}</div>
          {record === undefined && <div className={questionCss.footerActions}>
            {!form && <Button variant="outline" disabled={disabled} onClick={skip}>{tx('interactions:questionnaire.skip')}</Button>}
            <Button variant="default" disabled={disabled || !answered(draft)} onClick={continueFlow}>
              {submitting ? tx('interactions:questionnaire.submitting') : last ? tx('interactions:questionnaire.submit') : tx('interactions:questionnaire.next')}
            </Button>
          </div>}
        </footer>
      </>}
    </section>
  </div>;
}
