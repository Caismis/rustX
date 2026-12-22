import { McpApp } from './McpApp';
import { appMime } from './mcp-app-bridge';
import { createContext, useMemo, type ReactNode } from 'react';
import type { CapabilityView, ToolExecutionResult, ToolProgress } from '../../../../protocol/app-server/v103';
import { useTranslation } from '../../locale/react';
import { blockCss } from '../../presentation/agent/blockCss';
import { JsonTree } from '../../presentation/primitives/JsonTree';
import { isJsonNumber, parseJson } from '../../presentation/primitives/json';
import { jsonLabels } from '../trajectory/json-labels';

type McpIdentity = { server: string; name: string };
export const McpTools = createContext<ReadonlyMap<string, McpIdentity>>(new Map());

export function McpToolsProvider({ capabilities, children }: { capabilities?: CapabilityView; children: ReactNode }) {
  const tools = useMemo(() => {
    const index = new Map<string, McpIdentity>();
    for (const list of [capabilities?.available_tools, capabilities?.configured_tools, capabilities?.tools]) {
      for (const { id, origin, name } of list ?? []) {
        if (typeof origin === 'object' && 'mcp' in origin) {
          index.set(id, { server: origin.mcp.server_id, name: origin.mcp.plugin?.raw_tool ?? name });
        }
      }
    }
    return index;
  }, [capabilities]);
  return <McpTools value={tools}>{children}</McpTools>;
}

function Value({ value, label }: { value: unknown; label: string }) {
  const tx = useTranslation();
  if (value !== null && typeof value === 'object' && !isJsonNumber(value)) {
    return <JsonTree data={value} label={label} labels={jsonLabels(tx)} className="[font:var(--type-markdown-code-block-small)]!"/>;
  }
  return <pre className={`${blockCss.code} m-0 whitespace-pre-wrap wrap-anywhere`}>{JSON.stringify(value)}</pre>;
}

function Arguments({ raw, label }: { raw: string; label: string }) {
  let value: unknown;
  try { value = parseJson(raw); }
  catch { return <pre className={`${blockCss.code} m-0 whitespace-pre-wrap wrap-anywhere`}>{raw}</pre>; }
  return <Value value={value} label={label}/>;
}

export function McpCall({ server, name, raw, argumentView, result, status, progress }: {
  server?: string; name: string;
  raw: string; argumentView?: ReactNode; result?: ToolExecutionResult; status: string; progress?: ToolProgress | null;
}) {
  const tx = useTranslation();
  const input = tx('tools:mcp.arguments'), output = tx('tools:mcp.result');
  const state = result?.status;
  const diagnostic = state && ('error' in state ? state.error : state.type === 'denied' ? state.reason : 'detail' in state ? state.detail : undefined);
  const units = progress?.total != null ? `${progress.completed ?? '—'} / ${progress.total}` : progress?.completed;
  const progressText = [progress?.message, units].filter(value => value != null && value !== '').join(' · ');
  return <div data-mcp-call className={`${blockCss.result} ${blockCss.detail} rounded-lg border bg-card divide-y`}>
    <dl className="m-0 grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1 px-3 py-2">
      {server && <><dt className="text-muted-foreground">{tx('tools:mcp.server')}</dt><dd className="m-0 font-mono wrap-anywhere">{server}</dd></>}
      <dt className="text-muted-foreground">{tx('tools:mcp.tool')}</dt><dd className="m-0 font-mono wrap-anywhere">{name}</dd>
    </dl>
    <section className="p-3">
      <h4 className="m-0 mb-1 font-medium text-muted-foreground">{input}</h4>
      <div data-mcp-arguments className="max-h-[min(240px,30vh)] overflow-auto overscroll-contain [&>pre]:[font:var(--type-markdown-code-block-small)]">
        {argumentView ?? <Arguments raw={raw} label={input}/>}
      </div>
    </section>
    {result?.artifacts?.filter(file => file.mime_type === appMime).map(file =>
      <McpApp key={file.artifact_id} id={file.artifact_id} name={name}/>)}
    {progressText && <p className="m-0 p-3 wrap-anywhere" role="status">{progressText}</p>}
    {result && <section className="p-3">
      <h4 className="m-0 mb-1 font-medium text-muted-foreground">{output}</h4>
      <div className="grid min-w-0 gap-2 max-h-[min(320px,40vh)] overflow-auto">
        {diagnostic && <p className="m-0 whitespace-pre-wrap wrap-anywhere text-destructive-foreground">{diagnostic}</p>}
        {result.content?.map((block, index) => block.type === 'json'
          ? <Value key={index} value={block.value} label={output}/>
          : block.type === 'text' ? <p key={index} className="m-0 whitespace-pre-wrap wrap-anywhere">{block.text}</p> : null)}
        {!result.content?.length && !diagnostic && <span>{status}</span>}
        {result.truncation?.truncated && <span className="text-muted-foreground">{tx('common:search-block.bounded-output')}</span>}
      </div>
    </section>}
  </div>;
}
