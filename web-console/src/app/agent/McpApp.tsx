import { createContext, useCallback, useContext, useRef, useState } from 'react';
import { Button } from '../../components/ui/button';
import { useTranslation } from '../../locale/react';
import { ArtifactContext } from '../components/Artifact';
import { AgentConversationContext } from './subagent-context';
import { readBundle, mountApp, type AppAction, type AppBundle } from './mcp-app-bridge';

export const AppDraft = createContext<((text: string) => boolean) | undefined>(undefined);

type View = { kind: 'closed' | 'loading' | 'failed' } | { kind: 'open'; app: AppBundle };

function openLink(url: string): boolean {
  let tab: Window | null = null;
  try {
    tab = window.open('about:blank', '_blank');
    if (!tab || tab.closed) return false;
    tab.opener = null;
    const link = tab.document.createElement('a');
    link.href = url;
    link.rel = 'noreferrer noopener';
    link.click();
    return true;
  } catch {
    tab?.close();
    return false;
  }
}

export function McpApp({ id, name }: { id: string; name: string }) {
  const tx = useTranslation();
  const resources = useContext(ArtifactContext);
  const agent = useContext(AgentConversationContext);
  const draft = useContext(AppDraft);
  const canMessage = !!draft && !agent;
  const [view, setView] = useState<View>({ kind: 'closed' });
  const [action, setAction] = useState<AppAction>();
  const [fallback, setFallback] = useState<string>();
  const reading = useRef<AbortController | undefined>(undefined);
  const owner = useCallback(() => () => reading.current?.abort(), []);
  const mount = useCallback((frame: HTMLIFrameElement | null) => {
    if (!frame || view.kind !== 'open') return;
    return mountApp(frame, view.app, canMessage, setAction, () => setView({ kind: 'failed' }));
  }, [view, canMessage]);
  if (!resources) return null;
  async function open() {
    if (!resources) return;
    const lifetime = new AbortController();
    reading.current = lifetime;
    setView({ kind: 'loading' });
    try {
      const bytes = await resources.readBytes(id, lifetime.signal);
      const app = readBundle(bytes);
      setView({ kind: 'open', app });
    } catch { if (!lifetime.signal.aborted) setView({ kind: 'failed' }); }
  }
  function close() {
    setFallback(undefined);
    setAction(undefined);
    setView({ kind: 'closed' });
  }
  return <section ref={owner} className="grid min-w-0 gap-2 p-3">
    <Button className="justify-self-start" type="button" variant="outline" size="sm" disabled={view.kind === 'loading'}
      onClick={view.kind === 'open' ? close : open}>
      {view.kind === 'open' ? tx('tools:mcp.close-app') : view.kind === 'loading' ? tx('artifacts:workbench.loading') : tx('tools:mcp.open-app')}
    </Button>
    {view.kind === 'failed' && <p role="alert" className="m-0 text-destructive-foreground">{tx('tools:mcp.app-failed')}</p>}
    {view.kind === 'open' && <iframe title={name} ref={mount} className="w-full max-h-[70vh] border-0" height="320"
      sandbox="allow-scripts" referrerPolicy="no-referrer" allow="camera 'none'; microphone 'none'; geolocation 'none'; clipboard-write 'none'; clipboard-read 'none'"/>}
    {fallback && <p role="alert" className="m-0 wrap-anywhere">
      {tx('tools:mcp.link-blocked')} <a href={fallback} target="_blank" rel="noopener noreferrer" className="underline" dir="ltr">{fallback}</a>
    </p>}
    {action && <div className="grid gap-2">
      <p dir="auto" className="m-0 max-h-40 overflow-auto whitespace-pre-wrap wrap-anywhere">{action.value}</p>
      <div className="flex flex-wrap gap-2">
        <Button type="button" variant="outline" size="sm" onClick={() => action.finish(false)}>{tx('tools:mcp.decline')}</Button>
        <Button type="button" size="sm" onClick={() => {
          if (action.kind === 'link') {
            const opened = openLink(action.value);
            setFallback(opened ? undefined : action.value);
            action.finish(opened ? true : 'blocked');
          } else action.finish(canMessage && draft(action.value));
        }}>{action.kind === 'link' ? tx('tools:mcp.open-link') : tx('tools:mcp.add-draft')}</Button>
      </div>
    </div>}
  </section>;
}
