import { useEffect, useRef, useState } from 'react';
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
  const [result, setResult] = useState<{ source: PagedOriginal; offset: number; text?: string; error?: string }>();
  const [saving, setSaving] = useState(false);
  const active = owned();
  const life = useRef<object>(undefined);
  useEffect(() => {
    if (!active) return;
    const token = life.current = {};
    const current = () => life.current === token && latest.current();
    setSaving(false);
    void textPage(source, offset, current).then(text => {
      if (current()) setResult({ source, offset, text });
    }, error => { if (current()) setResult({ source, offset, error: String(error).slice(0, 512) }); });
    return () => { life.current = undefined; };
  }, [source, offset, active]);
  async function save() {
    const token = life.current;
    const current = () => !!token && token === life.current && latest.current();
    setSaving(true);
    try {
      const file = await picker!.call(window);
      if (current()) await streamOriginal(source.read, await file.createWritable(), current);
    } catch (error) {
      if (current() && !(error instanceof DOMException && error.name === 'AbortError')) setResult(previous => ({ ...previous, source, offset, error: String(error).slice(0, 512) }));
    } finally { if (current()) setSaving(false); }
  }
  if (!active || result?.source !== source || result.offset !== offset) return null;
  return <>
    {result.error && <p role="alert">{result.error}</p>}
    <pre>{result.text}</pre>
    <Button variant="ghost" disabled={!offset || saving} onClick={() => setPage({ source, offset: offset - TEXT_PAGE })}>←</Button>
    {offset}–{Math.min(offset + TEXT_PAGE, source.end)} / {source.end}
    <Button variant="ghost" disabled={offset + TEXT_PAGE >= source.end || saving} onClick={() => setPage({ source, offset: offset + TEXT_PAGE })}>→</Button>
    {picker && <Button variant="ghost" aria-label={tx('artifacts:attachment-card.download')} disabled={saving} onClick={() => void save()}>↓</Button>}
  </>;
}
