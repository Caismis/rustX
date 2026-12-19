import { javascript } from '@codemirror/lang-javascript';
import { json } from '@codemirror/lang-json';
import { python } from '@codemirror/lang-python';
import { rust } from '@codemirror/lang-rust';
import { xml } from '@codemirror/lang-xml';
import { HighlightStyle, StreamLanguage, syntaxHighlighting } from '@codemirror/language';
import { shell } from '@codemirror/legacy-modes/mode/shell';
import { Decoration, ViewPlugin, type EditorView, type ViewUpdate } from '@codemirror/view';
import { tags } from '@lezer/highlight';
import { StreamingHighlightSession, subscribeGrammarLoaded, supportsHighlighting } from '../markdown/highlight';

const palette = syntaxHighlighting(HighlightStyle.define([
  { tag: [tags.keyword, tags.modifier, tags.tagName], color: 'var(--shiki-token-keyword)' },
  { tag: [tags.string, tags.regexp], color: 'var(--shiki-token-string)' },
  { tag: tags.comment, color: 'var(--shiki-token-comment)' },
  { tag: [tags.number, tags.bool, tags.null, tags.constant(tags.name)], color: 'var(--shiki-token-constant)' },
  { tag: [tags.typeName, tags.function(tags.name)], color: 'var(--shiki-token-function)' },
  { tag: [tags.attributeName, tags.propertyName], color: 'var(--shiki-token-parameter)' },
]));

// Keep the existing grammar coverage. Tokenize only up to the visible region
// so multi-line scopes survive scrolling without building a whole-file DOM.
function grammar(language: string) {
  return ViewPlugin.fromClass(class {
    session = new StreamingHighlightSession();
    decorations = Decoration.none;
    destroy: () => void;
    constructor(view: EditorView) {
      this.destroy = subscribeGrammarLoaded(() => view.dispatch({}));
      this.render(view);
    }
    update(update: ViewUpdate) {
      if (update.docChanged || update.viewportChanged || !this.decorations.size) this.render(update.view);
    }
    render(view: EditorView) {
      const { doc } = view.state;
      const first = doc.lineAt(view.viewport.from).number, last = doc.lineAt(view.viewport.to);
      const lines = this.session.update(doc.sliceString(0, last.to), language);
      const marks = [];
      if (lines) for (let n = first; n <= last.number; n++) {
        let from = doc.line(n).from;
        for (const span of lines[n - 1] ?? []) {
          const to = from + span.text.length;
          if (to > from && span.style.color) marks.push(Decoration.mark({ attributes: { style: 'color:' + span.style.color } }).range(from, to));
          from = to;
        }
      }
      this.decorations = Decoration.set(marks);
    }
  }, { decorations: plugin => plugin.decorations });
}

export function sourceLanguage(language: string) {
  switch (language) {
    case 'javascript': case 'typescript': return [javascript({ typescript: language === 'typescript', jsx: true }), palette];
    case 'python': return [python(), palette];
    case 'rust': return [rust(), palette];
    case 'json': return [json(), palette];
    case 'xml': return [xml(), palette];
    case 'shellscript': return [StreamLanguage.define(shell), palette];
    default: return supportsHighlighting(language) ? grammar(language) : [];
  }
}
