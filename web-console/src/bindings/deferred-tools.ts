import type { RuntimeClientMessageDescriptor, RuntimeClientTranscriptEntry, RuntimeClientTranscriptPage } from '../../../protocol/app-server/v100';
import { messageDescriptor } from '../../../protocol/app-server/message-descriptor';
import { canonicalLocatorKey } from '../../../protocol/app-server/content-identity';

/** Frozen history keeps its own native cut; live typed heads supersede its cache. */
export function deferredToolDescriptors(
  current: readonly RuntimeClientMessageDescriptor[],
  page: RuntimeClientTranscriptPage,
  loaded: readonly RuntimeClientTranscriptEntry[],
  historical: boolean,
): RuntimeClientMessageDescriptor[] {
  const rows = new Map<string,RuntimeClientMessageDescriptor>();
  for(const item of page.deferred_entries ?? []) {
    const descriptor = messageDescriptor(item.value);
    if(descriptor)rows.set(canonicalLocatorKey(descriptor.locator),descriptor);
  }
  if(!historical)for(const descriptor of current) {
    const key = canonicalLocatorKey(descriptor.locator), deferred = rows.get(key);
    rows.set(key, deferred ? { ...deferred, ...descriptor,
      turn_process: descriptor.turn_process ?? deferred.turn_process,
      completed_response: descriptor.completed_response ?? deferred.completed_response,
      identity: descriptor.identity ?? deferred.identity,
      deliveries: descriptor.deliveries ?? deferred.deliveries,
      collections: [...new Map([...deferred.collections, ...descriptor.collections].map(frontier => [frontier.domain, frontier])).values()],
      content: [...new Map([...deferred.content, ...descriptor.content].map(binding => [JSON.stringify(binding.path), binding])).values()],
    } : descriptor);
  }
  const knownIds = new Set(loaded.flatMap(entry=>entry.item.type==='message'?[entry.item.message.id]:[]));
  const knownLocators = new Set(loaded.flatMap(entry=>(entry.tool_calls??[]).map(tool=>canonicalLocatorKey(tool.occurrence.locator))));
  return [...rows.values()].filter(descriptor=>!knownLocators.has(canonicalLocatorKey(descriptor.locator))
    && (descriptor.identity == null || !knownIds.has(descriptor.identity)));
}
