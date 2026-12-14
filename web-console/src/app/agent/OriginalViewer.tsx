import { useRef, useState } from 'react';
import { useReadSnapshot } from '../useReadSnapshot';
import { useTranslation } from '../../locale/react';
import { Button } from '@/components/ui/button';
import { streamOriginal } from '../../../../protocol/app-server/stream-original';
import { PagedOriginal, TEXT_PAGE, textPage } from '../../client/content-text';

type SavePicker = () => Promise<{ createWritable(): Promise<Parameters<typeof streamOriginal>[1]> }>;

export function OriginalViewer({ source, owned }: { source: PagedOriginal; owned: () => boolean }) {
  const tx = useTranslation();
  const picker = (globalThis as { showSaveFilePicker?: SavePicker }).showSaveFilePicker;
  const latest = useRef(owned); latest.current = owned;
  const [page, setPage] = useState({ source, offset: 0 });
  const offset = page.source === source ? page.offset : 0;
  const active = owned();
  const result = useReadSnapshot<{ current: () => boolean; text?: string; error?: string }>((signal, publish) => {
    const current = () => !signal.aborted && latest.current();
    void textPage(source, offset, current).then(text => {
      if (current()) publish({ current, text });
    }, error => { if (current()) publish({ current, error: String(error).slice(0, 512) }); });
  }, [source, offset, active], active);
  const [savingPage, setSavingPage] = useState<typeof result>();
  const [failure, setFailure] = useState<{ page: typeof result; message: string }>();
  if (!result) return null;
  const { current } = result;
  const saving = savingPage === result;
  const error = failure?.page === result ? failure.message : result.error;
  async function save() {
    setSavingPage(result);
    try {
      const file = await picker!.call(window);
      if (current()) await streamOriginal(source.read, await file.createWritable(), current);
    } catch (error) {
      if (current() && !(error instanceof DOMException && error.name === 'AbortError')) setFailure({ page: result, message: String(error).slice(0, 512) });
    } finally { if (current()) setSavingPage(undefined); }
  }
  return <>
    {error && <p role="alert">{error}</p>}
    <pre>{result.text}</pre>
    <Button variant="ghost" disabled={!offset || saving} onClick={() => setPage({ source, offset: offset - TEXT_PAGE })}>←</Button>
    {offset}–{Math.min(offset + TEXT_PAGE, source.end)} / {source.end}
    <Button variant="ghost" disabled={offset + TEXT_PAGE >= source.end || saving} onClick={() => setPage({ source, offset: offset + TEXT_PAGE })}>→</Button>
    {picker && <Button variant="ghost" aria-label={tx('artifacts:attachment-card.download')} disabled={saving} onClick={() => void save()}>↓</Button>}
  </>;
}
