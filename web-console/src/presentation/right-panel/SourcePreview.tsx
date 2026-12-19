import { Compartment, EditorState } from '@codemirror/state';
import { Decoration, EditorView, keymap, lineNumbers } from '@codemirror/view';
import { openSearchPanel, search, searchKeymap } from '@codemirror/search';
import { useLayoutEffect, useRef, useState } from 'react';
import { useTranslation } from '../../locale/react';
import { writeClipboard } from '../primitives/clipboard';
import { IconCheckOutline14, IconCopyOutline16, IconSearchOutline16 } from '../primitives/icons';
import { sourceLanguage } from './source-language';

const wrapping = new Compartment(), marker = new Compartment();
const theme = EditorView.theme({
  '&': { height: '100%', fontSize: '11px', color: 'var(--foreground)' },
  '.cm-scroller': { fontFamily: 'var(--font-mono)', lineHeight: '19px', overscrollBehavior: 'contain' },
  '.cm-gutters': { background: 'var(--background)', color: 'var(--muted-foreground)', border: 'none' },
  '.cm-lineNumbers .cm-gutterElement': { padding: '0 12px 0 16px' },
  '.cm-line': { paddingRight: '16px' },
  '.cm-panels, .cm-panel input, .cm-panel button': { background: 'var(--background)', color: 'var(--foreground)', borderColor: 'var(--border)' },
  '.cm-searchMatch, .cm-reveal': { backgroundColor: 'var(--accent)', outline: '1px solid var(--ring)' },
  '.cm-searchMatch-selected': { outline: '2px solid var(--foreground)' },
});
const tool = 'inline-flex items-center justify-center size-[24px] rounded-sm hover:bg-accent focus-visible:outline-2 cursor-pointer';

export function nearEnd(node: HTMLElement) {
  return node.scrollTop > 0 && node.scrollHeight - node.scrollTop - node.clientHeight < node.clientHeight;
}

interface Props {
  text: string; language?: string; firstLine?: number; line?: number; wrap: boolean;
  top?: number; left?: number; onPosition(top: number, left: number): void;
  onReveal?(): void; onMore?(): void;
}

export function SourcePreview(props: Props) {
  const { language = '', firstLine = 1, text, wrap, line } = props;
  const tx = useTranslation(), find = tx('artifacts:workbench.find');
  const mount = useRef<HTMLDivElement>(null), editor = useRef<EditorView | null>(null);
  const current = useRef(props), prior = useRef(text), offset = useRef(firstLine);
  current.current = props;
  const restore = useRef<number | undefined>(undefined);
  const [copied, setCopied] = useState(false);
  const copyLabel = tx(copied ? 'common:search-block.copied' : 'common:search-block.copy');
  useLayoutEffect(() => {
    const initial = current.current;
    prior.current = initial.text;
    const view = new EditorView({ parent: mount.current!, doc: initial.text, extensions: [
      EditorState.readOnly.of(true), EditorView.editable.of(false),
      EditorView.contentAttributes.of({ tabindex: '0', 'aria-readonly': 'true', 'aria-label': tx('artifacts:workbench.code') }),
      lineNumbers({ formatNumber: n => String(firstLine + n - 1) }), sourceLanguage(language), theme,
      wrapping.of(initial.wrap ? EditorView.lineWrapping : []), marker.of([]),
      search({ top: true }), keymap.of(searchKeymap),
      EditorState.phrases.of({ Find: find, next: tx('artifacts:workbench.next'), previous: tx('artifacts:workbench.previous'),
        all: tx('artifacts:workbench.all'), 'match case': tx('artifacts:workbench.case'), regexp: tx('artifacts:workbench.regexp'),
        'by word': tx('artifacts:workbench.word'), close: tx('artifacts:workbench.close-find') }),
    ] });
    editor.current = view;
    const node = view.scrollDOM;
    node.dataset.codeBlockContent = '';
    node.dataset.previewScroll = 'body';
    const top = offset.current === firstLine ? initial.top ?? 0 : 0;
    node.scrollTop = top;
    restore.current = node.scrollTop < top ? top : undefined;
    offset.current = firstLine;
    node.scrollLeft = initial.left ?? 0;
    const scroll = () => {
      if (node.scrollTop + node.clientHeight < node.scrollHeight - 1) restore.current = undefined;
      if (restore.current === undefined) current.current.onPosition(node.scrollTop, node.scrollLeft);
      if (nearEnd(node)) current.current.onMore?.();
    };
    node.addEventListener('scroll', scroll);
    return () => { node.removeEventListener('scroll', scroll); editor.current = null; view.destroy(); };
  }, [language, firstLine, find]);
  useLayoutEffect(() => {
    const view = editor.current!;
    if (prior.current !== text) {
      const append = text.startsWith(prior.current);
      const end = view.state.doc.length;
      // CodeMirror otherwise anchors a reader at the bottom to the new EOF.
      view.dispatch({ changes: { from: append ? end : 0, to: end, insert: append ? text.slice(prior.current.length) : text },
        effects: append ? view.scrollSnapshot() : [] });
      if (restore.current !== undefined) {
        view.scrollDOM.scrollTop = restore.current;
        if (view.scrollDOM.scrollTop >= restore.current) restore.current = undefined;
        view.dispatch({ effects: view.scrollSnapshot() });
      }
      prior.current = text;
    }
    if (Boolean(view.lineWrapping) !== wrap) view.dispatch({ effects: wrapping.reconfigure(wrap ? EditorView.lineWrapping : []) });
    const n = (line ?? 0) - firstLine + 1;
    if (n < 1 || n > view.state.doc.lines) return;
    const { from } = view.state.doc.line(n);
    view.dispatch({ effects: [EditorView.scrollIntoView(from, { y: 'start', yMargin: 0 }),
      marker.reconfigure(EditorView.decorations.of(Decoration.set(Decoration.line({ class: 'cm-reveal' }).range(from))))] });
    current.current.onReveal?.();
    const timer = window.setTimeout(() => view.dispatch({ effects: marker.reconfigure([]) }), 1600);
    return () => { clearTimeout(timer); if (editor.current === view) view.dispatch({ effects: marker.reconfigure([]) }); };
  }, [text, wrap, firstLine, line, language, find]);
  return <div className="flex flex-col flex-1 min-h-0 min-w-0" data-line-numbers>
    <div className="flex items-center gap-1 pl-[22px] pr-[14px] py-[6px] text-muted-foreground text-[11px]" data-code-block-banner>
      <span className="font-mono mr-auto">{language || tx('artifacts:workbench.code')}</span>
      <button type="button" className={tool} title={find} aria-label={find} onClick={() => openSearchPanel(editor.current!)}><IconSearchOutline16 size={14}/></button>
      <button type="button" className={tool} title={copyLabel} aria-label={copyLabel} onClick={async () => {
        if (await writeClipboard(text)) { setCopied(true); window.setTimeout(() => setCopied(false), 1000); }
      }}>{copied ? <IconCheckOutline14/> : <IconCopyOutline16 size={14}/>}</button>
    </div>
    <div className="flex-1 min-h-0 overflow-hidden" ref={mount}/>
  </div>;
}
