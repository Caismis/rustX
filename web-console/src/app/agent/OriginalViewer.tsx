import { useRef, useState } from 'react';
import { useReadSnapshot } from '../useReadSnapshot';
import { useTranslation } from '../../locale/react';
import { Button } from '@/components/ui/button';
import { streamOriginal } from '../../../../protocol/app-server/stream-original';
import { PagedOriginal, TEXT_PAGE, textPage } from '../../client/content-text';
import { classifyTraceError, rawTraceErrorDetail, type TraceReadErrorKind } from '../../client/trace-errors';
import { TraceErrorNotice } from '../trajectory/TraceErrorNotice';

type SavePicker = () => Promise<{ createWritable(): Promise<Parameters<typeof streamOriginal>[1]> }>;

export function OriginalViewer({ source, owned, onRetry }: { source: PagedOriginal; owned: () => boolean; onRetry?: () => void }) {
  const tx = useTranslation();
  const picker = (globalThis as { showSaveFilePicker?: SavePicker }).showSaveFilePicker;
  const latest = useRef(owned); latest.current = owned;
  const [page, setPage] = useState({ source, offset: 0, retry: 0 });
  const offset = page.source.pageOwner === source.pageOwner ? page.offset : 0;
  const retry = page.source.pageOwner === source.pageOwner ? page.retry : 0;
  const active = owned();
  const result = useReadSnapshot<{ current: () => boolean; end?: number; text?: string; error?: string; errorKind?: TraceReadErrorKind }>((signal, publish, previous) => {
    const current = () => !signal.aborted && latest.current();
    const end = Math.min(offset + TEXT_PAGE, source.end);
    if (previous?.end === end) {
      publish({ ...previous, current });
      return;
    }
    void textPage(source, offset, current, TEXT_PAGE, previous?.end).then(text => {
      if (current()) publish({ current, end, text: (previous?.text ?? '') + text });
    }, error => {
      if (current()) {
        publish({ current, error: rawTraceErrorDetail(error), errorKind: classifyTraceError(error) });
      }
    });
  }, [source.pageOwner, offset, retry, active], active, source);
  const [savingPage, setSavingPage] = useState<typeof result>();
  const [failure, setFailure] = useState<{ page: typeof result; message: string; kind: TraceReadErrorKind }>();
  if (!result) return null;
  const { current } = result;
  const saving = savingPage === result;
  const error = failure?.page === result ? failure.message : result.error;
  const errorKind = failure?.page === result ? failure.kind : result.errorKind;
  async function save() {
    setSavingPage(result);
    try {
      const file = await picker!.call(window);
      if (current()) await streamOriginal(source.read, await file.createWritable(), current);
    } catch (error) {
      if (current() && !(error instanceof DOMException && error.name === 'AbortError')) {
        setFailure({ page: result, message: rawTraceErrorDetail(error) ?? '', kind: classifyTraceError(error) });
      }
    } finally { if (current()) setSavingPage(undefined); }
  }
  const handleRetry = () => {
    if (errorKind === 'read_cut_expired' || errorKind === 'offline' || errorKind === 'stale_scope') {
      onRetry?.();
    }
    setFailure(undefined);
    setPage({ source, offset, retry: retry + 1 });
  };
  return <>
    {error && <TraceErrorNotice error={error} errorKind={errorKind} onRetry={handleRetry} />}
    <pre>{result.text}</pre>
    <Button variant="ghost" disabled={!offset || saving} onClick={() => setPage({ source, offset: offset - TEXT_PAGE, retry })}>←</Button>
    {offset}–{Math.min(offset + TEXT_PAGE, source.end)} / {source.end}
    <Button variant="ghost" disabled={offset + TEXT_PAGE >= source.end || saving} onClick={() => setPage({ source, offset: offset + TEXT_PAGE, retry })}>→</Button>
    {picker && <Button variant="ghost" aria-label={tx('artifacts:attachment-card.download')} disabled={saving} onClick={() => void save()}>↓</Button>}
  </>;
}
