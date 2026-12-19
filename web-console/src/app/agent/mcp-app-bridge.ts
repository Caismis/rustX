export const appMime = 'application/vnd.rustx.mcp-app+json';
export type AppBundle = { html: string; arguments: Record<string, unknown>; result: Record<string, unknown> };
export type AppAction = { kind: 'link' | 'message'; value: string; finish: (allowed: boolean | 'blocked') => void };

function record(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === 'object' && !Array.isArray(value);
}

export function readBundle(bytes: Uint8Array): AppBundle {
  const value: unknown = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(bytes));
  if (!record(value) || typeof value.html !== 'string' || !value.html
    || !record(value.arguments) || !record(value.result) || !Array.isArray(value.result.content)) throw new Error('Invalid MCP App');
  return { html: value.html, arguments: value.arguments, result: value.result };
}

const policy = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; media-src data:; font-src data:; base-uri 'none'; form-action 'none'; object-src 'none'; frame-src 'none'; connect-src 'none'";

export function mountApp(frame: HTMLIFrameElement, app: AppBundle, messages: boolean,
  prompt: (action?: AppAction) => void, failed: () => void) {
  let phase: 'new' | 'starting' | 'ready' | 'closed' = 'new';
  let waiting = false;
  const theme = () => document.body.hasAttribute('data-ds-dark-theme') ? 'dark' : 'light';
  const post = (body: object) => frame.contentWindow?.postMessage({ jsonrpc: '2.0', ...body }, '*');
  const timeout = window.setTimeout(() => { if (phase !== 'ready') failed(); }, 15000);
  function receive(event: MessageEvent<unknown>) {
    if (!frame.contentWindow || event.source !== frame.contentWindow || event.origin !== 'null' || phase === 'closed') return;
    if (!record(event.data) || event.data.jsonrpc !== '2.0') return;
    const { id, method, params = {} } = event.data;
    if (typeof method !== 'string' || !record(params)) return;
    if (id !== undefined && !(typeof id === 'string' && id.length <= 256) && !Number.isSafeInteger(id)) return;
    const error = (code: number, reason: string) => {
      if (id !== undefined) post({ id, error: { code, message: reason } });
    };
    if (method === 'ui/initialize' && id !== undefined && phase === 'new' && typeof params.protocolVersion === 'string') {
      phase = 'starting';
      post({ id, result: {
        protocolVersion: '2026-01-26', hostInfo: { name: 'rustX', version: '0.1.0' },
        hostCapabilities: { openLinks: {}, ...(messages && { message: { text: {} } }), sandbox: { csp: {} } },
        hostContext: { displayMode: 'inline', availableDisplayModes: ['inline'], platform: 'web',
          theme: theme(), locale: document.documentElement.lang || navigator.language },
      } });
      return;
    }
    if (method === 'ui/notifications/initialized' && id === undefined && phase === 'starting') {
      phase = 'ready';
      window.clearTimeout(timeout);
      post({ method: 'ui/notifications/tool-input', params: { arguments: app.arguments } });
      post({ method: 'ui/notifications/tool-result', params: app.result });
      return;
    }
    if (phase !== 'ready') return error(-32002, 'App is not initialized');
    if (id === undefined) {
      if (method === 'ui/notifications/size-changed' && typeof params.height === 'number' && Number.isFinite(params.height))
        frame.height = String(Math.max(120, Math.min(800, Math.ceil(params.height))));
      return;
    }
    if (method === 'ui/request-display-mode') return post({ id, result: { mode: 'inline' } });
    if (method === 'ping') return post({ id, result: {} });
    if (waiting) return error(-32000, 'An action is already pending');
    const finish = (allowed: boolean | 'blocked') => {
      if (!waiting || phase !== 'ready') return;
      waiting = false;
      prompt();
      if (allowed === 'blocked') error(-32000, 'Browser could not open the link');
      else if (allowed) post({ id, result: {} });
      else error(-32000, 'Action declined');
    };
    if (method === 'ui/open-link') {
      const url = typeof params.url === 'string' && params.url.length <= 8192 ? URL.parse(params.url) : null;
      if (!url || url.protocol !== 'https:' || url.username || url.password) return error(-32602, 'Expected an HTTPS link');
      waiting = true;
      prompt({ kind: 'link', value: url.href, finish });
    } else if (method === 'ui/message' && messages) {
      const { content } = params;
      const block = Array.isArray(content) && content.length === 1 ? content[0] : content;
      if (params.role !== 'user' || !record(block) || block.type !== 'text'
        || typeof block.text !== 'string' || !block.text.trim() || block.text.length > 8192)
        return error(-32602, 'Expected one text block');
      waiting = true;
      prompt({ kind: 'message', value: block.text, finish });
    } else error(-32601, 'Unsupported app request');
  }
  const appearance = new MutationObserver(() => {
    if (phase === 'ready') post({ method: 'ui/notifications/host-context-changed', params: { theme: theme() } });
  });
  appearance.observe(document.body, { attributes: true, attributeFilter: ['data-ds-dark-theme'] });
  window.addEventListener('message', receive);
  frame.srcdoc = sandbox(app.html);
  return () => {
    window.clearTimeout(timeout);
    appearance.disconnect();
    window.removeEventListener('message', receive);
    if (phase === 'ready') post({ id: 'teardown', method: 'ui/resource-teardown', params: { reason: 'View closed' } });
    phase = 'closed';
  };
}

function sandbox(html: string) {
  const inner = document.createElement('iframe');
  inner.sandbox.add('allow-scripts');
  inner.referrerPolicy = 'no-referrer';
  inner.title = 'MCP App';
  inner.srcdoc = html;
  return `<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${policy}">
    <meta name="referrer" content="no-referrer"><style>body{margin:0}iframe{display:block;width:100%;height:100vh;border:0}</style>
    <script>addEventListener('message', event => {
      const app = document.querySelector('iframe').contentWindow;
      if (event.source === parent) app.postMessage(event.data, '*');
      else if (event.source === app && event.origin === 'null') parent.postMessage(event.data, '*');
    });</script>${inner.outerHTML}`;
}
