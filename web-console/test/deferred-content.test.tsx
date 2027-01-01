import { act, cleanup, render, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { SourceContent } from '../src/app/agent/SourceContent';
import { streamOriginal } from '../../protocol/app-server/stream-original';
import { readTraceValue } from '../src/client/trace-content';
import { PagedOriginal } from '../src/client/content-text';
import { Server, checkpoint, readCut, snapshot } from './fixture';
import { JournalSourceProvider } from '../src/app/agent/ObservationSource';
import { Message } from '../src/app/agent/Message';
import type { ContentBinding, ContentChunk, ContentRef } from '../../protocol/app-server/v109';
import { messageSource } from '../../protocol/app-server/content-identity';
afterEach(()=>{cleanup();vi.restoreAllMocks();});
const reference=(id:string,bytes:number):ContentRef=>({conversation_id:'conversation-A',source:{type:'live_publication_prefix',component:'payload',stream_id:'stream-A',message_id:id,attempt_id:'attempt-A',turn_id:'turn-A',publication_request_id:'request-A',block_index:0},representation:'utf8_text',content_revision:1,readable_end:bytes});
const binding=(ref:ContentRef):ContentBinding=>({path:['messages','0','content','0','text'],content_ref:ref,deferred:true});
const chunk=(ref:ContentRef,bytes:Uint8Array,offset=0):ContentChunk=>({content_ref:ref,offset,end_offset:offset+bytes.length,readable_end:ref.readable_end,data_base64:btoa(Array.from(bytes,b=>String.fromCharCode(b)).join('')),next_offset:offset+bytes.length<ref.readable_end?offset+bytes.length:null,complete:offset+bytes.length===ref.readable_end});
it('reads large content on demand and replaces the previous text across a split character', async () => {
 const bytes = new TextEncoder().encode('x'.repeat(65535) + '€tail');
 const ref = reference('large', bytes.length), offsets: number[] = [];
 const ui = render(<SourceContent bindings={[binding(ref)]} owned={() => true} read={async (_, offset) => {
   offsets.push(offset);
   return chunk(ref, bytes.slice(offset, offset + 65536), offset);
 }}/>);
 await waitFor(() => expect(ui.container.querySelector('pre')?.textContent?.length).toBe(65535));
 expect(offsets).toEqual([0]);
 await act(async () => ui.getByRole('button', { name: '→' }).click());
 expect(ui.container.querySelector('pre')?.textContent).toBe('€tail');
 await act(async () => ui.getByRole('button', { name: '←' }).click());
 expect(ui.container.querySelector('pre')?.textContent?.length).toBe(65535);
});
it.each([4, 192])('opens a %i-page Trace original with one read and streams exact bytes under backpressure', async pages => {
 const cut = checkpoint(snapshot()).read_cut, field = {domain:'messages',item_offset:0,path:['text']};
 let written = 0, reads = 0;
 const reader = {value: async (_cut: typeof cut, _field: unknown, offset: number) => {
   expect(offset).toBe(written);
   reads++;
   const next = offset + 65536;
   return {cut,...field,offset,representation:'utf8_text' as const,readable_end:pages * 65536,
     next_offset: next === pages * 65536 ? null : next,bytes_base64:btoa(String.fromCharCode(32 + offset / 65536).repeat(65536))};
 }};
 const source = await readTraceValue(reader,cut,field,()=>true).catch(error => error);
 expect(source).toBeInstanceOf(PagedOriginal);
 expect(reads).toBe(1);
 const close = vi.fn(), abort = vi.fn();
 await streamOriginal(source.read, {write: async bytes => {
   await Promise.resolve();
   expect(bytes.every(byte => byte === 32 + written / 65536)).toBe(true);
   written += bytes.length;
 },close,abort},()=>true);
 expect(written).toBe(pages * 65536);
 expect(reads).toBe(pages);
 expect(close).toHaveBeenCalledOnce();
 expect(abort).not.toHaveBeenCalled();
}, 15000);

it('writes the complete original through the browser file picker from a later page', async () => {
 const bytes = new TextEncoder().encode('a'.repeat(65535) + '€tail');
 const ref = reference('download', bytes.length);
 const written: number[] = [], close = vi.fn(), abort = vi.fn();
 const write = async (part: Uint8Array) => { written.push(...part); };
 vi.stubGlobal('showSaveFilePicker', async () => ({ createWritable: async () => ({write,close,abort}) }));
 try {
   const ui = render(<SourceContent bindings={[binding(ref)]} owned={() => true} read={async (_, offset) =>
     chunk(ref,bytes.slice(offset,offset+65536),offset)}/>);
   const next = await ui.findByRole('button', {name:'→'});
   await act(async () => next.click());
   await act(async () => ui.getByRole('button', {name:'Download'}).click());
   expect(close).toHaveBeenCalledOnce();
   expect(abort).not.toHaveBeenCalled();
   expect(new TextDecoder().decode(Uint8Array.from(written))).toBe('a'.repeat(65535) + '€tail');
 } finally { vi.unstubAllGlobals(); }
});

it('aborts a replaced export before requesting another range',async()=>{
 let active = true;
 const read = vi.fn(async()=>({bytes:new Uint8Array([42]),next:1})), close = vi.fn(), abort = vi.fn();
 await expect(streamOriginal(read,{write:async()=>{active=false;},close,abort},()=>active)).rejects.toThrow(/replaced/);
 expect(read).toHaveBeenCalledOnce();
 expect(abort).toHaveBeenCalledOnce();
 expect(close).not.toHaveBeenCalled();
});

it('reads deferred content silently and still reports a failed read', async () => {
 const ref = reference('quiet', 3);
 let reject!: (reason: Error) => void;
 const read = vi.fn(() => new Promise<ContentChunk>((_resolve, fail) => { reject = fail; }));
 const ui = render(<SourceContent bindings={[binding(ref)]} owned={() => true} read={read}/>);
 expect(read).toHaveBeenCalledTimes(1);
 expect(ui.queryByRole('status')).toBeNull(); expect(ui.container.textContent).toBe('');
 await act(async () => reject(new Error('Content read failed')));
 expect(ui.getByRole('alert').textContent).toContain('Content read failed');
});
it('retains only released presentation text while read admission is withdrawn and fences late old reads', async () => {
 const owner = Symbol('conversation'), first = reference('retained', 3), next = { ...first, content_revision: 2, readable_end: 6 };
 let finishOld!: (value: ContentChunk) => void, finishFresh!: (value: ContentChunk) => void, oldCurrent!: () => boolean;
 const oldRead = vi.fn((ref: ContentRef, _offset: number, current: () => boolean) => ref === first ? Promise.resolve(chunk(ref, new TextEncoder().encode('old'))) : new Promise<ContentChunk>(resolve => { finishOld = resolve; oldCurrent = current; }));
 const freshRead = vi.fn(() => new Promise<ContentChunk>(resolve => { finishFresh = resolve; }));
 const ui = render(<SourceContent presentationOwner={owner} bindings={[binding(first)]} owned={() => true} read={oldRead}/>);
 const body = await ui.findByText('old');
 ui.rerender(<SourceContent presentationOwner={owner} bindings={[binding(next)]} owned={() => true} read={oldRead}/>);
 expect(oldRead).toHaveBeenCalledTimes(2);
 ui.rerender(<SourceContent presentationOwner={owner} bindings={[binding(next)]} owned={() => false}/>);
 expect(ui.getByText('old')).toBe(body); expect(oldCurrent()).toBe(false);
 await act(async () => finishOld(chunk(next, new TextEncoder().encode('badbad'))));
 expect(ui.getByText('old')).toBe(body); expect(ui.queryByText('badbad')).toBeNull(); expect(oldRead).toHaveBeenCalledTimes(2);
 ui.rerender(<SourceContent presentationOwner={owner} bindings={[binding(next)]} owned={() => true} read={freshRead}/>);
 expect(ui.getByText('old')).toBe(body); expect(freshRead).toHaveBeenCalledTimes(1);
 await act(async () => finishFresh(chunk(next, new TextEncoder().encode('oldnew'))));
 expect(ui.getByText('oldnew')).toBe(body);
 ui.rerender(<SourceContent presentationOwner={Symbol('replacement')} bindings={[binding(next)]} owned={() => false}/>);
 expect(ui.queryByText('oldnew')).toBeNull();
});
it('keeps released text mounted while the matching aborted message loads its canonical content', async () => {
 const owner = Symbol('conversation'), live = reference('interrupted', 3);
 const canonical: ContentRef = { ...live, source: { type: 'canonical_message_block', component: 'payload', locator: { type: 'by_message_id', message_id: 'interrupted' }, block_index: 0 } };
 const bytes = new TextEncoder().encode('old');
 let finish!: (value: ContentChunk) => void;
 const read = vi.fn((ref: ContentRef) => ref === live ? Promise.resolve(chunk(ref, bytes)) : new Promise<ContentChunk>(resolve => { finish = resolve; }));
 const ui = render(<SourceContent presentationOwner={owner} bindings={[binding(live)]} owned={() => true} read={read}/>);
 const body = await ui.findByText('old');
 ui.rerender(<SourceContent aborted presentationOwner={owner} bindings={[binding(canonical)]} owned={() => true} read={read}/>);
 expect(ui.getByText('old')).toBe(body);
 expect(read).toHaveBeenLastCalledWith(canonical, 0, expect.any(Function));
 await act(async () => finish(chunk(canonical, bytes)));
 expect(ui.getByText('old')).toBe(body);
});
it.each(['stream', 'frontier', 'revision'] as const)('scoped presentation retention still rejects a %s replacement or regression', async change => {
 const owner = Symbol('conversation'), first = { ...reference('text', 3), content_revision: 2 };
 const next: ContentRef = { ...first, content_revision: change === 'revision' ? 1 : 3, readable_end: change === 'frontier' ? 2 : 4,
  source: first.source.type === 'live_publication_prefix' ? { ...first.source, stream_id: change === 'stream' ? 'replacement' : first.source.stream_id } : first.source };
 const ui = render(<SourceContent presentationOwner={owner} bindings={[binding(first)]} owned={() => true} read={async () => chunk(first, new TextEncoder().encode('old'))}/>);
 await ui.findByText('old');
 ui.rerender(<SourceContent presentationOwner={owner} bindings={[binding(next)]} owned={() => false}/>);
 expect(ui.queryByText('old')).toBeNull();
});
it('keeps the same rendered body when a hydrated field becomes fully inline without another read', async () => {
 const owner = Symbol('conversation'), ref = reference('inline', 3), read = vi.fn(async () => chunk(ref, new TextEncoder().encode('old')));
 const ui = render(<SourceContent presentationOwner={owner} bindings={[binding(ref)]} owned={() => true} read={read}/>);
 const body = await ui.findByText('old');
 ui.rerender(<SourceContent presentationOwner={owner} bindings={[{ ...binding(ref), deferred: false }]} inlineText="old" owned={() => true} read={read}/>);
 expect(ui.getByText('old')).toBe(body); expect(read).toHaveBeenCalledTimes(1);
 ui.rerender(<SourceContent presentationOwner={owner} bindings={[binding(ref)]} owned={() => false}/>);
 expect(ui.getByText('old')).toBe(body); expect(read).toHaveBeenCalledTimes(1);
});
it('keeps the released live prefix and DOM while the same source advances to a larger exact reference', async () => {
 const prefix = 'x'.repeat(30000), extended = prefix + ' next fragment', first = reference('growing', prefix.length);
 const next = { ...first, content_revision: 2, readable_end: extended.length };
 let finish!: (value: ContentChunk) => void;
 const read = vi.fn((ref: ContentRef, _offset: number) => ref.content_revision === 1 ? Promise.resolve(chunk(ref, new TextEncoder().encode(prefix))) : new Promise<ContentChunk>(resolve => { finish = resolve; }));
 const ui = render(<SourceContent bindings={[binding(first)]} owned={() => true} read={read} fallback={<span>Inline header</span>}/>);
 await waitFor(() => expect(ui.container.querySelector('pre')?.textContent).toBe(prefix));
 const body = ui.container.querySelector('pre');
 ui.rerender(<SourceContent bindings={[binding(next)]} owned={() => true} read={read} fallback={<span>Inline header</span>}/>);
 expect(ui.container.querySelector('pre')).toBe(body); expect(body?.textContent).toBe(prefix);
 expect(read.mock.calls.at(-1)?.[0]).toEqual(next);
 expect(read.mock.calls.at(-1)?.[1]).toBe(prefix.length);
 await act(async () => finish(chunk(next, new TextEncoder().encode(extended.slice(prefix.length)), prefix.length)));
 expect(ui.container.querySelector('pre')).toBe(body); expect(body?.textContent).toBe(extended);
});
it.each(['stream', 'frontier', 'revision'] as const)('does not retain live bytes across a %s replacement or regression', async change => {
 const first = { ...reference('text', 3), content_revision: 2 };
 const next: ContentRef = { ...first, content_revision: change === 'revision' ? 1 : 3, readable_end: change === 'frontier' ? 2 : 4,
   source: first.source.type === 'live_publication_prefix' ? { ...first.source, stream_id: change === 'stream' ? 'different-stream' : first.source.stream_id } : first.source };
 let finish!: (value: ContentChunk) => void;
 const read = vi.fn((ref: ContentRef) => ref === first ? Promise.resolve(chunk(ref, new TextEncoder().encode('old'))) : new Promise<ContentChunk>(resolve => { finish = resolve; }));
 const ui = render(<SourceContent bindings={[binding(first)]} owned={() => true} read={read} fallback={<span>New source loading</span>}/>);
 await ui.findByText('old');
 ui.rerender(<SourceContent bindings={[binding(next)]} owned={() => true} read={read} fallback={<span>New source loading</span>}/>);
 expect(ui.queryByText('old')).toBeNull(); expect(ui.getByText('New source loading')).toBeTruthy();
 await act(async () => finish(chunk(next, new TextEncoder().encode('new!'.slice(0, next.readable_end)))));
 expect(ui.getByText('new!'.slice(0, next.readable_end))).toBeTruthy();
});
it('coalesces a growing source behind one read and hides released bytes immediately on ownership revocation', async () => {
 const first = reference('text', 3), second = { ...first, content_revision: 2, readable_end: 6 }, third = { ...first, content_revision: 3, readable_end: 9 };
 let finish!: (value: ContentChunk) => void, current!: () => boolean;
 const read = vi.fn((ref: ContentRef, _offset: number, owns: () => boolean) => {
   if (ref === second) { current = owns; return new Promise<ContentChunk>(resolve => { finish = resolve; }); }
   return Promise.resolve(chunk(ref, new TextEncoder().encode(ref === first ? 'old' : 'oldnewest').slice(_offset), _offset));
 });
 const ui = render(<SourceContent bindings={[binding(first)]} owned={() => true} read={read}/>); await ui.findByText('old');
 ui.rerender(<SourceContent bindings={[binding(second)]} owned={() => true} read={read}/>);
 ui.rerender(<SourceContent bindings={[binding(third)]} owned={() => true} read={read}/>);
 expect(current()).toBe(true);
 expect(read).toHaveBeenCalledTimes(2);
 expect(ui.getByText('old')).toBeTruthy();
 await act(async () => finish(chunk(second, new TextEncoder().encode('new'), 3)));
 await ui.findByText('oldnewest');
 expect(read.mock.calls.map(call => call[1])).toEqual([0, 3, 6]);
 ui.rerender(<SourceContent bindings={[binding(third)]} owned={() => false} read={read}/>);
 expect(ui.queryByText('oldnewest')).toBeNull();
 ui.rerender(<SourceContent bindings={[binding(third)]} owned={() => true} read={read}/>);
 await ui.findByText('oldnewest'); expect(read).toHaveBeenCalledTimes(4);
});
it('keeps the released prefix visible beside a failed extension read', async () => {
 const first = reference('text', 3), next = { ...first, content_revision: 2, readable_end: 6 };
 const read = vi.fn((ref: ContentRef) => ref === first ? Promise.resolve(chunk(ref, new TextEncoder().encode('old'))) : Promise.reject(Error('Extension read unavailable')));
 const ui = render(<SourceContent bindings={[binding(first)]} owned={() => true} read={read}/>); const body = await ui.findByText('old');
 ui.rerender(<SourceContent bindings={[binding(next)]} owned={() => true} read={read}/>);
 await ui.findByRole('alert'); expect(ui.getByText('old')).toBe(body);
});
it('automatically assembles split UTF-8 chunks without exposing byte-reading controls',async()=>{
 const bytes=new TextEncoder().encode('原始内容完整显示'),ref=reference('text',bytes.length),read=vi.fn(async(_ref:ContentRef,offset:number)=>chunk(ref,bytes.slice(offset,offset===0?2:bytes.length),offset));
 const ui=render(<SourceContent bindings={[binding(ref)]} owned={()=>true} read={read}/>);
 await waitFor(()=>expect(ui.container.querySelector('pre')?.textContent).toBe('原始内容完整显示'));
 expect(read.mock.calls.map(call=>call[1])).toEqual([0,2]);expect(ui.queryAllByRole('button')).toHaveLength(0);
});
it('replacing content rejects a physically late reply from the old identity',async()=>{
 const old=reference('old',3),next=reference('next',3);let finish!:(chunk:ContentChunk)=>void,owns!:()=>boolean;
 const read=(ref:ContentRef,_offset:number,current:()=>boolean)=>ref===old?(owns=current,new Promise<ContentChunk>(resolve=>{finish=resolve;})):Promise.resolve(chunk(next,new TextEncoder().encode('new')));
 const ui=render(<SourceContent bindings={[binding(old)]} owned={()=>true} read={read}/>);ui.rerender(<SourceContent bindings={[binding(next)]} owned={()=>true} read={read}/>);
 expect(owns()).toBe(false);await act(async()=>finish(chunk(old,new TextEncoder().encode('old'))));await ui.findByText('new');expect(ui.queryByText('old')).toBeNull();
});
it('same-source callback changes retain an in-flight read; revoked ownership fences it',async()=>{
 const ref=reference('same',3);let finish!:(chunk:ContentChunk)=>void,owns!:()=>boolean;
 const read=vi.fn((_ref:ContentRef,_offset:number,current:()=>boolean)=>{owns=current;return new Promise<ContentChunk>(resolve=>{finish=resolve;});});
 const ui=render(<SourceContent bindings={[binding(ref)]} owned={()=>true} read={read}/>);ui.rerender(<SourceContent bindings={[binding(ref)]} owned={()=>true} read={read}/>);expect(owns()).toBe(true);expect(read).toHaveBeenCalledTimes(1);
 ui.rerender(<SourceContent bindings={[binding(ref)]} owned={()=>false} read={read}/>);expect(owns()).toBe(false);await act(async()=>finish(chunk(ref,new TextEncoder().encode('old'))));expect(ui.queryByText('old')).toBeNull();
});
it('preserves binary bytes and opaque JSON exactly',async()=>{
 for(const [bytes,representation] of [[Uint8Array.of(0,255,128,10,65,0),'binary_bytes'],[new TextEncoder().encode('{ "wide": 9007199254740993, "escape": "\\u0061" }'),'canonical_json_v1']] as const){
 const ref={...reference(representation,bytes.length),representation};const ui=render(<SourceContent bindings={[binding(ref)]} owned={()=>true} read={async()=>chunk(ref,bytes)}/>);
 await waitFor(()=>expect(ui.container.querySelector('pre')?.textContent).toBe(representation==='binary_bytes'?btoa(Array.from(bytes,b=>String.fromCharCode(b)).join('')):new TextDecoder().decode(bytes)));ui.unmount();}
});
it('rejects a source substitution without publishing its bytes',async()=>{
 const ref=reference('expected',3),other=reference('other',3);
 const ui=render(<SourceContent bindings={[binding(ref)]} owned={()=>true} read={async()=>chunk(other,new TextEncoder().encode('bad'))}/>);
 await ui.findByRole('alert');expect(ui.queryByText('bad')).toBeNull();
});

it('a finite browser body reads the missing native bytes even when the native header was inline', async () => {
 const server=new Server();await server.attached('A');
 try {
  const bytes=new TextEncoder().encode('Full native body'),ref=reference('large',bytes.length),data={...binding(ref),deferred:false};
  server.handlers.set('conversation/contentRead',()=>({type:'content_chunk',chunk:chunk(ref,bytes)}));
  const ui=render(<JournalSourceProvider source={{client:server.client,target:server.target('A'),cut:()=>undefined,owned:()=>true}} content={[data]}><Message message={{role:'assistant',id:'large',content:[{type:'text',text:''}]}}/></JournalSourceProvider>);
  await ui.findByText('Full native body');
 }finally{cleanup();server.client.disconnect();}
});

it('a stale local binding path cannot override an explicit native message identity', async () => {
 const server=new Server();await server.attached('A');
 try {
  const message={role:'assistant' as const,id:'current',content:[{type:'text' as const,text:'Current body'}]},data={...binding(reference('other',30)),deferred:false};
  const ui=render(<JournalSourceProvider source={{client:server.client,target:server.target('A'),cut:()=>undefined,owned:()=>true}} content={[data]} messages={[message]}><Message message={message}/></JournalSourceProvider>);
  expect(ui.getByText('Current body')).toBeTruthy();
  expect(server.requests.some(row=>row.request.method==='conversation/contentRead')).toBe(false);
 }finally{cleanup();server.client.disconnect();}
});

it('historical and live rows with the same local index retain separate canonical body sources',async()=>{
 const {Server}=await import('./fixture'),{JournalSourceProvider}=await import('../src/app/agent/ObservationSource'),{Message}=await import('../src/app/agent/Message');
 const server=new Server();await server.attached('A');
 try {
  const text=['Original history body','Original live body'];
  const messages=text.map((_,index)=>({id:`message-${index}`,role:'assistant' as const,content:[{type:'text' as const,text:`preview-${index}`}]}));
  const refs=text.map((value,index):ContentRef=>({...reference(`message-${index}`,new TextEncoder().encode(value).length),source:{type:'canonical_message_block',component:'payload',locator:{type:'by_ledger_position',position:index+1},block_index:0}}));
  const bindings=refs.map(ref=>({...binding(ref),path:['transcript','entries','0','item','message','content','0','text']}));
  const pages=messages.map((message,index)=>({entries:[{cursor:String(index+1),item:{type:'message' as const,message}}],content:[bindings[index]]}));
  const cut=checkpoint(snapshot()).read_cut;
  const entry={read:{...readCut(),through:'1',journal:'1'},ledger_through:'1',transcript_total:'1',surface_revision:'0',inherited_through:'0'};
  for (const [index,method] of (['session/historyContentRead','session/traceContentRead'] as const).entries()) {
    server.handlers.set(method, request=>{
      if(request.method!==method)throw Error('method');
      expect(request.params.content_ref).toEqual(refs[index]);
      return {type:'content_chunk',chunk:chunk(refs[index],new TextEncoder().encode(text[index]))};
    });
  }
  const ui=render(<JournalSourceProvider source={{client:server.client,target:server.target('A'),cut:()=>cut,owned:()=>true}} content={bindings} messages={[messages[1]]} transcript={pages[1]} historical history={{...pages[0],source_cut:entry}}><section data-history><Message message={messages[0]}/></section><section data-live><Message message={messages[1]}/></section></JournalSourceProvider>);
  await waitFor(()=>expect(ui.container.querySelector('[data-history]')?.textContent).toBe(text[0]));expect(ui.container.querySelector('[data-live]')?.textContent).toBe(text[1]);
  expect(server.requests.map(row=>row.request.method).filter(name=>name.endsWith('ContentRead'))).toEqual(['session/historyContentRead','session/traceContentRead']);
 }finally{cleanup();server.client.disconnect();}
});

it('a replaced child activation fences its held body even when the canonical reference is unchanged',async()=>{
 const {Server,checkpoint,snapshot}=await import('./fixture'),{JournalSourceProvider}=await import('../src/app/agent/ObservationSource'),{Message}=await import('../src/app/agent/Message');
 const server=new Server();await server.attached('A');server.held.add('conversation/contentRead');
 try {
  const text='Original body',bytes=new TextEncoder().encode(text),ref=reference('same-message',bytes.length),message={id:'same-message',role:'assistant' as const,content:[{type:'text' as const,text:'preview'}]};
  server.handlers.set('conversation/contentRead',()=>({type:'content_chunk',chunk:chunk(ref,bytes)}));
  const renderView=(activation_id:string)=><JournalSourceProvider source={{client:server.client,target:server.target('A'),agentId:'child',cut:()=>({...checkpoint(snapshot()).read_cut,activation_id}),owned:()=>true}} content={[binding(ref)]} messages={[message]}><Message message={message}/></JournalSourceProvider>;
  const ui=render(renderView('old'));const old=await server.waitFor('conversation/contentRead',1);ui.rerender(renderView('new'));const next=await server.waitFor('conversation/contentRead',2);
  await act(async()=>server.reply(old));expect(ui.queryByText(text)).toBeNull();await act(async()=>server.reply(next));await ui.findByText(text);
 }finally{cleanup();server.client.disconnect();}
});

it('streaming text uses its sparse native block index rather than its array position',async()=>{
 const {Server}=await import('./fixture'),{JournalSourceProvider}=await import('../src/app/agent/ObservationSource'),{Message}=await import('../src/app/agent/Message');
 const server=new Server();await server.attached('A');
 try {
  const text='Complete sparse streaming body',bytes=new TextEncoder().encode(text),base=reference('stream-message',bytes.length),ref:ContentRef={...base,source:{...messageSource(base.source)!,block_index:7}};
  server.handlers.set('conversation/contentRead',request=>{if(request.method!=='conversation/contentRead')throw Error('method');expect(messageSource(request.params.content_ref.source)?.block_index).toBe(7);return {type:'content_chunk',chunk:chunk(ref,bytes)};});
  const ui=render(<JournalSourceProvider source={{client:server.client,target:server.target('A'),cut:()=>undefined,owned:()=>true}} content={[binding(ref)]}><Message message={{id:'stream-message',role:'assistant',content:[]}} blocks={[{type:'text',block_index:7,text:'preview'}]} include={[7]} streaming/></JournalSourceProvider>);
  await ui.findByText(text);expect(ui.queryByText('preview')).toBeNull();
 }finally{cleanup();server.client.disconnect();}
});
it('keeps the selected live page and reads only the appended UTF-8 suffix', async () => {
  let bytes = new TextEncoder().encode('x'.repeat(65535) + '€tail');
  const offsets: number[] = [];
  const read = async (ref:ContentRef, offset:number) => {
    offsets.push(offset);
    return chunk(ref, bytes.slice(offset, Math.min(ref.readable_end, offset + 65536)), offset);
  };
  const content = (id: string) => <SourceContent bindings={[binding(reference(id, bytes.length))]} owned={() => true} read={read}/>;
  const ui = render(content('active'));
  const next = await ui.findByRole('button', {name:'→'});
  await act(async () => next.click());
  const text = () => ui.container.querySelector('pre')?.textContent;
  await waitFor(() => expect(text()).toBe('€tail'));
  const firstEnd = bytes.length;
  for (const suffix of ['张', '🙂', 'z']) {
    bytes = new Uint8Array([...bytes, ...new TextEncoder().encode(suffix)]);
    await act(async () => ui.rerender(content('active')));
    expect(text()?.endsWith(suffix)).toBe(true);
  }
  expect(text()).toBe('€tail张🙂z');
  expect(offsets).toEqual([0, 65533, firstEnd, firstEnd + 3, firstEnd + 7]);
  bytes = new TextEncoder().encode('y'.repeat(firstEnd + 8));
  await act(async () => ui.rerender(content('replacement')));
  expect(text()?.length).toBe(65536);
  expect(text()?.[0]).toBe('y');
  expect(offsets.at(-1)).toBe(0);
});
