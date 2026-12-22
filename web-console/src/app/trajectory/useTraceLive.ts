import { useEffect, useState } from 'react';
import type { InFlightAssistantMessage, RuntimeClientToolOccurrence, TraceLiveInspection, TraceRecord } from '../../../../protocol/app-server/v103';

export type TraceLiveReader = (request: string | null, tool: RuntimeClientToolOccurrence | null, after: TraceLiveInspection['revision'] | null, current: () => boolean) => Promise<TraceLiveInspection | undefined>;

export function useTraceLive(reader: TraceLiveReader | undefined, request: string | null, tool: RuntimeClientToolOccurrence | null) {
  const toolKey = tool?.locator.type === 'by_ledger_position' ? JSON.stringify(tool) : null;
  const [value, setValue] = useState<{ reader: TraceLiveReader; request: string | null; toolKey: string | null; result: TraceLiveInspection }>();
  useEffect(() => {
    if (!reader || (!request && !toolKey)) return;
    let active = true;
    const occurrence = toolKey ? JSON.parse(toolKey) as RuntimeClientToolOccurrence : null;
    const follow = async () => {
      let after: TraceLiveInspection['revision'] | null = null;
      while (active) {
        const result = await reader(request, occurrence, after, () => active);
        if (!active || !result) break;
        if (after !== result.revision) setValue({ reader, request, toolKey, result });
        after = result.revision;
      }
    };
    void follow().catch(() => {});
    return () => { active = false; };
  }, [reader, request, toolKey]);
  return value?.reader === reader && value?.request === request && value?.toolKey === toolKey ? value.result : undefined;
}

export function withPartialAssistant(records: TraceRecord[], flight: InFlightAssistantMessage | undefined) {
  if (!flight?.request_id || !flight.blocks?.length || records.some(record => record.message_id === flight.message_id)) return records;
  const index = records.findIndex(record => record.kind === 'request' && record.state === 'running' && record.request?.request_id === flight.request_id);
  const request = records[index];
  if (!request) return records;
  const text = flight.blocks.map(block => block.type === 'tool_call' ? block.name : block.text).join(' ');
  const partial: TraceRecord = {
    ...request, id: `partial:${request.id}`, kind: 'assistant', request: null,
    message_id: flight.message_id, has_detail: false, fields: [], collections: [],
    preview: { text: text.trim().replace(/\s+/g, ' ').slice(0, 240), truncated: text.length > 240 },
  };
  return [...records.slice(0, index + 1), partial, ...records.slice(index + 1)];
}
