import { LiveText } from '../../protocol/app-server/live-text.ts';
import { streamRef } from '../../protocol/app-server/test-support/stream.ts';
import { sameToolOccurrence } from '../../protocol/app-server/projection.ts';
import assert from 'node:assert/strict';
import { it } from 'node:test';
import {ViewSubscription} from '../../protocol/app-server/observation.ts';
import { ChildObservation } from '../../protocol/app-server/child-observation.ts';
import { ContentCache } from '../../protocol/app-server/content-cache.ts';
import { readEditor } from '../../protocol/app-server/editor.ts';
import type { ContentRef, ContentChunk, EditorLocator, EditorPage, AgentObservation } from '../../protocol/app-server/v109.ts';
import { JsonlDecoder, encodeRecord } from '../src/protocol/jsonl.ts';
import { checkpoint, snapshot } from './support/fixtures.ts';

const root = {node_id: 'node_35971be6-e9bb-724a-8955-82fe0e42e048', session_id:'s',conversation_id:snapshot().conversation_id,runtime_incarnation:'1',attachment_id:'a'};
function subscribed(after_cursor: string, registration_id: string) {
  return {type:'subscribed' as const, target:root, after_cursor, registration_id};
}

it('T05 registration and version fence replacements before installation',()=>{
  const subscription = new ViewSubscription(root,'4');
  subscription.accept(subscribed('4','fresh'));
  const installed:string[]=[];
  subscription.deliver('fresh',checkpoint(snapshot(),'12'),view=>installed.push(view.cursor));
  for(const [id,version] of [['fresh','12'],['fresh','5'],['old','1000']] as const) {
    subscription.deliver(id,checkpoint(snapshot(),version),()=>assert.fail());
  }
  assert.throws(()=>subscription.deliver('fresh',checkpoint(snapshot(),'13'),()=>{throw new Error('install failed');}),/install failed/);
  assert.equal(subscription.applied,'12');
  assert.deepEqual(installed,['12']);
});

it('T17 partial JSONL delivery preserves the installed version through reconnect',()=>{
  const chain=new ViewSubscription(root,'9');
  chain.accept(subscribed('9','r'));
  const record=encodeRecord(checkpoint(snapshot({shutting_down:true}),'17'));
  const partial=new JsonlDecoder();
  assert.deepEqual(partial.push(record.subarray(0,record.length-1)),[]);
  assert.throws(()=>partial.finish(),/truncated|unterminated|ended/i);
  assert.equal(chain.applied,'9');
  const decoder=new JsonlDecoder();
  assert.deepEqual(decoder.push(record.subarray(0,4)),[]);
  for (const value of decoder.push(record.subarray(4))) {
    chain.deliver('r',value as ReturnType<typeof checkpoint>,view=>assert.equal(view.snapshot.shutting_down,true));
  }
  assert.equal(chain.applied,'17');
});

for (const count of [31,32,33,4097]) it('T20 ignores '+count+' obsolete views before the receipt and accepts one quiet update',()=>{
  const chain=new ViewSubscription(root,'0');
  const stale=checkpoint(snapshot(),'9999');
  for(let i=0;i<count;i++)chain.deliver('old',stale,()=>assert.fail());
  chain.accept(subscribed('0','r'));
  chain.deliver('r',checkpoint(snapshot(),'73'),view=>assert.equal(view.cursor,'73'));
  assert.equal(chain.applied,'73');
});

it('T18 DurableOnly has no Live cursor or execution outcome, and old Activation cannot enter a new view',()=>{
 const conversation=snapshot().conversation_id,child=new ChildObservation('child',conversation,'activation-a');
 const state:AgentObservation={type:'checkpoint',agent_id:'child',conversation_id:conversation,activation_id:'activation-a',source:'durable_only',cursor:null,checkpoint:{...checkpoint(snapshot(),'0'),read_cut:{...checkpoint(snapshot(),'0').read_cut,activation_id:'activation-a'}}};
 child.apply(state);assert.equal(child.phase,'durableOnly');assert.equal(child.cursor,undefined);assert.equal(child.snapshot?.attempt??null,null);
 assert.throws(()=>child.apply({...state,cursor:{agent_id:'child',conversation_id:conversation,activation_id:'activation-a',cursor:'0'}}),/DurableOnly/);
 const successor=new ChildObservation('child',conversation,'activation-b');assert.throws(()=>successor.apply(state),/activation was replaced/);
 const live={...state,checkpoint:{...state.checkpoint,read_cut:{...state.checkpoint.read_cut,activation_id:'activation-b'}},activation_id:'activation-b',source:'live' as const,cursor:{agent_id:'child',conversation_id:conversation,activation_id:'activation-b',cursor:'0'}};
 successor.apply(live);assert.equal(successor.phase,'liveFollowing');
 assert.throws(()=>successor.apply({type:'unchanged',cursor:{...live.cursor,activation_id:'activation-a'}}),/Unconfirmed/);
 successor.apply({type:'unchanged',cursor:live.cursor});
 assert.equal(successor.appliedCursor?.cursor,'0');
 assert.equal(successor.cursor?.cursor,'0');
});
function reference(length:number):ContentRef{return {conversation_id:snapshot().conversation_id,source:{type:'canonical_message_block',component:'payload',locator:{type:"by_message_id",message_id:'content'},block_index:0},representation:'utf8_text',content_revision:1,readable_end:length};}
function chunk(ref:ContentRef,offset:number,bytes:Uint8Array):ContentChunk {const end=offset+bytes.length;return {content_ref:ref,offset,data_base64:Buffer.from(bytes).toString('base64'),end_offset:end,readable_end:ref.readable_end,next_offset:end<ref.readable_end?end:null,complete:end===ref.readable_end};}
it('T19 byte cache preserves UTF8 split boundaries and refuses changed source/frontier evidence',async()=>{
 const bytes=Buffer.from('🙂水'),ref=reference(bytes.length);
 const cache=new ContentCache(async(source,offset,max)=>{assert.equal(max,65_536);return chunk(source,offset,bytes.subarray(offset,Math.min(offset+2,bytes.length)));});
 const result:number[]=[];let offset=0;
 for(;;){const read=await cache.read(ref,offset,()=>true);result.push(...read.bytes);if(read.next===undefined)break;offset=read.next;}
 assert.deepEqual(Buffer.from(result),bytes);
 const forged=new ContentCache(async(source,offset)=>({...chunk(source,offset,new Uint8Array([1])),content_ref:{...source,content_revision:2}}));
 await assert.rejects(forged.read(reference(1),0,()=>true),/authoritative content chunk/);
 const nonadvancing=new ContentCache(async(source,offset)=>chunk(source,offset,new Uint8Array()));
 await assert.rejects(nonadvancing.read(reference(1),0,()=>true),/authoritative content chunk/);
});
it('T20 logical view cancellation retains both active read lanes until physical promises terminate',async()=>{
 const gates:((value:ContentChunk)=>void)[]=[],ref=reference(1);let current=true,started=0;
 const cache=new ContentCache(async()=>{started++;return await new Promise(resolve=>gates.push(resolve));});
 const stale=cache.read(ref,0,()=>current).catch(error=>error),live=cache.read(ref,0,()=>true);
 current=false;await assert.rejects(cache.read(ref,0,()=>true),/capacity/);assert.equal(started,2);
 gates[0]!(chunk(ref,0,new Uint8Array([1])));assert.match(String(await stale),/view was replaced/);
 gates[1]!(chunk(ref,0,new Uint8Array([2])));assert.deepEqual((await live).bytes,new Uint8Array([2]));
});
it('T20 four MiB LRU eviction does not alter independently Applied cursor and reloads evicted ranges',async()=>{
 const ref=reference(66*65_536),bytes=new Uint8Array(65_536),chain=new ViewSubscription(root,'42');let calls=0;
 const cache=new ContentCache(async(source,offset,max)=>{calls++;assert.equal(max,65_536);return chunk(source,offset,bytes);});
 for(let i=0;i<66;i++)await cache.read(ref,i*65_536,()=>true);
 assert.equal(calls,66);assert.equal(chain.applied,'42');await cache.read(ref,0,()=>true);assert.equal(calls,67);assert.equal(chain.applied,'42');
});
it('T19 editor assembles exact split bytes and preserves upload ordering; late reads cannot repaint a replaced view',async()=>{
 const locator:EditorLocator={session_id:'destination',node_id:'node',source_session:'source',source_node:'source-node',source_surface_revision:'1'};
 const bytes=Buffer.from('🙂水'),ref=reference(bytes.length);const reads:number[]=[];
 const result=await readEditor(locator,async(block,offset):Promise<EditorPage>=>{
  reads.push(block);
  if(block===1)return {locator,block_index:block,upload:{session_id:'destination',batch_id:'batch',name: 'note.txt', token:'receipt'},next_block:2};
  if(block===2)return {locator,block_index:block,chunk:chunk(reference(1),0,new Uint8Array([65])),next_block:null};
  return {locator,block_index:block,chunk:chunk(ref,offset,bytes.subarray(offset,Math.min(offset+2,bytes.length))),next_block:1};
 },()=>true);
 assert.deepEqual(result, { content: [{type:'text',text:'🙂水'},{type:'upload',session_id:'destination',batch_id:'batch',name: 'note.txt', token:'receipt'},{type:'text',text:'A'}] });assert.ok(reads.includes(1));
 let release!:(value:EditorPage)=>void,current=true;
 const pending=readEditor(locator,()=>new Promise(resolve=>{release=resolve;}),()=>current).catch(error=>error);
 current=false;release({locator,block_index:0,chunk:chunk(reference(1),0,new Uint8Array([65]))});assert.match(String(await pending),/view was replaced/);
});

it('restores 33 available upload receipts from a committed fork', async () => {
  const locator: EditorLocator = {session_id:'destination',node_id:'node',source_session:'source',source_node:'source-node',source_surface_revision:'1'};
  const receipts = Array.from({ length: 33 }, (_, i) => ({ session_id: locator.session_id, batch_id: 'batch', name: 'note.txt', token: `receipt-${i}` }));
  const content = await readEditor(locator, async block => ({
    locator, block_index: block, upload: receipts[block], next_block: block + 1 < receipts.length ? block + 1 : null,
  }), () => true);
  assert.deepEqual(content, { content: receipts.map(receipt => ({ type: 'upload', ...receipt })) });
});

it('applies text block and byte limits only to authored input', async () => {
  const locator: EditorLocator = {session_id:'destination',node_id:'node',source_session:'source',source_node:'source-node',source_surface_revision:'1'};
  const letter = chunk(reference(1), 0, Buffer.from('A'));
  await assert.rejects(readEditor(locator, async block => ({
    locator, block_index: block, chunk: letter, next_block: block < 32 ? block + 1 : null,
  }), () => true), /exceeds the input budget/);

  const fullText = reference(786_432);
  const pageBytes = Buffer.alloc(65_536, 'a');
  const readWithTail = (tail: EditorPage['chunk']) => readEditor(locator, async (block, offset) => block === 0
    ? { locator, block_index: block, chunk: chunk(fullText, offset, pageBytes), next_block: 1 }
    : { locator, block_index: block, chunk: tail, next_block: null }, () => true);
  await assert.rejects(readWithTail(null), /neither text nor an upload receipt/);
  await assert.rejects(readWithTail(letter), /exceeds the input budget/);
});

it('T15 deferred null fields load through exact versioned byte reads rather than losing authoritative values',async()=>{
 const {materializeFields}=await import('../../protocol/app-server/field-observation.ts');
 const bytes=Buffer.from(JSON.stringify({objective:'水🙂',revision:'18446744073709551615'}));
 const reference={revision:'cut-a',byte_length:bytes.length};let calls=0;
 const value=await materializeFields<{goal:{objective:string;revision:string}},typeof reference>({revision:'cut-a',fields:[{name:'goal',value:null,reference}]},async(ref,offset)=>{
   calls++;const part=bytes.subarray(offset,offset+3),end=offset+part.length;
   return {reference:ref,offset,end_offset:end,data_base64:part.toString('base64'),next_offset:end<bytes.length?end:null};
 },()=>true);
 assert.deepEqual(value.goal,{objective:'水🙂',revision:'18446744073709551615'});assert.ok(calls>1);
});
it('T15 pending domain range materialization preserves exact receipt sequence and revision',async()=>{
 const {domainItems}=await import('../../protocol/app-server/domain-observation.ts');
 const cut=checkpoint(snapshot()).read_cut,bytes=Buffer.from(JSON.stringify({id:'message',content:[{type:'text',text:'水🙂'}]}));
 const page={cursor:'0',read_cut:cut,domain:'inbound.pending',total:'1',next_offset:null,items:[{offset:'91',identity:'message',value:{sequence:'91',revision:'7',message:null},content:[],deferred:true}]};
 const values=await domainItems(page,{current:()=>true,page:async()=>{throw new Error('No page requested');},value:async(page,item,offset)=>{
 const part=bytes.subarray(offset,offset+2),end=offset+part.length;
 return {representation:"canonical_json_v1",cut:page.read_cut,domain:page.domain,item_offset:Number(item.offset),path:[],offset,bytes_base64:part.toString('base64'),readable_end:bytes.length,next_offset:end<bytes.length?end:null};
 }});
 assert.deepEqual(values,[{sequence:'91',revision:'7',message:{id:'message',content:[{type:'text',text:'水🙂'}]}}]);
});

it('T11 T14 deferred native canonical identities render finite receipts without inventing messages or Tool IDs',async()=>{
 const {replaceFromSnapshot}=await import('../src/presentation/projection.ts');
 const {renderTranscript}=await import('../src/ui/components/transcript.ts');
 const {defaultPreferences}=await import('../src/ui/preferences.ts');
 const native=snapshot({message_descriptors:[{identity:null,locator:{type:'by_ledger_position',position:4},role:'assistant',kind:'assistant',block_count:'3',tool_call_count:'1',tool_calls:[],content:[],collections:[]}],attempt:{attempt_id:'a',phase:{type:'running'},turn:0,foreground:[{committed_result_deferred:false,occurrence:{locator:{type:'by_ledger_position',position:4},block_index:2},message_id:null,block_index:2,call_id:null,tool_id:null,name:'',assembly_complete:true,state:{type:'running',arguments:''}}]}});
 const state=replaceFromSnapshot(native,'9');
 const blocks=renderTranscript(state,defaultPreferences());
 assert.equal(state.transcript.length,0);assert.equal(state.cursor,'9');
 assert.ok(blocks.some(block=>block.kind==='text'&&block.text.includes('assistant · 3 blocks · content deferred')));
 assert.ok(blocks.some(block=>block.kind==='text'&&block.text.includes('Tool metadata deferred · running')));
 assert.equal(state.attempt?.foreground[0]?.call_id,null);
});

it('T05 T15 native tool ordinal heads remain finite despite sparse provider block identities',async()=>{
 const {replaceFromSnapshot}=await import('../src/presentation/projection.ts');
 const {attemptView,foreground}=await import('./support/fixtures.ts');
 const blocks=Array.from({length:32},(_,position)=>({
   type:'tool_call' as const,block_index:1000-position*7,call_id:'call-'+position,tool_id:'tool-'+position,name:'native Tool',arguments:''
 }));
 const slots=blocks.map(block=>({
   ...foreground(block.call_id,block.tool_id,block.name,{type:'running',arguments:''}),
   block_index:block.block_index,occurrence:{locator:{type:'by_message_id' as const,message_id:'assistant-1'},block_index:block.block_index}
 }));
 const state=replaceFromSnapshot(snapshot({attempt:attemptView({foreground:slots,in_flight:{message_id:'assistant-1',request_id:'r1',blocks}})}),'46');
 const live=state.transcript.find(row=>row.kind==='streaming');
 assert.ok(live?.kind==='streaming');
 assert.equal(live.blocks.length,32);
 assert.deepEqual(live.blocks.map(block=>block.blockIndex),Array.from({length:32},(_,position)=>1000-position*7));
 assert.equal(state.attempt?.foreground.length,32);
 assert.equal(state.cursor,'46');
});

it('T08/T19 deferred Native Tool result reads retain exact source bytes and fence late reads after detach',async()=>{
 const {harness,nextRequest}=await import('./support/app-server-harness.ts');
 const {foreground,attemptView,toolResult}=await import('./support/fixtures.ts');
 const bytes=Buffer.from('{"raw":{"number":9007199254740993},"text":"🙂水"}');
 const ref={sequence:17,path:['event','result'],encoded_bytes:bytes.length};
 const h=await harness(snapshot({attempt:attemptView({foreground:[{...foreground('call','tool','native Tool',{type:'settled',result:toolResult(),arguments:"{}"}),result_source:ref}]})}));
 const first=h.session.readJournalField(ref,0);const read=await nextRequest(h,'session/traceValueRead');
 assert.deepEqual(read.params,{session_id:h.target.session_id,node_id:h.session.nodeId??null,cut:h.session.checkpoint!.read_cut,domain:'journal.17',item_offset:0,path:ref.path,offset:0,max_bytes:65536});
 const split=bytes.length-5;
 const chunk=(offset:number,end:number)=>({representation:'canonical_json_v1' as const,cut:h.session.checkpoint!.read_cut,domain:'journal.17',item_offset:0,path:ref.path,offset,bytes_base64:bytes.subarray(offset,end).toString('base64'),next_offset:end===bytes.length?null:end,readable_end:bytes.length});
 h.transport.respond(read.id,{type:'checkpoint_value_chunk',chunk:chunk(0,split)});const part=await first;assert.deepEqual(part.bytes,bytes.subarray(0,split));assert.equal(part.next,split);
 const second=h.session.readJournalField(ref,split);const continuation=await nextRequest(h,'session/traceValueRead',1);h.transport.respond(continuation.id,{type:'checkpoint_value_chunk',chunk:chunk(split,bytes.length)});
 assert.deepEqual(Buffer.concat([part.bytes,(await second).bytes]),bytes);assert.equal(h.session.state.cursor,'0');
 const stale=h.session.readJournalField(ref,0);const rejected=assert.rejects(stale,/evidence changed/);const late=await nextRequest(h,'session/traceValueRead',2);
 const ending=h.session.detach();const detach=await nextRequest(h,'session/detach');h.transport.respond(detach.id,{type:'detached'});await ending;
 h.transport.respond(late.id,{type:'checkpoint_value_chunk',chunk:chunk(0,bytes.length)});await rejected;h.client.close();
});

it('T08 T19 canonical Tool result metadata retains exact original JSON bytes through bounded reads',async()=>{
 const {harness,nextRequest}=await import('./support/app-server-harness.ts');
 const {attemptView,foreground,toolResult}=await import('./support/fixtures.ts');
 const original=Buffer.from('{"result":{"large":9007199254740993,"text":"🙂水"},"arguments":"{ \\"raw\\": 1 }"}');
 const source:ContentRef={...reference(original.length),source:{type:'canonical_message_block',component:'block_metadata',locator:{type:'by_ledger_position',position:7},block_index:0},representation:'canonical_json_v1'};
 const initial=snapshot({attempt:attemptView({foreground:[{...foreground('call','tool','native Tool',{type:'settled',result:toolResult(),arguments:"{}"}),result_metadata_ref:source,committed_result_deferred:true}]})});
 const h=await harness(initial);
 const cut=checkpoint(initial,'1');
 cut.content=[{path:['attempt','foreground','0','state','result'],source_path:['result'],content_ref:source,deferred:true}];
 h.transport.emit(h.target,cut);
 assert.deepEqual(h.session.deferredContent.map(binding=>binding.content_ref),[source]);
 const {renderTranscript}=await import('../src/ui/components/transcript.ts');
 const {defaultPreferences}=await import('../src/ui/preferences.ts');
 assert.ok(renderTranscript(h.session.state,defaultPreferences()).some(block=>block.kind==='text'&&block.text.includes('Tool result metadata deferred')));
 const cache=new ContentCache((ref,offset)=>h.session.readContent(ref,offset));
 const reading=cache.read(source,0,()=>true);
 const request=await nextRequest(h,'session/traceContentRead');
 assert.deepEqual(request.params,{session_id:h.target.session_id,node_id:h.session.nodeId??null,cut:h.session.checkpoint!.read_cut,content_ref:source,offset:0,max_bytes:65536});
 h.transport.respond(request.id,{type:'content_chunk',chunk:chunk(source,0,original)});
 const result=await reading;
 assert.deepEqual(Buffer.from(result.bytes),original);
 assert.equal(result.next,undefined);
 assert.equal(h.session.state.cursor,'1','content cache loading does not advance Applied');
 h.client.close();
});

it('T08 T19 terminal failure and finish reason expose their exact indexed public bytes without changing Applied', async () => {
  const {harness,nextRequest}=await import('./support/app-server-harness.ts');
  const {attemptView}=await import('./support/fixtures.ts');
  const bytes=Buffer.from('{"message":"🙂水","retry_after_ms":"9007199254740993"}');
  for (const failed of [true,false]) {
    const reference={sequence:23,path:[failed?'normalized_failure':'finish_reason'],encoded_bytes:bytes.length};
    const outcome=failed
      ? {type:'failed' as const,error:{type:'model' as const,kind:'provider_error' as const,message:'deferred',retry_after_ms:null},error_deferred:true,error_source:reference}
      : {type:'completed' as const,finish_reason:{type:'other' as const,reason:'deferred'},finish_reason_deferred:true,finish_reason_source:reference};
    const h=await harness(snapshot({attempt:attemptView({phase:{type:'settled',outcome}})}));
    assert.equal(h.session.deferredJournalFields[0]?.label,failed?'Attempt failure':'Finish reason');
    const reading=h.session.readJournalField(reference,0);
    const request=await nextRequest(h,'session/traceValueRead');
    assert.deepEqual(request.params,{session_id:h.target.session_id,node_id:h.session.nodeId??null,cut:h.session.checkpoint!.read_cut,domain:'journal.23',item_offset:0,path:reference.path,offset:0,max_bytes:65536});
    h.transport.respond(request.id,{type:'checkpoint_value_chunk',chunk:{representation:'canonical_json_v1',cut:h.session.checkpoint!.read_cut,domain:'journal.23',item_offset:0,path:reference.path,offset:0,bytes_base64:bytes.toString('base64'),next_offset:null,readable_end:bytes.length}});
    assert.deepEqual((await reading).bytes,bytes);
    assert.equal(h.session.state.cursor,'0');
    h.client.close();
  }
});

it('a deferred native turn clock reads its original attempt identity without inventing an Attempt or moving Applied',async()=>{
 const {harness,nextRequest}=await import('./support/app-server-harness.ts');
 const bytes=Buffer.from('"'+'original\\u0061-attempt'.repeat(40)+'"'),reference={sequence:7,path:['attempt_id'],encoded_bytes:bytes.length};
 const statistics={turns:'1',steps:'1',completed_responses:'0',model_requests:'1',requests_with_usage:'0',
   latest_turn:{attempt_id:null,attempt_id_deferred:true,attempt_id_source:reference,started_at:'2026-10-14T00:00:00Z'}};
 const h=await harness(snapshot({transcript:{entries:[],statistics}}));
 assert.equal(h.session.deferredJournalFields[0]?.label,'Turn attempt identity');
 assert.equal(h.session.state.attempt,undefined);
 const reading=h.session.readJournalField(reference,0),request=await nextRequest(h,'session/traceValueRead');
 assert.deepEqual(request.params,{session_id:h.target.session_id,node_id:h.session.nodeId??null,cut:h.session.checkpoint!.read_cut,domain:'journal.7',item_offset:0,path:reference.path,offset:0,max_bytes:65536});
 h.transport.respond(request.id,{type:'checkpoint_value_chunk',chunk:{representation:'canonical_json_v1',cut:h.session.checkpoint!.read_cut,domain:'journal.7',item_offset:0,path:reference.path,offset:0,bytes_base64:bytes.toString('base64'),next_offset:null,readable_end:bytes.length}});
 assert.deepEqual((await reading).bytes,bytes);
 assert.equal(h.session.state.cursor,'0');
 assert.equal(h.session.state.statistics?.latest_turn?.attempt_id,null);
 h.client.close();
});

it('native completed process retains its final metadata source while canonical content alone exposes no terminal identity',async()=>{
 const {deferredContent,replaceFromSnapshot}=await import('../src/presentation/projection.ts');
 const base=snapshot(),reference:ContentRef={conversation_id:base.conversation_id,source:{type:'canonical_message_block',component:'message_metadata',block_index:0,locator:{type:'by_ledger_position',position:17}},representation:'canonical_json_v1',content_revision:1,readable_end:900};
 const process={attempt_id_source:null,conversation_id:base.conversation_id,attempt_id:'a',outcome:'completed' as const,control_cursor:'1',message_count:2,tool_call_count:0,
   final_message_id:null,final_message_locator:{type:'by_ledger_position' as const,position:17},final_message_id_deferred:true,final_message_id_source:reference};
 const entry={cursor:'1',turn_process:process,item:{type:'message' as const,message:{role:'assistant' as const,id:'member',content:[{type:'text' as const,text:'native member'}]}}};
 const completed=replaceFromSnapshot({...base,transcript:{entries:[entry]}},'0');
 assert.deepEqual(deferredContent(completed).map(binding=>binding.content_ref),[reference]);
 assert.equal(completed.transcript[0]?.kind,'committed');
 assert.equal(completed.cursor,'0');
 const running=replaceFromSnapshot({...base,transcript:{entries:[{...entry,turn_process:{...process,outcome:'running'}}]}},'0');
 assert.deepEqual(deferredContent(running),[]);
 assert.equal(running.attempt,undefined);
});

it('T11 keeps deferred canonical Context metadata out of human chat rows', async () => {
 const {replaceFromSnapshot}=await import('../src/presentation/projection.ts');
 const {renderTranscript}=await import('../src/ui/components/transcript.ts');
 const {defaultPreferences}=await import('../src/ui/preferences.ts');
 const descriptor={identity:null,locator:{type:'by_ledger_position' as const,position:17},role:'user',kind:'context/agent_status',block_count:'1',tool_call_count:'0',tool_calls:[],content:[],collections:[]};
 const state=replaceFromSnapshot(snapshot({message_descriptors:[descriptor]}),'0');
 assert.ok(!renderTranscript(state,defaultPreferences()).some(block=>block.key===`canonical:${JSON.stringify(descriptor.locator)}`));
 assert.deepEqual(state.messageDescriptors,[descriptor]);
});

it('T11 T14 deferred Tool Message IDs never alias distinct native occurrences',()=>{
 const first={message_id:null,call_id:null,tool_id:null,occurrence:{locator:{type:'by_ledger_position' as const,position:7},block_index:0}};
 const other={...first,occurrence:{...first.occurrence,locator:{type:'by_ledger_position' as const,position:8}}};
 assert.equal(sameToolOccurrence(first,other),false);
 assert.equal(sameToolOccurrence(first,{...first,occurrence:{...first.occurrence,block_index:1}}),false);
 assert.equal(sameToolOccurrence(first,{...first,occurrence:{block_index:0,locator:{position:7,type:'by_ledger_position' as const}}}),true);
});

it('T14 T18 Child view retains exact activation before the version advances',()=>{
 const state=snapshot(),baseline=checkpoint(state,'4'); baseline.read_cut.activation_id='actual-a';
 const identity={agent_id:'child',conversation_id:state.conversation_id,activation_id:'actual-a'};
 for(const activation of [null,'obsolete-a']) {
  const child=new ChildObservation(identity.agent_id,identity.conversation_id,identity.activation_id);
  child.apply({type:'checkpoint',...identity,source:'live',cursor:{...identity,cursor:'4'},checkpoint:baseline});
  assert.throws(()=>child.apply({type:'checkpoint',...identity,source:'live',cursor:{...identity,cursor:'5'},checkpoint:{...baseline,cursor:'5',read_cut:{...baseline.read_cut,activation_id:activation}}}),/identity/);
  assert.equal(child.appliedCursor?.cursor,'4');assert.equal(child.checkpoint?.read_cut.activation_id,'actual-a');
  assert.equal(child.phase,'liveFollowing');
 }
 const child=new ChildObservation(identity.agent_id,identity.conversation_id,identity.activation_id);
 child.apply({type:'checkpoint',...identity,source:'live',cursor:{...identity,cursor:'4'},checkpoint:baseline});
 child.apply({type:'checkpoint',...identity,source:'live',cursor:{...identity,cursor:'5'},checkpoint:{...baseline,cursor:'5'}});
 assert.equal(child.appliedCursor?.cursor,'5');assert.equal(child.checkpoint?.read_cut.activation_id,'actual-a');
});

it('T14 a replacement view keeps a settled Tool distinct from a new use of its provider ID',async()=>{
 const {replaceFromSnapshot}=await import('../src/presentation/projection.ts');
 const make=(position:number,message:string)=>({committed_result_deferred:false,occurrence:{locator:{type:'by_ledger_position' as const,position},block_index:0},message_id:message,block_index:0,call_id:'reused-provider-id',tool_id:'tool',name:'native Tool',assembly_complete:true,state:{type:'assembled' as const,arguments:'{"original":true}'}});
 const result={status:{type:'success' as const},duration_ms:'1',content:[]};
 const first=make(7,'old'), current=make(8,'current');
 const previous=replaceFromSnapshot(snapshot({attempt:{attempt_id:'old',phase:{type:'running'},turn:0,foreground:[first]}}),'2');
 const old={...first,committed_result:result,state:{type:'settled' as const,arguments:first.state.arguments,result}};
 const native=snapshot({attempt:{attempt_id:'current-attempt',phase:{type:'running'},turn:0,foreground:[current]},
   message_descriptors:[old,current].map(tool=>({identity:tool.message_id,locator:tool.occurrence.locator,role:'assistant',kind:'assistant',block_count:'1',tool_call_count:'1',tool_calls:[tool],content:[],collections:[]})),
   transcript:{entries:[old,current].map((tool,index)=>({cursor:String(index+1),tool_calls:[tool],item:{type:'message' as const,message:{role:'assistant' as const,id:tool.message_id,content:[{type:'tool_call' as const,id:tool.call_id,tool_id:tool.tool_id,name:tool.name,arguments: {original:true}}]}}}))},
 });
 const state=replaceFromSnapshot(native,'87',previous);
 const descriptor=state.messageDescriptors?.[0]?.tool_calls[0];
 assert.equal(descriptor?.state.type,'settled');
 assert.deepEqual(descriptor?.committed_result,result);
 assert.equal(state.messageDescriptors?.[1]?.tool_calls[0]?.state.type,'assembled');
 assert.equal(state.attempt?.foreground[0]?.state.type,'assembled');
 assert.equal(state.attempt?.foreground[0]?.committed_result,undefined);
 assert.equal(previous.attempt?.foreground[0]?.state.type,'assembled');
});

it('T20 oversized encoded ranges are rejected before invoking a decoder',async()=>{
 const {domainItems}=await import('../../protocol/app-server/domain-observation.ts');
 const {materializeFields}=await import('../../protocol/app-server/field-observation.ts');
 const {materializeSettings}=await import('../../protocol/app-server/settings-observation.ts');
 const cut=checkpoint(snapshot()).read_cut,encoded='AAAA'.repeat(22_000);
 const original=globalThis.atob;let calls=0;
 globalThis.atob=()=>{calls++;throw new Error('Decoder must not run');};
 try{
  const cache=new ContentCache(async(source,offset)=>({...chunk(source,offset,new Uint8Array([1])),data_base64:encoded}));
  await assert.rejects(cache.read(reference(1),0,()=>true),/decoded-byte bound/);
  const page={cursor:'0',read_cut:cut,domain:'model',total:'1',items:[{offset:'0',identity:'model:0',value:null,content:[],deferred:true}],next_offset:null};
  await assert.rejects(domainItems(page,{current:()=>true,page:async()=>page,value:async()=>({representation:'canonical_json_v1',cut,domain:'model',item_offset:0,path:[],offset:0,readable_end:1,bytes_base64:encoded,next_offset:null})}),/Encoded native range/);
  const ref={revision:'1',byte_length:1};
  await assert.rejects(materializeFields({revision:'1',fields:[{name:'field',reference:ref}]},async()=>({reference:ref,offset:0,end_offset:1,data_base64:encoded,next_offset:null}),()=>true),/Encoded native range/);
  await assert.rejects(materializeSettings({revision:'1',cwd:'/workspace',reference:ref},async(reference)=>({reference,offset:0,end_offset:1,data_base64:encoded,next_offset:null}),()=>true),/Encoded native range/);
  assert.equal(calls,0);
 }finally{globalThis.atob=original;}
});

it('T14 deferred native descriptor process keeps exact completion metadata without creating a transcript body',async()=>{
 const {deferredContent,replaceFromSnapshot}=await import('../src/presentation/projection.ts');
 const {renderTranscript}=await import('../src/ui/components/transcript.ts');
 const {defaultPreferences}=await import('../src/ui/preferences.ts');
 const base=snapshot(),locator={type:'by_ledger_position' as const,position:17};
 const reference:ContentRef={conversation_id:base.conversation_id,source:{type:'canonical_message_block',component:'message_metadata',block_index:0,locator},representation:'canonical_json_v1',content_revision:1,readable_end:900};
 const owner={attempt_id_source:null,conversation_id:base.conversation_id,attempt_id:'original-attempt',outcome:'completed' as const,control_cursor:'22',message_count:2,tool_call_count:0,
   final_message_id:null,final_message_locator:locator,final_message_id_deferred:true,final_message_id_source:reference};
 const descriptor={identity:null,locator,role:'assistant',kind:'message',block_count:'1',tool_call_count:'0',tool_calls:[],turn_process:owner,completed_response:null,content:[],collections:[]};
 const page={entries:[],deferred_entries:[{offset:'21',identity:'native-ledger:17',value:descriptor,content:[],deferred:true}]};
 const original=JSON.stringify(page);
 const state=replaceFromSnapshot({...base,message_descriptors:[],transcript:page},'0');
 assert.equal(state.transcript.length,0);assert.equal(state.attempt,undefined);assert.equal(state.cursor,'0');
 assert.deepEqual(deferredContent(state).map(binding=>binding.content_ref),[reference]);
 assert.ok(renderTranscript(state,defaultPreferences()).some(block=>block.kind==='text'&&block.text.includes('Turn completed · 2 messages · 0 tools')));
 const incomplete=replaceFromSnapshot({...base,message_descriptors:[],transcript:{...page,deferred_entries:[{...page.deferred_entries[0]!,value:{...descriptor,turn_process:{...owner,outcome:'incomplete_at_cut'}}}]}},'0');
 assert.deepEqual(deferredContent(incomplete),[]);
 assert.ok(renderTranscript(incomplete,defaultPreferences()).some(block=>block.kind==='text'&&block.text.includes('Turn incomplete_at_cut')));
 assert.equal(JSON.stringify(page),original);
});

it('T14 deferred process and response owners share only exact selected native identity, not null or transcript position',async()=>{
 const {attemptOwnerKey}=await import('../../protocol/app-server/attempt-identity.ts');
 const {deferredAttemptIdentities}=await import('../src/presentation/message-descriptors.ts');
 const {replaceFromSnapshot}=await import('../src/presentation/projection.ts');
 const base=snapshot(),source={type:'inherited' as const,kind:'turn' as const,ordinal:0,domain:'transcript.turns.0.identity',encoded_bytes:9000};
 const owner={conversation_id:'original-owner',attempt_id:null,attempt_id_source:source,outcome:'incomplete_at_cut' as const,control_cursor:'1',message_count:2,tool_call_count:0,
   final_message_id:null,final_message_locator:null,final_message_id_deferred:false,final_message_id_source:null};
 const rows=['1','2'].map(cursor=>({cursor,turn_process:owner,item:{type:'message' as const,message:{role:'assistant' as const,id:`member-${cursor}`,content:[]}}}));
 const state=replaceFromSnapshot({...base,transcript:{entries:rows}},'0');
 assert.deepEqual(deferredAttemptIdentities(state),[{owner:attemptOwnerKey(owner),source}]);
 const other={...owner,attempt_id_source:{...source,kind:'response' as const,domain:'transcript.responses.0.identity'}};
 assert.notEqual(attemptOwnerKey(other),attemptOwnerKey(owner));
 assert.throws(()=>attemptOwnerKey({...owner,attempt_id_source:null}),/Native attempt owner identity is unavailable/);
 assert.equal(state.attempt,undefined);assert.equal(state.cursor,'0');
});

it('T08/T14 selected inherited owner identity reads original bytes at its captured cut and fences detach',async()=>{
 const {harness,nextRequest}=await import('./support/app-server-harness.ts');
 const bytes=Buffer.from('"'+'original\\u0061-owner'.repeat(40)+'"');
 const source={type:'inherited' as const,kind:'turn' as const,ordinal:0,domain:'transcript.turns.0.identity',encoded_bytes:bytes.length};
 const owner={conversation_id:'conv_01900000-0000-7000-8000-000000000003',attempt_id:null,attempt_id_source:source,outcome:'incomplete_at_cut' as const,control_cursor:'1',message_count:1,tool_call_count:0,
   final_message_id:null,final_message_locator:null,final_message_id_deferred:false,final_message_id_source:null};
 const initial=snapshot({transcript:{entries:[{cursor:'1',turn_process:owner,item:{type:'message',message:{role:'assistant',id:'native-member',content:[]}}}]}});
 const h=await harness(initial),cut=h.session.checkpoint!.read_cut,split=5;
 const chunk=(offset:number,end:number)=>({cut,domain:source.domain,item_offset:0,path:['attempt_id'],representation:'canonical_json_v1' as const,offset,bytes_base64:bytes.subarray(offset,end).toString('base64'),next_offset:end<bytes.length?end:null,readable_end:bytes.length});
 const first=h.session.readAttemptIdentity(source,0),request=await nextRequest(h,'session/traceValueRead');
 assert.deepEqual(request.params,{session_id:h.target.session_id,node_id:h.session.nodeId??null,cut,domain:source.domain,item_offset:0,path:['attempt_id'],offset:0,max_bytes:65536});
 h.transport.respond(request.id,{type:'checkpoint_value_chunk',chunk:chunk(0,split)});const start=await first;
 h.transport.emit(h.target,checkpoint(initial,'1'));
 const continuation=h.session.readAttemptIdentity(source,split,start.cut),next=await nextRequest(h,'session/traceValueRead',1);
 assert.equal(next.method,'session/traceValueRead');assert.ok('cut' in next.params);
 assert.deepEqual(next.params.cut,cut);h.transport.respond(next.id,{type:'checkpoint_value_chunk',chunk:chunk(split,bytes.length)});
 assert.deepEqual(Buffer.concat([start.bytes,(await continuation).bytes]),bytes);
 assert.equal(h.session.state.cursor,'1');assert.equal(h.session.state.attempt,undefined);
 const stale=h.session.readAttemptIdentity(source,0),rejected=assert.rejects(stale,/Native owner identity evidence changed/),late=await nextRequest(h,'session/traceValueRead',2);
 const ending=h.session.detach(),detach=await nextRequest(h,'session/detach');h.transport.respond(detach.id,{type:'detached'});await ending;
 h.transport.respond(late.id,{type:'checkpoint_value_chunk',chunk:chunk(0,bytes.length)});await rejected;h.client.close();
});

it('T14 T17 Child view must match its reported version before installation',()=>{
 const state=snapshot(),baseline=checkpoint(state,'4');baseline.read_cut.activation_id='actual-a';
 const identity={agent_id:'child',conversation_id:state.conversation_id,activation_id:'actual-a'};
 const child=new ChildObservation(identity.agent_id,identity.conversation_id,identity.activation_id);
 child.apply({type:'checkpoint',...identity,source:'live',cursor:{...identity,cursor:'4'},checkpoint:baseline});
 const before=child.snapshot;
 assert.throws(()=>child.apply({type:'checkpoint',...identity,source:'live',cursor:{...identity,cursor:'5'},checkpoint:baseline}),/cursor mismatch/);
 assert.equal(child.snapshot,before);assert.equal(child.snapshot?.shutting_down,false);assert.equal(child.checkpoint,baseline);assert.equal(child.appliedCursor?.cursor,'4');assert.equal(child.phase,'liveFollowing');
 const repaired=checkpoint(state,'5');repaired.read_cut.activation_id=identity.activation_id;
 child.apply({type:'checkpoint',...identity,source:'live',cursor:{...identity,cursor:'5'},checkpoint:repaired});
 child.apply({type:'checkpoint',...identity,source:'live',cursor:{...identity,cursor:'7'},checkpoint:{...repaired,cursor:'7'}});
 child.apply({type:'unchanged',cursor:{...identity,cursor:'7'}});
 child.apply({type:'checkpoint',...identity,source:'live',cursor:{...identity,cursor:'5'},checkpoint:repaired});
 assert.equal(child.appliedCursor?.cursor,'7');assert.equal(child.checkpoint?.cursor,'7');
});

it('typed unavailable fences only the exact registration without consuming its next cursor',()=>{
 const original = new ViewSubscription(root,'7');
 original.accept(subscribed('7','original'));
 assert.equal(original.follows('foreign'),false);
 original.markUnavailable();
 original.deliver('original',checkpoint(snapshot(),'8'),()=>assert.fail());
 assert.equal(original.applied,'7');
 const recovered = new ViewSubscription(root,original.applied);
 recovered.accept(subscribed('7','recovered'));
 recovered.deliver('original',checkpoint(snapshot(),'18'),()=>assert.fail());
 recovered.deliver('recovered',checkpoint(snapshot(),'8'),()=>{});
 assert.equal(recovered.applied,'8');
});

function signal<T = void>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((yes, no) => { resolve = yes; reject = no; });
  return {promise, resolve, reject};
}

it('coalesces live text by stream and reads each byte once, even across UTF-8 boundaries', async () => {
  const text = 'a'.repeat(8191) + '🌊' + 'b'.repeat(2000);
  const bytes = new TextEncoder().encode(text);
  const offsets: number[] = [];
  const release = signal<void>();
  const done = signal<string>();
  const live = new LiveText(async (ref, offset) => {
    offsets.push(offset);
    await release.promise;
    return chunk(ref, offset, bytes.subarray(offset, Math.min(ref.readable_end, offset + 8192)));
  });
  for (let i = 8193; i <= text.length; i++) {
    live.follow({
      ref: streamRef('c', 'attempt', 'm', 0, text.slice(0, i)),
      current: () => true, failed: done.reject,
      publish: (ref, value) => { if (ref.readable_end === bytes.length) done.resolve(value); },
    });
  }
  assert.deepEqual(offsets, [0]);
  release.resolve();
  assert.equal(await done.promise, text);
  assert.deepEqual(offsets, [0, 8192, 8195]);
});

it('retry, truncation and regrowth reject an outstanding read of the previous stream', async () => {
  for (const [attempt, text] of [['retry', 'new'], ['a', 'new'], ['a', 'restored']] as const) {
    const release = signal<void>();
    const done = signal<string>();
    const seen: string[] = [];
    const obsolete = streamRef('c', 'a', 'm', 0, 'obsolete');
    const live = new LiveText(async (ref, offset) => {
      await release.promise;
      return chunk(ref, offset, new TextEncoder().encode(ref === obsolete ? 'obsolete' : text));
    });
    for (const ref of [obsolete, streamRef('c', attempt, 'm', 0, 'n'), streamRef('c', attempt, 'm', 0, text)]) {
      live.follow({ref, current: () => true, failed: done.reject, publish: (_, value) => {
        seen.push(value);
        done.resolve(value);
      }});
    }
    release.resolve();
    assert.equal(await done.promise, text);
    assert.deepEqual(seen, [text]);
  }
});

it('all content readers share four physical reads and at most 64 retained ranges', async () => {
  let started = 0;
  const gate = signal<void>();
  const caches = Array.from({length: 65}, () => new ContentCache(async ref => {
    started++;
    await gate.promise;
    return chunk(ref, 0, new Uint8Array([1]));
  }));
  const read = (cache: ContentCache) => cache.read(reference(1), 0, () => true);
  const batch = caches.slice(0, 36).map(read);
  assert.equal(started, 4);
  await assert.rejects(read(caches[36]!), /capacity/);
  gate.resolve();
  await Promise.all(batch);
  for (const cache of caches.slice(36)) await read(cache);
  assert.equal(started, 65);
  await read(caches[64]!);
  assert.equal(started, 65);
  await read(caches[0]!);
  assert.equal(started, 66);
});
