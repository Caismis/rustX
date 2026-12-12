import type { EditorLocator, EditorPage, UserInputBlock } from './v90.ts';

export interface RestoredEditor {
  content: UserInputBlock[];
  unavailableAttachments: number;
}

/** Read a known committed lineage input; never retry the lineage mutation. */
export async function readEditor(locator: EditorLocator, read: (block: number, offset: number) => Promise<EditorPage>, current: () => boolean): Promise<RestoredEditor> {
  const content: UserInputBlock[] = [];
  let unavailableAttachments = 0;
  let block = 0, bytes = 0, textBlocks = 0;
  const budgetExceeded = () => new Error('Editor content is deferred because it exceeds the input budget. Read the original conversation before editing.');
  while (current()) {
    let offset = 0, text = '', decoder = new TextDecoder('utf-8',{ignoreBOM:true});
    let nextBlock: number | undefined;
    do {
      const page = await read(block, offset);
      if (!current()) throw new Error('Editor view was replaced.');
      if (JSON.stringify(page.locator) !== JSON.stringify(locator) || page.block_index !== block) throw new Error('Editor source identity mismatch.');
      nextBlock = page.next_block ?? undefined;
      if (page.upload) { content.push({ type: 'upload', ...page.upload }); break; }
      if (!page.chunk) {
        unavailableAttachments += 1;
        break;
      }
      if (offset === 0) textBlocks += 1;
      if (textBlocks > 32) throw budgetExceeded();
      const chunk=page.chunk;
      if(chunk.data_base64.length>87_384 || chunk.data_base64.length%4!==0 || chunk.data_base64.length/4*3-(chunk.data_base64.endsWith('==')?2:chunk.data_base64.endsWith('=')?1:0)>65_536)throw new Error('Encoded native range exceeds the decoded byte bound.');
      const data = Uint8Array.from(atob(chunk.data_base64), value => value.charCodeAt(0));
      if (chunk.offset !== offset || chunk.end_offset !== offset + data.length || data.length > 65_536 || !data.length && !chunk.complete) throw new Error('Invalid editor content range.');
      bytes += data.length;
      if (bytes > 786_432) throw budgetExceeded();
      text += decoder.decode(data, { stream: !chunk.complete });
      if (chunk.complete) { content.push({ type: 'text', text }); break; }
      if (chunk.next_offset == null || chunk.next_offset <= offset) throw new Error('Editor content failed to advance.');
      offset = chunk.next_offset;
    } while (current());
    if (nextBlock === undefined) return { content, unavailableAttachments };
    if (nextBlock <= block) throw new Error('Editor block page failed to advance.');
    block = nextBlock;
  }
  throw new Error('Editor view was replaced.');
}
