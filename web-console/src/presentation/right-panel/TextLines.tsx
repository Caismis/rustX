/* Copyright (c) 2026 DeepSeek. MIT. Adapted from TextBody; see PROVENANCE.md. */
export function TextLines({ text, firstLine = 1 }: { text: string; firstLine?: number }) {
  const lines = text.split('\n');
  return <pre className="m-0 [font:var(--type-markdown-code-block)] [white-space:inherit]" data-textpreview-plain>{lines.map((line, index) =>
    <div className="min-h-[1lh]" key={firstLine + index} data-textpreview-line={firstLine + index}>{line}{index < lines.length - 1 ? '\n' : ''}</div>)}</pre>;
}
