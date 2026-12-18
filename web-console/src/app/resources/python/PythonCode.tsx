import { useMemo, useState, type ReactNode } from 'react';
import CodeMirror, { EditorView } from '@uiw/react-codemirror';
import { python } from '@codemirror/lang-python';
import { linter, lintGutter } from '@codemirror/lint';
import { syntaxHighlighting } from '@codemirror/language';
import { classHighlighter } from '@lezer/highlight';
import { Check, CircleX, FileCode2, FilePlus2, FileText, FolderOpen, PanelLeft, TriangleAlert } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { EnumSelect } from '../../../presentation/primitives/EnumSelect';
import { useTranslation } from '../../../locale/react';
import { warning, type Issue } from './useChecks';

const setup = { syntaxHighlighting: false, autocompletion: false };
const language = [python(), syntaxHighlighting(classHighlighter), lintGutter()];
function offset(view: EditorView, point: Issue['start_location']) {
  const line = view.state.doc.line(Math.min(point.row, view.state.doc.lines));
  return Math.min(line.to, line.from + point.column - 1);
}
type Point = Pick<Issue, 'name' | 'start_location'>;
function jump(view: EditorView, issue: Point) {
  view.dispatch({ selection: { anchor: offset(view, issue.start_location) }, scrollIntoView: true });
  view.focus();
}

export default function PythonCode({
  name,
  files,
  file,
  choose,
  add,
  change,
  issues,
  failed,
  busy,
  trial,
  dirty,
  failure,
}: {
  name: string;
  files: Record<string, string>;
  file: string;
  choose: (file: string) => void;
  add: () => void;
  change: (value: string) => void;
  issues?: Issue[];
  failed?: string;
  busy: boolean;
  trial?: ReactNode;
  dirty: boolean;
  failure?: string;
}) {
  const tx = useTranslation();
  const [tree, setTree] = useState(true);
  const [expanded, setExpanded] = useState(true);
  const [editor] = useState<{ view?: EditorView; pending?: Point }>({});
  const go = (issue: Point) => {
    if (file === issue.name && editor.view) jump(editor.view, issue);
    else {
      editor.pending = issue;
      choose(issue.name);
    }
  };
  const [reason, ...trace] = (failure ?? '').split('\n');
  const location = /^([a-zA-Z0-9_]+\.py):(\d+): (.*)$/.exec(reason);
  const extensions = useMemo(
    () => [
      EditorView.contentAttributes.of({ 'aria-label': file, spellcheck: 'false' }),
      ...(file.endsWith('.py') ? language : []),
      linter(
        view =>
          (issues ?? [])
            .filter(issue => issue.name === file)
            .map(issue => ({
              from: offset(view, issue.start_location),
              to: offset(view, issue.end_location),
              message: issue.message,
              severity: warning(issue) ? 'warning' : 'error',
              source: issue.code ?? 'Ruff',
            })),
        { delay: 0 },
      ),
    ],
    [issues, file],
  );
  const names = Object.keys(files);
  const warnings = issues?.filter(warning).length ?? 0;
  const create = (
    <Button size="icon-sm" variant="ghost" disabled={busy} aria-label={tx('resources:python.module')} onClick={add}>
      <FilePlus2 />
    </Button>
  );
  return (
    <>
      <div className="@container flex flex-col overflow-hidden rounded-xl border border-border">
        <div className="flex flex-col @2xl:flex-row">
          {!trial && tree && (
            <div className="hidden @2xl:block w-48 border-r border-border p-2">
              <div className="flex items-center gap-2 p-2">
                <FolderOpen className="size-4" />
                <strong className="flex-1 truncate">{name}</strong>
                {create}
              </div>
              {names.map(key => (
                <Button
                  key={key}
                  variant={key === file ? 'secondary' : 'ghost'}
                  className="w-full justify-start font-mono"
                  onClick={() => choose(key)}
                >
                  {key.endsWith('.py') ? <FileCode2 /> : <FileText />}
                  <span className="truncate">{key}</span>
                </Button>
              ))}
            </div>
          )}
          <div className="min-w-0 flex-1 bg-muted/50">
            <div className="flex items-center gap-2 border-b border-border bg-muted px-3 py-2">
              {!trial && (
                <Button
                  className="hidden @2xl:inline-flex"
                  size="icon-sm"
                  variant="ghost"
                  aria-label={tx('resources:python.tree')}
                  aria-pressed={tree}
                  onClick={() => setTree(!tree)}
                >
                  <PanelLeft />
                </Button>
              )}
              <FileCode2 className="size-4 shrink-0" />
              <EnumSelect
                label={tx('resources:python.files')}
                value={file}
                className="max-w-1/2 font-mono"
                onChange={choose}
                options={names.map(value => ({ value, label: value }))}
              />
              {!trial && <div className="@2xl:hidden">{create}</div>}
              <span className="ms-auto text-xs text-muted-foreground">
                {file.endsWith('.py') ? /* i18n-raw: language identifier */ 'Python' : /* i18n-raw: language identifier */ 'Text'}
              </span>
            </div>
            <CodeMirror
              className="[&_.cm-scroller]:font-mono [&_.cm-scroller]:text-[13px] [&_.cm-scroller]:leading-5 [&_.cm-gutters]:bg-transparent [&_.cm-gutters]:text-muted-foreground [&_.cm-gutters]:border-border [&_.cm-content]:[caret-color:var(--foreground)] [&_.cm-cursor]:[border-left-color:var(--foreground)] [&_.cm-tooltip]:bg-popover [&_.cm-tooltip]:text-popover-foreground [&_.cm-activeLineGutter]:bg-accent! [&_.cm-activeLine]:bg-accent! [&_.tok-keyword]:text-link [&_.tok-keyword]:font-semibold [&_.tok-variableName]:text-foreground [&_.tok-number]:text-warning-foreground [&_.tok-string]:text-success-foreground [&_.tok-comment]:text-muted-foreground"
              key={file}
              theme="none"
              value={files[file]}
              onChange={change}
              extensions={extensions}
              basicSetup={setup}
              editable={!busy}
              readOnly={busy}
              indentWithTab={false}
              height="clamp(280px,calc(100dvh - 375px),700px)"
              onCreateEditor={view => {
                editor.view = view;
                if (editor.pending?.name === file) jump(view, editor.pending);
                editor.pending = undefined;
              }}
            />
            <div className="border-t border-border bg-muted px-2 py-1">
              <Button
                size="sm"
                variant="ghost"
                disabled={!issues?.length}
                aria-expanded={expanded && !!issues?.length}
                onClick={() => setExpanded(!expanded)}
              >
                {failed ? (
                  tx('resources:python.lintFailed')
                ) : !issues ? (
                  tx('resources:python.checking')
                ) : issues.length ? (
                  <>
                    {issues.length > warnings && (
                      <>
                        <CircleX className="text-destructive-foreground" />
                        {tx('resources:python.errors', { count: issues.length - warnings })}
                      </>
                    )}
                    {warnings > 0 && (
                      <>
                        <TriangleAlert className="text-warning-foreground" />
                        {tx('resources:python.warnings', { count: warnings })}
                      </>
                    )}
                  </>
                ) : (
                  <>
                    <Check />
                    {tx('resources:python.checked')}
                  </>
                )}
              </Button>
            </div>
            {expanded && (
              <div className="max-h-44 overflow-auto">
                {issues?.map((issue, index) => (
                  <Button
                    key={index}
                    variant="ghost"
                    className="h-auto w-full justify-start whitespace-normal py-2 text-start"
                    onClick={() => go(issue)}
                  >
                    {warning(issue) ? (
                      <TriangleAlert className="text-warning-foreground" />
                    ) : (
                      <CircleX className="text-destructive-foreground" />
                    )}
                    <span className="wrap-anywhere">
                      {issue.code} {issue.message}
                    </span>
                    <span className="ms-auto font-mono text-muted-foreground">
                      {issue.name}:{issue.start_location.row}:{issue.start_location.column}
                    </span>
                  </Button>
                ))}
              </div>
            )}
          </div>
          {trial && (
            <aside className="grid min-w-0 content-start gap-4 border-t border-border p-6 @2xl:w-80 @2xl:border-t-0 @2xl:border-l">
              {trial}
              {failure && (
                <div className="grid min-w-0 gap-2 border-t border-border pt-4" role="alert">
                  <strong className="text-destructive-foreground">{tx('resources:python.failed')}</strong>
                  <p className="wrap-anywhere">{location?.[3] ?? reason}</p>
                  {location && Object.hasOwn(files, location[1]) && (
                    <Button
                      variant="ghost"
                      className="justify-self-start font-mono"
                      onClick={() => go({ name: location[1], start_location: { row: Math.max(1, Number(location[2])), column: 1 } })}
                    >
                      {location[1]}:{location[2]}
                    </Button>
                  )}
                  {trace.length > 0 && (
                    <details className="min-w-0">
                      <summary className="cursor-pointer text-muted-foreground">{tx('resources:python.trace')}</summary>
                      <pre className="max-h-64 overflow-auto font-mono text-[13px]">{trace.join('\n')}</pre>
                    </details>
                  )}
                </div>
              )}
            </aside>
          )}
        </div>
      </div>
      <div className="mt-3 flex items-center gap-2 text-[13px] text-muted-foreground">
        <FolderOpen className="size-4" />
        <span className="min-w-0 flex-1 truncate font-mono">
          {name}/{file}
        </span>
        {tx(dirty ? 'resources:python.dirty' : 'resources:python.saved')}
      </div>
    </>
  );
}
