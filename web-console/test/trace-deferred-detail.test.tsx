import {traceRefreshed} from './fixture';
import {act,cleanup,fireEvent,render,screen,waitFor} from '@testing-library/react';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import type {CheckpointPage,CheckpointReadCut,MethodResult,Request} from '../../protocol/app-server/v108';
import {Server,checkpoint,snapshot} from './fixture';
import {nativeTraceFixture} from './native-trace-fixture';
import {traceRecord,requestDetail} from './trace-fixture';
import {AgentTraceReader} from '../src/client/agent-trace';
import {Trajectory} from '../src/app/trajectory/Trajectory';
import type {TraceDetailEntry} from '../src/client/trace';
const servers:Server[]=[];
beforeEach(()=>{vi.spyOn(HTMLElement.prototype,'offsetHeight','get').mockReturnValue(360);vi.spyOn(HTMLElement.prototype,'offsetWidth','get').mockReturnValue(800);});
afterEach(()=>{cleanup();servers.splice(0).forEach(server=>server.client.disconnect());vi.restoreAllMocks();});
const record=()=>{const row=traceRecord(4);row.request!.model='console-model';return row;};
const descriptor=(cut:CheckpointReadCut):CheckpointPage=>({cursor:cut.revision,domain:'trace.records.4.detail',read_cut:cut,total:'1',next_offset:null,collections:[],items:[{offset:'0',identity:'trace:4',key:null,value:{id:'trace:4',kind:'request',request:{contributions:[{producer:{Native:'agent_status'}}]},truncated:true},deferred:true,content:[]}]});
function fieldPage(request:Request,total='0'):MethodResult {
 if(request.method!=='conversation/checkpointPage'&&request.method!=='session/tracePage')throw Error('page method');
 return {type:'checkpoint_page',page:{cursor:request.params.cut.revision,domain:request.params.domain,read_cut:request.params.cut,total,next_offset:null,collections:[],items:total==='0'?[]:[{offset:'0',identity:'options.0',key:null,value:null,deferred:true,content:[]}]}};
}
function valueReply(request:Request,text='"console-model"'):MethodResult {
 if(request.method!=='conversation/checkpointValueRead'&&request.method!=='session/traceValueRead')throw Error('value method');
 const p=request.params,bytes=new TextEncoder().encode(text),end=Math.min(bytes.length,p.offset+p.max_bytes),part=bytes.slice(p.offset,end);
 return {type:'checkpoint_value_chunk',chunk:{cut:p.cut,domain:p.domain,item_offset:p.item_offset,path:p.path,offset:p.offset,readable_end:bytes.length,next_offset:end<bytes.length?end:null,representation:'canonical_json_v1',bytes_base64:btoa(String.fromCharCode(...part))}};
}
async function root(){
 const server=new Server();servers.push(server);server.snapshots.set('A',{...snapshot(),trace:{records:[record()],next_cursor:null}});
 const cut={...checkpoint(snapshot()).read_cut,revision:'9',through:'7'};
 server.handlers.set('session/traceHistoryDetail',()=>({type:'session_trace_history_detail',conversation_id:cut.conversation_id,page:descriptor(cut)}));
 const original=requestDetail(4);original.request!.model='console-model';const native=nativeTraceFixture(record(),original,cut);
 server.handlers.set('session/tracePage',request=>{if(request.method!=='session/tracePage')throw Error('page');return {type:'checkpoint_page',page:native.original.page(request.params.cut,request.params.domain,request.params.offset,()=>true)};});
 server.handlers.set('session/traceValueRead',request=>{if(request.method!=='session/traceValueRead')throw Error('value');return {type:'checkpoint_value_chunk',chunk:native.original.value(request.params.cut,request.params,request.params.offset,()=>true)};});
 await server.attached('A');await server.client.loadTraceDetail('A','trace:4');server.client.selectTrace('A','trace:4');
 return {server,cut};
}
function show(server:Server){const load=vi.fn();render(<Trajectory cache={server.client.getSnapshot().views.A.trace!} loadEarlier={()=>{}} onSelect={()=>{}} onLoadDetail={load}/>);fireEvent.click(screen.getByRole('tab',{name:'Options'}));return load;}
it('retains a positive deferred header and reads selected Options at its own returned cut',async()=>{
 const {server,cut}=await root(),entry=server.client.getSnapshot().views.A.trace!.details['trace:4'];
 expect(entry.page).toEqual(descriptor(cut));expect(entry.detail).toBeUndefined();expect(entry.error).toBeUndefined();
 const load=show(server);expect(screen.queryByRole('alert')).toBeNull();expect(load).not.toHaveBeenCalled();
 await screen.findByText('"console-model"');expect(screen.queryByRole('combobox')).toBeNull();
 await waitFor(()=>expect(server.requests.filter(row=>row.request.method==='session/traceValueRead')).toHaveLength(5+Math.max(1,requestDetail(4).request!.options.length)));
 const reads=server.requests.filter(row=>row.request.method==='session/traceValueRead');
 expect(reads.every(row=>'cut' in row.request.params&&JSON.stringify(row.request.params.cut)===JSON.stringify(cut))).toBe(true);
 expect(reads[0].request.params).toMatchObject({cut,domain:'trace.records.4.detail.request.model',item_offset:0,path:[],offset:0,max_bytes:65536});
 await server.client.loadTraceDetail('A','trace:4');expect(server.requests.filter(row=>row.request.method==='session/traceHistoryDetail')).toHaveLength(1);
});
it('automatically assembles original Options with exact numbers and no field selector',async()=>{
 const {server}=await root(),prefix='{"text":"',value=prefix+'x'.repeat(65535-prefix.length)+'🙂","opaque":18446744073709551615}';
 const previous=server.handlers.get('session/traceValueRead')!;
 server.handlers.set('session/traceValueRead',request=>request.method==='session/traceValueRead'&&request.params.domain.endsWith('.options')?valueReply(request,JSON.stringify({name:'native-option',value:{value:null,truncated:false}}).replace('null',value)):previous(request));
 show(server);await screen.findByText('native-option:');await screen.findByText('18446744073709551615');
 expect(document.body.textContent).not.toContain('18446744073709552000');expect(screen.queryByRole('combobox')).toBeNull();expect(screen.queryByRole('button',{name:/Read original|Read next chunk/})).toBeNull();
});
it.each(['root','child','historical'] as const)('%s keeps its own page cut and suppresses replies after its owner is replaced',async kind=>{
 let server:Server,entry:TraceDetailEntry,retire:()=>Promise<void>,cut:CheckpointReadCut;
 if(kind==='root'){
  ({server,cut}=await root());entry=server.client.getSnapshot().views.A.trace!.details['trace:4'];retire=()=>server.client.release('A');
 }else if(kind==='child'){
  server=new Server();servers.push(server);await server.attached('A');
  cut={...checkpoint(snapshot('child')).read_cut,activation_id:'activation-child',revision:'12',through:'8'};
  server.handlers.set('agent/trace',(request)=>({refreshed:traceRefreshed(request),type:'trace',page:{read_cut:cut,records:[record()],next_cursor:null}}));
  server.handlers.set('agent/traceDetail',()=>({type:'domain_page',page:descriptor(cut)}));
  const child=new AgentTraceReader(server.client,'A',server.client.getSnapshot().views.A.attachmentObservation!,{agent_id:'agent-child',activation_id:'activation-child',child_conversation_id:cut.conversation_id,state:'active'});
  await child.refresh();await child.detail('trace:4');entry=child.snapshot().details['trace:4'];retire=async()=>child.retire();
 }else{
  server=new Server();servers.push(server);await server.connect();server.held.add('thread/resume');
  cut={...checkpoint(snapshot()).read_cut,revision:'0',through:'7'};
  server.handlers.set('session/traceHistory',()=>({type:'session_trace_history',conversation_id:cut.conversation_id,page:{read_cut:cut,records:[record()],next_cursor:null}}));
  server.handlers.set('session/traceHistoryDetail',()=>({type:'session_trace_history_detail',conversation_id:cut.conversation_id,page:descriptor(cut)}));
  const opening=server.client.attach('A'),request=await server.waitFor('thread/resume',1);
  await server.client.loadInitialTrace('A');await waitFor(()=>expect(server.client.getSnapshot().views.A.tracePreview?.cache.page.records).toHaveLength(1));
  await server.client.loadTraceDetail('A','trace:4');entry=server.client.getSnapshot().views.A.tracePreview!.cache.details['trace:4'];retire=async()=>{server.reply(request);await opening;};
 }
 expect(entry.error).toBeUndefined();expect(entry.page).toEqual(descriptor(cut));expect(entry.reader).toBeTruthy();
 const method=kind==='child'?'conversation/checkpointValueRead':'session/traceValueRead';server.held.add(method);
 const field={domain:'trace.records.4.detail.request.model',item_offset:0,path:[]};
 const pending=entry.reader!.value(cut,field,0,()=>true),rejected=expect(pending).rejects.toThrow();const request=await server.waitFor(method,1);
 expect(request.params).toMatchObject({cut,...field,offset:0,max_bytes:65536});if(kind==='child')expect(request.params).toMatchObject({agent_id:'agent-child'});
 await act(retire);server.socket.success(request,valueReply(request));await rejected;
 await expect(entry.reader!.value(cut,field,0,()=>true)).rejects.toThrow('replaced');expect(server.requests.filter(row=>row.request.method===method)).toHaveLength(1);
});
it('Diff selects the exact native predecessor prompt at the current retained detail cut',async()=>{
 const {server,cut}=await root(),earlier=traceRecord(2),current=record();earlier.request!.request_id='original-prior';current.request!.predecessor={availability:'available',request_id:'original-prior',request_id_source:null};current.request!.system_prompt.state='changed';
 const cache=server.client.getSnapshot().views.A.trace!;cache.page.records=[earlier,current];cache.selection=current;
 const oldDetail=requestDetail(2),newDetail=requestDetail(4);oldDetail.request!.effective_system_prompt.text='ORIGINAL_PRIOR_PROMPT';newDetail.request!.effective_system_prompt.text='CURRENT_PROMPT';
 const oldSource=nativeTraceFixture(earlier,oldDetail,cut),newSource=nativeTraceFixture(current,newDetail,cut);
 server.handlers.set('session/tracePage',request=>{if(request.method!=='session/tracePage')throw Error('page');const source=request.params.domain.startsWith('trace.records.2.')?oldSource:newSource;return {type:'checkpoint_page',page:source.original.page(cut,request.params.domain,request.params.offset,()=>true)};});
 server.handlers.set('session/traceValueRead',request=>{if(request.method!=='session/traceValueRead')throw Error('value');const source=request.params.domain.startsWith('trace.records.2.')?oldSource:newSource;return {type:'checkpoint_value_chunk',chunk:source.original.value(cut,request.params,request.params.offset,()=>true)};});
 render(<Trajectory cache={cache} loadEarlier={()=>{}} onSelect={()=>{}} onLoadDetail={()=>{}}/>);
 fireEvent.click(document.querySelector('[data-display-type="SystemPromptCell"][data-owner="trace:4"]')!);fireEvent.click(screen.getByRole('tab',{name:'Diff'}));
 await screen.findByText('-ORIGINAL_PRIOR_PROMPT');await screen.findByText('+CURRENT_PROMPT');
 const read=server.requests.find(row=>row.request.method==='session/traceValueRead'&&row.request.params.domain.startsWith('trace.records.2.'))!.request;
 expect(read.params).toMatchObject({cut,domain:'trace.records.2.detail.request.effective_system_prompt',item_offset:0,path:[],offset:0,max_bytes:65536});
 expect(server.requests.filter(row=>row.request.method==='session/traceHistoryDetail')).toHaveLength(1);
});
it('Diff resolves a predecessor outside the loaded window through native immutable Trace pages',async()=>{
 const {server,cut}=await root(),cache=server.client.getSnapshot().views.A.trace!,row=cache.page.records[0];row.request!.system_prompt.state='changed';cache.selection=row;cache.page.next_cursor='trace:4';const earlier=vi.fn();
 const previous=traceRecord(2);previous.request!.request_id='previous-request';
 const priorDetail=requestDetail(2);priorDetail.request!.effective_system_prompt.text='OUTSIDE_WINDOW_PRIOR';
 const prior=nativeTraceFixture(previous,priorDetail,cut),pageHandler=server.handlers.get('session/tracePage')!,valueHandler=server.handlers.get('session/traceValueRead')!;
 const previousPromptDomain='trace.records.4.detail.request.previous_system_prompt';
 const nativePromptDomain='trace.records.2.detail.request.effective_system_prompt';
 server.handlers.set('session/tracePage',request=>{
  if(request.method!=='session/tracePage')throw Error('page');
  const p=request.params;
  if(p.domain===previousPromptDomain)return {type:'checkpoint_page',page:{...prior.original.page(p.cut,nativePromptDomain,p.offset,()=>true),domain:p.domain}};
  return pageHandler(request);
 });
 server.handlers.set('session/traceValueRead',request=>request.method==='session/traceValueRead'&&request.params.domain===previousPromptDomain
  ?{type:'checkpoint_value_chunk',chunk:{...prior.original.value(request.params.cut,{...request.params,domain:nativePromptDomain},request.params.offset,()=>true),domain:request.params.domain}}
  :valueHandler(request));
 render(<Trajectory cache={cache} loadEarlier={earlier} onSelect={()=>{}} onLoadDetail={()=>{}}/>);
 fireEvent.click(document.querySelector('[data-display-type="SystemPromptCell"][data-owner="trace:4"]')!);fireEvent.click(screen.getByRole('tab',{name:'Diff'}));
 await screen.findByText('-OUTSIDE_WINDOW_PRIOR');
 expect(earlier).not.toHaveBeenCalled();expect(screen.queryByRole('alert')).toBeNull();
 expect(server.requests.filter(row=>row.request.method==='session/tracePage'&&row.request.params.domain==='trace.records')).toHaveLength(0);
 expect(server.requests.filter(row=>row.request.method==='session/tracePage'&&row.request.params.domain===previousPromptDomain).map(row=>row.request.params)).toEqual([expect.objectContaining({cut,offset:0})]);
});
it('Diff on an inherited composed request uses its own predecessor aliases instead of local record sequences',async()=>{
 const cut={...checkpoint(snapshot()).read_cut,revision:'0',through:'7'};
 const composedId=`trace:${(1n<<64n)+4n}`;
 const composed=traceRecord(4,{id:composedId,position:composedId});
 composed.request!.system_prompt.state='changed';
 composed.request!.tool_catalog='changed';
 composed.request!.predecessor={availability:'available',request_id:'shared-prior',request_id_source:null};
 const localColliding=traceRecord(2);
 localColliding.request!.request_id='shared-prior';
 const priorDetail=requestDetail(2);
 priorDetail.request!.effective_system_prompt.text='ANCESTOR_PRIOR_PROMPT';
 const currentDetail=requestDetail(4);
 currentDetail.request!.effective_system_prompt.text='ANCESTOR_CURRENT_PROMPT';
 currentDetail.request!.tools[0].description.text='UPDATED_LINEAGE_TOOL';
 const prior=nativeTraceFixture(traceRecord(2),priorDetail,cut);
 const current=nativeTraceFixture(traceRecord(4),currentDetail,cut);
 const requestedDomains:string[]=[];
 const reader={
  page:async(...[c,domain,offset,owns]:Parameters<typeof current.original.page>)=>{
   requestedDomains.push(domain);
   if(domain.startsWith('trace.records.2.'))throw Error('Must not read local sequence for composed record');
   if(domain==='trace.records.4.detail.request.previous_system_prompt')return {...prior.original.page(c,'trace.records.2.detail.request.effective_system_prompt',offset,owns),domain};
   if(domain==='trace.records.4.detail.request.previous_tools')return {...prior.original.page(c,'trace.records.2.detail.request.tools',offset,owns),domain};
   return current.original.page(c,domain,offset,owns);
  },
  value:async(...[c,field,offset,owns]:Parameters<typeof current.original.value>)=>{
   if(field.domain.startsWith('trace.records.2.'))throw Error('Must not read local sequence for composed record');
   if(field.domain==='trace.records.4.detail.request.previous_system_prompt')return {...prior.original.value(c,{...field,domain:'trace.records.2.detail.request.effective_system_prompt'},offset,owns),domain:field.domain};
   if(field.domain==='trace.records.4.detail.request.previous_tools')return {...prior.original.value(c,{...field,domain:'trace.records.2.detail.request.tools'},offset,owns),domain:field.domain};
   return current.original.value(c,field,offset,owns);
  },
  content:async(...args:Parameters<typeof current.original.content>)=>current.original.content(...args),
 };
 const cache={epoch:1,page:{records:[localColliding],next_cursor:null},lineageRecords:[composed],lineageCursor:null,selection:composed,details:{[composedId]:{epoch:1,page:descriptor(cut),reader}}};
 render(<Trajectory cache={cache} loadEarlier={()=>{}} onSelect={()=>{}} onLoadDetail={()=>{}}/>);
 fireEvent.click(document.querySelector(`[data-display-type="SystemPromptCell"][data-owner="${composedId}"]`)!);
 fireEvent.click(screen.getByRole('tab',{name:'Diff'}));
 await screen.findByText('-ANCESTOR_PRIOR_PROMPT');
 await screen.findByText('+ANCESTOR_CURRENT_PROMPT');
 await screen.findByText(/\+.*UPDATED_LINEAGE_TOOL/);
 expect(requestedDomains.some(domain=>domain.startsWith('trace.records.2.'))).toBe(false);
 expect(requestedDomains).toContain('trace.records.4.detail.request.previous_system_prompt');
 expect(requestedDomains).toContain('trace.records.4.detail.request.previous_tools');
});
it('Tool-only changes open Diff and include full uncalled description and schema changes',async()=>{
 const {server,cut}=await root(),earlier=traceRecord(2),current=record();current.request!.predecessor={availability:'available',request_id:earlier.request!.request_id};current.request!.tool_catalog='changed';current.request!.system_prompt.state='unchanged';
 const cache=server.client.getSnapshot().views.A.trace!;cache.page.records=[earlier,current];cache.selection=current;
 const before=requestDetail(2),after=requestDetail(4);after.request!.tools[0].description.text='UPDATED_UNUSED_TOOL';after.request!.tools[0].input_schema.value={type:'object',required:['command']};
 const oldSource=nativeTraceFixture(earlier,before,cut),newSource=nativeTraceFixture(current,after,cut);
 server.handlers.set('session/tracePage',request=>{if(request.method!=='session/tracePage')throw Error('page');const source=request.params.domain.startsWith('trace.records.2.')?oldSource:newSource;return {type:'checkpoint_page',page:source.original.page(cut,request.params.domain,request.params.offset,()=>true)};});
 server.handlers.set('session/traceValueRead',request=>{if(request.method!=='session/traceValueRead')throw Error('value');const source=request.params.domain.startsWith('trace.records.2.')?oldSource:newSource;return {type:'checkpoint_value_chunk',chunk:source.original.value(cut,request.params,request.params.offset,()=>true)};});
 render(<Trajectory cache={cache} loadEarlier={()=>{}} onSelect={()=>{}} onLoadDetail={()=>{}}/>);
 fireEvent.click(document.querySelector('[data-display-type="SystemPromptCell"][data-owner="trace:4"]')!);
 expect(screen.getByRole('tab',{name:'Diff'}).getAttribute('aria-selected')).toBe('true');
 await screen.findByText(/\+.*UPDATED_UNUSED_TOOL/);await screen.findByText(/\+.*"required"/);
 expect(screen.queryByRole('heading',{name:'System Prompt'})).toBeNull();
 expect(server.requests.filter(row=>row.request.method==='session/traceValueRead'&&row.request.params.domain==='trace.records.2.detail.request.effective_system_prompt')).toHaveLength(0);
});
it('detail descriptor replacement invalidates the reader while the existing finite cache retains headers within its count bound',async()=>{
 const {server,cut}=await root(),entry=server.client.getSnapshot().views.A.trace!.details['trace:4'];
 const {completeTraceDetail,replaceTrace,TRACE_DETAIL_LIMIT}=await import('../src/client/trace');
 let cache=replaceTrace({records:Array.from({length:12},(_,n)=>traceRecord(n+1)),next_cursor:null});
 for(let n=1;n<=12;n++){const page={...descriptor(cut),domain:`trace.records.${n}.detail`,items:[{...descriptor(cut).items[0],identity:`trace:${n}`,value:{id:`trace:${n}`,request:{model:'original model'}}}]};cache=completeTraceDetail(cache,`trace:${n}`,cache.epoch,undefined,undefined,undefined,undefined,page);}
 expect(Object.keys(cache.details)).toHaveLength(TRACE_DETAIL_LIMIT);expect(Object.values(cache.details).every(row=>row.page&&!row.detail&&!row.error)).toBe(true);
 const detail=server.client.getSnapshot().views.A.trace!.details;
 server.client.getSnapshot().views.A.trace!.details={...detail,'trace:4':{...entry,page:structuredClone(entry.page)}};
 await expect(entry.reader!.value(cut,{domain:'trace.records.4.detail.request.model',item_offset:0,path:[]},0,()=>true)).rejects.toThrow('replaced');
 expect(server.requests.filter(row=>row.request.method==='session/traceValueRead')).toHaveLength(0);
});
it('late selected field pages cannot publish into another explicit field selection',async()=>{
 const {server}=await root();server.held.add('session/tracePage');show(server);
 const request=await server.waitFor('session/tracePage',1);
 fireEvent.click(screen.getByRole('tab',{name:'Timing'}));
 await act(async()=>server.socket.success(request,fieldPage(request)));
 expect(screen.queryByRole('alert')).toBeNull();expect(server.requests.filter(row=>row.request.method==='session/traceValueRead')).toHaveLength(0);
 expect(screen.getByRole('tab',{name:'Timing'}).getAttribute('aria-selected')).toBe('true');
});
it('an original field continuation rejects changed or unsafe authoritative byte extents',async()=>{
 const {readTraceSelectedWindow}=await import('../../protocol/app-server/trace-field');
 const cut=checkpoint(snapshot()).read_cut,selector={domain:'trace.records.4.detail.request.model',item_offset:0,path:[]};
 const chunk={cut,...selector,offset:0,readable_end:2,next_offset:1,representation:'canonical_json_v1' as const,bytes_base64:btoa('"')};
 const first=await readTraceSelectedWindow(selector,cut,0,async()=>chunk,()=>true);expect(first.readable_end).toBe(2);
 await expect(readTraceSelectedWindow(selector,cut,1,async()=>({...chunk,offset:1,readable_end:3,next_offset:2}),()=>true,first.readable_end)).rejects.toThrow('extent changed');
 await expect(readTraceSelectedWindow(selector,cut,0,async()=>({...chunk,readable_end:Number.MAX_SAFE_INTEGER+1}),()=>true)).rejects.toThrow('extent changed');
});
it('a foreign deferred descriptor is an explicit unavailable error rather than a retained positive header',async()=>{
 const {server,cut}=await root();await server.client.release('A');await server.client.attach('A');
 server.handlers.set('session/traceHistoryDetail',()=>({type:'session_trace_history_detail',conversation_id:cut.conversation_id,page:descriptor({...cut,conversation_id:'foreign'})}));
 await server.client.loadTraceDetail('A','trace:4');const entry=server.client.getSnapshot().views.A.trace!.details['trace:4'];
 expect(entry.page).toBeUndefined();expect(entry.detail).toBeUndefined();expect(entry.error).toContain('source changed');
});
it('checkpoint authority replacement evicts a deferred reader and permits a fresh original detail selection',async()=>{
 const {server,cut}=await root(),first=server.client.getSnapshot().views.A.trace!.details['trace:4'];
 server.held.add('session/traceValueRead');const field={domain:'trace.records.4.detail.request.model',item_offset:0,path:[]};
 const pending=first.reader!.value(cut,field,0,()=>true),rejected=expect(pending).rejects.toThrow();const request=await server.waitFor('session/traceValueRead',1);
 await server.client.refresh('A');expect(server.client.getSnapshot().views.A.trace!.details['trace:4']).toBeUndefined();
 server.socket.success(request,valueReply(request));await rejected;
 await server.client.loadTraceDetail('A','trace:4');const next=server.client.getSnapshot().views.A.trace!.details['trace:4'];
 expect(next.page).toEqual(descriptor(cut));expect(next.page).not.toBe(first.page);expect(next.error).toBeUndefined();
 server.held.delete('session/traceValueRead');server.handlers.set('session/traceValueRead',request=>valueReply(request));
 expect(await next.reader!.value(cut,field,0,()=>true)).toMatchObject({cut,domain:field.domain});
 expect(server.requests.filter(row=>row.request.method==='session/traceHistoryDetail')).toHaveLength(2);
});
it.each([false,true])('checkpoint refresh retains inline bytes only when no fenced content reader is required (bindings=%s)',async bindings=>{
 const {server,cut}=await root();await server.client.refresh('A');
 const ref={conversation_id:'conversation-A',source:{type:'canonical_message_block' as const,component:'payload' as const,locator:{type:'by_ledger_position' as const,position:1},block_index:0},representation:'utf8_text' as const,content_revision:1,readable_end:4};
 const page=descriptor(cut);page.items[0]={...page.items[0],value:requestDetail(4),deferred:false,content:bindings?[{path:['request','effective_system_prompt','text'],content_ref:ref,deferred:true}]:[]};
 server.handlers.set('session/traceHistoryDetail',()=>({type:'session_trace_history_detail',conversation_id:cut.conversation_id,page}));
 server.handlers.set('session/traceContentRead',request=>{if(request.method!=='session/traceContentRead')throw Error('content');return {type:'content_chunk',chunk:{content_ref:request.params.content_ref,offset:0,data_base64:btoa('body'),end_offset:4,readable_end:4,next_offset:null,complete:true}};});
 await server.client.loadTraceDetail('A','trace:4');const first=server.client.getSnapshot().views.A.trace!.details['trace:4'];expect(first.detail).toEqual(requestDetail(4));
 const count=server.requests.filter(row=>row.request.method==='session/traceHistoryDetail').length;
 await server.client.refresh('A');const retained=server.client.getSnapshot().views.A.trace!.details['trace:4'];
 if(bindings){
  expect(retained).toBeUndefined();await expect(first.readContent!(ref,0,()=>true)).rejects.toThrow();
  expect(server.requests.filter(row=>row.request.method==='session/traceContentRead')).toHaveLength(0);
  await server.client.loadTraceDetail('A','trace:4');const next=server.client.getSnapshot().views.A.trace!.details['trace:4'];
  expect(next.detail).toEqual(first.detail);expect(await next.readContent!(ref,0,()=>true)).toMatchObject({content_ref:ref,data_base64:btoa('body')});
  expect(server.requests.filter(row=>row.request.method==='session/traceHistoryDetail')).toHaveLength(count+1);
 }else{
  expect(retained).toBe(first);await server.client.loadTraceDetail('A','trace:4');expect(server.requests.filter(row=>row.request.method==='session/traceHistoryDetail')).toHaveLength(count);
 }
});

it('rejects a selected page cursor that differs from its exact returned read cut before any value read',async()=>{
 const {server}=await root();
 server.handlers.set('session/tracePage',request=>{const result=fieldPage(request);if(result.type!=='checkpoint_page')throw Error('page');return {...result,page:{...result.page,cursor:'10'}};});
 show(server);
 await waitFor(()=>expect(screen.getByRole('alert').textContent).toContain('Original Trace content page changed'));
 expect(server.client.getSnapshot().views.A.trace!.details['trace:4'].page).toBeDefined();
 expect(server.requests.filter(row=>row.request.method==='session/traceValueRead')).toHaveLength(0);
});

it.each(['terminal refresh','owner terminal refresh','explicit reselect'] as const)('a resident child inspector retries a failed detail after %s without rebuilding its reader',async recovery=>{
 const {useSyncExternalStore}=await import('react');
 const server=new Server();servers.push(server);await server.attached('A');
 const cut={...checkpoint(snapshot('child')).read_cut,activation_id:'activation-child'};
 let row:import('../../protocol/app-server/v108').TraceRecord={...record(),state:recovery==='owner terminal refresh'?'completed':'running'};
 server.handlers.set('agent/trace',request =>({refreshed:traceRefreshed(request),type:'trace',page:{read_cut:cut,records:[row],next_cursor:null}}));
 server.held.add('agent/traceDetail');
 const original=nativeTraceFixture(row,requestDetail(4),cut);
 server.handlers.set('conversation/checkpointPage',request=>{if(request.method!=='conversation/checkpointPage')throw Error('page');return {type:'checkpoint_page',page:original.original.page(cut,request.params.domain,request.params.offset,()=>true)};});
 server.handlers.set('conversation/checkpointValueRead',request=>{if(request.method!=='conversation/checkpointValueRead')throw Error('value');return {type:'checkpoint_value_chunk',chunk:original.original.value(cut,request.params,request.params.offset,()=>true)};});
 const reader=new AgentTraceReader(server.client,'A',server.client.getSnapshot().views.A.attachmentObservation!,{agent_id:'child',activation_id:'activation-child',child_conversation_id:cut.conversation_id,state:'active'});
 await reader.refresh();reader.select(row.id);
 function View(){const cache=useSyncExternalStore(reader.subscribe,reader.snapshot);return <Trajectory cache={cache} loadEarlier={()=>{}} onSelect={reader.select} onLoadDetail={reader.detail}/>;}
 render(<View/>);
 const failed=await server.waitFor('agent/traceDetail',1);
 await act(async()=>server.socket.deliver({jsonrpc:'2.0',id:failed.id,error:{code:-32000,message:'native child checkpoint is required for Trace inspection'}}));
 await screen.findByText(/native child checkpoint is required/);
 if(recovery==='terminal refresh'){
  row={...row,state:'completed'};
  await act(async()=>reader.refresh());
 }else if(recovery==='owner terminal refresh'){
  await act(async()=>reader.refresh('inactive'));
 }else{
  await act(async()=>{reader.select(undefined);});await act(async()=>{reader.select(row.id);});
 }
 const retry=await server.waitFor('agent/traceDetail',2);
 await act(async()=>server.socket.success(retry,{type:'domain_page',page:descriptor(cut)}));
 await waitFor(()=>expect(reader.snapshot().details[row.id].error).toBeUndefined());
 expect(reader.snapshot().details[row.id].page).toEqual(descriptor(cut));
 expect(screen.queryByText(/native child checkpoint is required/)).toBeNull();
 const body=reader.snapshot().details[row.id];await act(async()=>reader.refresh());
 expect(reader.snapshot().details[row.id]).toBe(body);
 expect(server.requests.filter(item=>item.request.method==='agent/traceDetail')).toHaveLength(2);
 reader.retire();
});

async function retryFailedDetail(calls: () => number, kind: 'read_cut_expired' | 'stale_attachment') {
  const alert = await screen.findByRole('alert');
  expect(alert.getAttribute('data-trace-error-kind')).toBe(kind === 'read_cut_expired' ? kind : 'stale_scope');
  expect(calls()).toBe(1);
  fireEvent.click(screen.getByRole('button', { name: /retry/i }));
}

for (const kind of ['read_cut_expired', 'stale_attachment'] as const) {
it.each(['header', 'page', 'value', 'chunk', 'content'] as const)(`surfaces ${kind} on %s once and keeps chunks separate on explicit retry`, async stage => {
  const { useSyncExternalStore } = await import('react');
  const { RpcFailure } = await import('../src/client/errors');
  const { traceTool } = await import('./trace-fixture');
  const server = new Server(); servers.push(server);
  const sourceError = () => new RpcFailure({ code: -32000, message: kind, data: { kind } });
  const baseCut = checkpoint(snapshot()).read_cut;
  const cut1: CheckpointReadCut = { ...baseCut, revision: '10', through: '10' };
  const cut2: CheckpointReadCut = { ...baseCut, revision: '11', through: '11' };

  if (stage === 'content') {
    const toolRec = traceTool(4);
    const oldBody = JSON.stringify({ payload: 'OLD_CUT_PREFIX_' + 'a'.repeat(65536) + '_OLD_SUFFIX' });
    const newBody = JSON.stringify({ payload: 'NEW_CUT_PREFIX_' + 'b'.repeat(65530) + '🙂_NEW_SUFFIX' });
    const oldBytes = new TextEncoder().encode(oldBody);
    const newBytes = new TextEncoder().encode(newBody);
    const makeRef = (bytes: Uint8Array) => ({
      conversation_id: baseCut.conversation_id,
      source: { type: 'canonical_message_block' as const, component: 'payload' as const, locator: { type: 'by_ledger_position' as const, position: 1 }, block_index: 0 },
      representation: 'raw_json_utf8' as const,
      content_revision: 1,
      readable_end: bytes.length,
    });
    const makeToolPage = (cut: CheckpointReadCut, bytes: Uint8Array): CheckpointPage => {
      const rec = traceTool(4);
      rec.tool!.fields = [{ type: 'content', field: 'arguments', binding: { path: ['tool', 'arguments'], source_path: [], content_ref: makeRef(bytes), deferred: true } }];
      const head = { id: rec.id, kind: rec.kind, record: rec, content: { type: 'tool', definition: { type: 'absent' } } };
      return { domain: 'trace.records.4.detail', cursor: cut.revision, read_cut: cut, total: '1', next_offset: null, collections: [], items: [{ offset: '0', identity: rec.id, key: null, value: JSON.parse(JSON.stringify(head)), deferred: true, body_complete: false, content: [] }] };
    };
    server.snapshots.set('A', { ...snapshot(), trace: { records: [toolRec], next_cursor: null } });
    await server.attached('A');
    let detailCalls = 0;
    server.handlers.set('session/traceHistoryDetail', () => {
      const cut = ++detailCalls === 1 ? cut1 : cut2;
      const bytes = detailCalls === 1 ? oldBytes : newBytes;
      return { type: 'session_trace_history_detail', conversation_id: baseCut.conversation_id, page: makeToolPage(cut, bytes) };
    });
    server.handlers.set('session/traceContentRead', request => {
      if (request.method !== 'session/traceContentRead') throw Error('content');
      if (request.params.cut.revision === '10' && request.params.offset > 0) throw sourceError();
      const bytes = request.params.cut.revision === '10' ? oldBytes : newBytes;
      const start = request.params.offset, end = Math.min(start + request.params.max_bytes, bytes.length);
      return { type: 'content_chunk', chunk: { content_ref: request.params.content_ref, offset: start, data_base64: btoa(String.fromCharCode(...bytes.slice(start, end))), end_offset: end, readable_end: bytes.length, next_offset: end < bytes.length ? end : null, complete: end === bytes.length } };
    });
    server.client.selectTrace('A', toolRec.id);
    function View() {
      const cache = useSyncExternalStore(server.client.subscribe, () => server.client.getSnapshot().views.A.trace!);
      return <Trajectory cache={cache} loadEarlier={() => {}} onSelect={id => server.client.selectTrace('A', id)} onLoadDetail={id => void server.client.loadTraceDetail('A', id)} onRetryDetail={id => void server.client.loadTraceDetail('A', id, { force: true })} />;
    }
    render(<View />);
    fireEvent.click(screen.getByRole('tab', { name: 'Payload' }));
    await retryFailedDetail(() => detailCalls, kind);
    await waitFor(() => expect(document.body.textContent).toContain('NEW_CUT_PREFIX_'));
    expect(document.body.textContent).toContain('🙂_NEW_SUFFIX');
    expect(document.body.textContent).not.toContain('OLD_CUT_PREFIX_');
    expect(detailCalls).toBe(2);
    return;
  }

  const row = record();
  const detail1 = requestDetail(4); detail1.request!.model = 'OLD_MODEL';
  const detail2 = requestDetail(4); detail2.request!.model = 'RECOVERED_MODEL';
  const source1 = nativeTraceFixture(row, detail1, cut1);
  const source2 = nativeTraceFixture(row, detail2, cut2);
  const chunkOld = JSON.stringify({ name: 'multi', value: { value: 'OLD_PREFIX_' + 'x'.repeat(65530) + '_OLD_TAIL', truncated: false } });
  const chunkNew = JSON.stringify({ name: 'multi', value: { value: 'NEW_PREFIX_' + 'y'.repeat(65525) + '🙂_NEW_TAIL', truncated: false } });

  server.snapshots.set('A', { ...snapshot(), trace: { records: [row], next_cursor: null } });
  await server.attached('A');
  let detailCalls = 0;
  server.handlers.set('session/traceHistoryDetail', () => {
    detailCalls += 1;
    if (stage === 'header' && detailCalls === 1) throw sourceError();
    const cut = stage === 'header' ? cut2 : detailCalls === 1 ? cut1 : cut2;
    return { type: 'session_trace_history_detail', conversation_id: baseCut.conversation_id, page: descriptor(cut) };
  });
  server.handlers.set('session/tracePage', request => {
    if (request.method !== 'session/tracePage') throw Error('page');
    if (stage === 'page' && request.params.cut.revision === '10') throw sourceError();
    const src = request.params.cut.revision === '10' ? source1 : source2;
    return { type: 'checkpoint_page', page: src.original.page(request.params.cut, request.params.domain, request.params.offset, () => true) };
  });
  server.handlers.set('session/traceValueRead', request => {
    if (request.method !== 'session/traceValueRead') throw Error('value');
    if (stage === 'value' && request.params.cut.revision === '10') throw sourceError();
    if (stage === 'chunk' && request.params.domain.endsWith('.options')) {
      if (request.params.cut.revision === '10' && request.params.offset > 0) throw sourceError();
      return valueReply(request, request.params.cut.revision === '10' ? chunkOld : chunkNew);
    }
    const src = request.params.cut.revision === '10' ? source1 : source2;
    return { type: 'checkpoint_value_chunk', chunk: src.original.value(request.params.cut, request.params, request.params.offset, () => true) };
  });
  server.client.selectTrace('A', row.id);
  function View() {
    const cache = useSyncExternalStore(server.client.subscribe, () => server.client.getSnapshot().views.A.trace!);
    return <Trajectory cache={cache} loadEarlier={() => {}} onSelect={id => server.client.selectTrace('A', id)} onLoadDetail={id => void server.client.loadTraceDetail('A', id)} onRetryDetail={id => void server.client.loadTraceDetail('A', id, { force: true })} />;
  }
  render(<View />);
  fireEvent.click(screen.getByRole('tab', { name: 'Options' }));
  await retryFailedDetail(() => detailCalls, kind);
  await screen.findByText('"RECOVERED_MODEL"');
  if (stage === 'chunk') {
    expect(document.body.textContent).toContain('NEW_PREFIX_');
    expect(document.body.textContent).toContain('🙂_NEW_TAIL');
    expect(document.body.textContent).not.toContain('OLD_PREFIX_');
  }
  expect(screen.queryByRole('alert')).toBeNull();
  expect(detailCalls).toBe(2);
});

it.each(['header', 'page', 'value'] as const)(`reopens the selected child record only on explicit retry after ${kind} on %s`, async stage => {
  const { useSyncExternalStore } = await import('react');
  const { RpcFailure } = await import('../src/client/errors');
  const server = new Server(); servers.push(server);
  await server.attached('A');
  const sourceError = () => new RpcFailure({ code: -32000, message: kind, data: { kind } });
  const baseCut = { ...checkpoint(snapshot('child')).read_cut, activation_id: 'activation-child' };
  const cut1: CheckpointReadCut = { ...baseCut, revision: '20', through: '20' };
  const cut2: CheckpointReadCut = { ...baseCut, revision: '21', through: '21' };
  const row = record();
  const d1 = requestDetail(4); d1.request!.model = 'CHILD_OLD';
  const d2 = requestDetail(4); d2.request!.model = 'CHILD_RECOVERED';
  const src1 = nativeTraceFixture(row, d1, cut1);
  const src2 = nativeTraceFixture(row, d2, cut2);
  let detailCalls = 0;
  server.handlers.set('agent/trace', request => ({ refreshed: traceRefreshed(request), type: 'trace', page: { read_cut: detailCalls ? cut2 : cut1, records: [row], next_cursor: null } }));
  server.handlers.set('agent/traceDetail', () => {
    detailCalls += 1;
    if (stage === 'header' && detailCalls === 1) throw sourceError();
    return { type: 'domain_page', page: descriptor(stage === 'header' || detailCalls > 1 ? cut2 : cut1) };
  });
  server.handlers.set('conversation/checkpointPage', request => {
    if (request.method !== 'conversation/checkpointPage') throw Error('page');
    if (stage === 'page' && request.params.cut.revision === '20') throw sourceError();
    const src = request.params.cut.revision === '20' ? src1 : src2;
    return { type: 'checkpoint_page', page: src.original.page(request.params.cut, request.params.domain, request.params.offset, () => true) };
  });
  server.handlers.set('conversation/checkpointValueRead', request => {
    if (request.method !== 'conversation/checkpointValueRead') throw Error('value');
    if (stage === 'value' && request.params.cut.revision === '20') throw sourceError();
    const src = request.params.cut.revision === '20' ? src1 : src2;
    return { type: 'checkpoint_value_chunk', chunk: src.original.value(request.params.cut, request.params, request.params.offset, () => true) };
  });
  const child = new AgentTraceReader(server.client, 'A', server.client.getSnapshot().views.A.attachmentObservation!, { agent_id: 'child', activation_id: 'activation-child', child_conversation_id: baseCut.conversation_id, state: 'active' });
  await child.refresh(); child.select(row.id);
  function View() {
    const cache = useSyncExternalStore(child.subscribe, child.snapshot);
    return <Trajectory cache={cache} loadEarlier={() => {}} onSelect={child.select} onLoadDetail={child.detail} onRetryDetail={id => void child.detail(id, { force: true })} />;
  }
  render(<View />);
  fireEvent.click(screen.getByRole('tab', { name: 'Options' }));
  await retryFailedDetail(() => detailCalls, kind);
  await screen.findByText('"CHILD_RECOVERED"');
  expect(detailCalls).toBe(2);
  child.retire();
});

}

it('shows the localized source error until the user reopens the same record', async () => {
  const { useSyncExternalStore } = await import('react');
  const { RpcFailure } = await import('../src/client/errors');
  const server = new Server(); servers.push(server);
  const row = record();
  const baseCut = checkpoint(snapshot()).read_cut;
  let rev = 10;
  let persistExpire = true;
  const freshDetail = requestDetail(4); freshDetail.request!.model = 'AFTER_RETRY_MODEL';
  server.snapshots.set('A', { ...snapshot(), trace: { records: [row], next_cursor: null } });
  await server.attached('A');
  server.handlers.set('session/traceHistoryDetail', () => {
    const cut = { ...baseCut, revision: String(++rev), through: String(rev) };
    return { type: 'session_trace_history_detail', conversation_id: baseCut.conversation_id, page: descriptor(cut) };
  });
  server.handlers.set('session/tracePage', request => {
    if (request.method !== 'session/tracePage') throw Error('page');
    if (persistExpire) throw new RpcFailure({ code: -32000, message: 'Read cut expired', data: { kind: 'read_cut_expired' } });
    const native = nativeTraceFixture(row, freshDetail, request.params.cut);
    return { type: 'checkpoint_page', page: native.original.page(request.params.cut, request.params.domain, request.params.offset, () => true) };
  });
  server.handlers.set('session/traceValueRead', request => {
    if (request.method !== 'session/traceValueRead') throw Error('value');
    const native = nativeTraceFixture(row, freshDetail, request.params.cut);
    return { type: 'checkpoint_value_chunk', chunk: native.original.value(request.params.cut, request.params, request.params.offset, () => true) };
  });
  server.client.selectTrace('A', row.id);
  function View() {
    const cache = useSyncExternalStore(server.client.subscribe, () => server.client.getSnapshot().views.A.trace!);
    return <Trajectory cache={cache} loadEarlier={() => {}} onSelect={id => server.client.selectTrace('A', id)} onLoadDetail={id => void server.client.loadTraceDetail('A', id)} onRetryDetail={id => void server.client.loadTraceDetail('A', id, { force: true })} />;
  }
  render(<View />);
  fireEvent.click(screen.getByRole('tab', { name: 'Options' }));
  const alert = await screen.findByRole('alert');
  expect(alert.getAttribute('data-trace-error-kind')).toBe('read_cut_expired');
  expect(alert.querySelector('span')?.textContent).toBe('This event view expired while the session updated. Retry to load the latest snapshot.');
  expect(alert.querySelector('span')?.textContent).not.toContain('-32000');
  const initialReads = server.requests.filter(r => r.request.method === 'session/traceHistoryDetail').length;
  expect(initialReads).toBe(1);

  persistExpire = false;
  fireEvent.click(screen.getByRole('button', { name: /retry/i }));
  await screen.findByText('"AFTER_RETRY_MODEL"');
  expect(screen.queryByRole('alert')).toBeNull();
  expect(server.requests.filter(r => r.request.method === 'session/traceHistoryDetail').length).toBe(initialReads + 1);
});

it('drops held late replies across record, tab, and session switches with zero cross-leakage', async () => {
  const { useSyncExternalStore } = await import('react');
  const server = new Server(); servers.push(server);
  const r4 = record();
  const r5 = traceRecord(5); r5.request!.model = 'RECORD_5_MODEL';
  const rB = traceRecord(6); rB.request!.model = 'SESSION_B_MODEL';
  server.snapshots.set('A', { ...snapshot('A'), trace: { records: [r4, r5], next_cursor: null } });
  server.snapshots.set('B', { ...snapshot('B'), trace: { records: [rB], next_cursor: null } });
  await server.attached('A');
  await server.attached('B');
  const cutA = { ...checkpoint(snapshot('A')).read_cut, revision: '5', through: '5' };
  const cutB = { ...checkpoint(snapshot('B')).read_cut, revision: '5', through: '5' };
  const d4 = requestDetail(4); d4.request!.model = 'LEAKED_RECORD_4';
  const d5 = requestDetail(5); d5.request!.model = 'CLEAN_RECORD_5';
  const dB = requestDetail(6); dB.request!.model = 'CLEAN_SESSION_B';
  const f4 = nativeTraceFixture(r4, d4, cutA);
  const f5 = nativeTraceFixture(r5, d5, cutA);
  const fB = nativeTraceFixture(rB, dB, cutB);
  server.handlers.set('session/traceHistoryDetail', request => {
    if (request.method !== 'session/traceHistoryDetail') throw Error('detail');
    if (request.params.session_id === 'B') return { type: 'session_trace_history_detail', conversation_id: cutB.conversation_id, page: fB.page };
    return { type: 'session_trace_history_detail', conversation_id: cutA.conversation_id, page: request.params.record_id === 'trace:4' ? f4.page : f5.page };
  });
  server.handlers.set('session/tracePage', request => {
    if (request.method !== 'session/tracePage') throw Error('page');
    const src = request.params.session_id === 'B' ? fB : request.params.domain.includes('.4.') ? f4 : f5;
    return { type: 'checkpoint_page', page: src.original.page(request.params.cut, request.params.domain, request.params.offset, () => true) };
  });
  server.handlers.set('session/traceValueRead', request => {
    if (request.method !== 'session/traceValueRead') throw Error('value');
    const src = request.params.session_id === 'B' ? fB : request.params.domain.includes('.4.') ? f4 : f5;
    return { type: 'checkpoint_value_chunk', chunk: src.original.value(request.params.cut, request.params, request.params.offset, () => true) };
  });
  server.held.add('session/traceHistoryDetail');
  server.client.selectTrace('A', 'trace:4');
  let activeSession: 'A' | 'B' = 'A';
  function View({ sid }: { sid: 'A' | 'B' }) {
    const cache = useSyncExternalStore(server.client.subscribe, () => server.client.getSnapshot().views[sid].trace!);
    return <Trajectory key={sid} cache={cache} loadEarlier={() => {}} onSelect={id => server.client.selectTrace(sid, id)} onLoadDetail={id => void server.client.loadTraceDetail(sid, id)} />;
  }
  const ui = render(<View sid={activeSession} />);
  fireEvent.click(screen.getByRole('tab', { name: 'Options' }));
  const held4 = await server.waitFor('session/traceHistoryDetail', 1);
  fireEvent.click(document.querySelector('[data-request-owner="trace:5"]')!);
  const held5 = await server.waitFor('session/traceHistoryDetail', 2);
  server.held.delete('session/traceHistoryDetail');
  await act(async () => { server.reply(held5); });
  await screen.findByText('"CLEAN_RECORD_5"');
  await act(async () => { server.reply(held4); });
  expect(screen.getByText('"CLEAN_RECORD_5"')).toBeTruthy();
  expect(screen.queryByText('"LEAKED_RECORD_4"')).toBeNull();
  activeSession = 'B';
  server.client.selectTrace('B', 'trace:6');
  ui.rerender(<View sid={activeSession} />);
  fireEvent.click(screen.getByRole('tab', { name: 'Options' }));
  await screen.findByText('"CLEAN_SESSION_B"');
  expect(screen.queryByText('"CLEAN_RECORD_5"')).toBeNull();
});

it('serves completed immutable content from cache, reloads cleanly after LRU eviction, and never falls through to Chat on empty Trajectory', async () => {
  const { ConversationLive } = await import('../src/app/agent/ConversationLive');
  const { TraceImmutableCache } = await import('../src/client/trace');
  const lru = new TraceImmutableCache(2, 1024);
  expect(lru.set('k1', { v: 1 })).toBe(true);
  expect(lru.set('k2', { v: 2 })).toBe(true);
  expect(lru.get('k1')).toEqual({ v: 1 });
  expect(lru.set('k3', { v: 3 })).toBe(true);
  expect(lru.get('k2')).toBeUndefined();
  expect(lru.get('k1')).toEqual({ v: 1 });
  expect(lru.get('k3')).toEqual({ v: 3 });

  const server = new Server(); servers.push(server);
  server.snapshots.set('A', { ...snapshot('A'), trace: { records: [], next_cursor: null } });
  await server.attached('A');
  const ui = render(<ConversationLive client={server.client} sessionId="A" mode="trajectory" disabled={false} onHistorical={() => {}} />);
  expect(screen.getByRole('table', { name: 'Trace ledger' })).toBeTruthy();
  expect(screen.getByText('No records in the loaded window.')).toBeTruthy();
  expect(screen.queryByLabelText('Canonical conversation')).toBeNull();

  await act(async () => { server.client.disconnect(); });
  ui.rerender(<ConversationLive client={server.client} sessionId="A" mode="trajectory" disabled={false} onHistorical={() => {}} />);
  expect(screen.queryByLabelText('Canonical conversation')).toBeNull();
  expect(screen.getAllByRole('status').some(el => el.textContent?.includes('Offline'))).toBe(true);
});

it('preserves verified content offline, shows explicit offline state for unloaded records, and auto-resumes on reconnect', async () => {
  const { ConversationLive } = await import('../src/app/agent/ConversationLive');
  const server = new Server(); servers.push(server);
  const r4 = record();
  const r5 = traceRecord(5); r5.request!.model = 'RESUMED_MODEL';
  const cut = { ...checkpoint(snapshot('A')).read_cut, revision: '7', through: '7' };
  const d4 = requestDetail(4); d4.request!.model = 'VERIFIED_MODEL';
  const d5 = requestDetail(5); d5.request!.model = 'RESUMED_MODEL';
  const f4 = nativeTraceFixture(r4, d4, cut);
  const f5 = nativeTraceFixture(r5, d5, cut);
  server.snapshots.set('A', { ...snapshot('A'), trace: { records: [r4, r5], next_cursor: null } });
  server.handlers.set('session/traceHistoryDetail', request => {
    if (request.method !== 'session/traceHistoryDetail') throw Error('detail');
    return { type: 'session_trace_history_detail', conversation_id: cut.conversation_id, page: request.params.record_id === 'trace:4' ? f4.page : f5.page };
  });
  server.handlers.set('session/tracePage', request => {
    if (request.method !== 'session/tracePage') throw Error('page');
    const src = request.params.domain.includes('.4.') ? f4 : f5;
    return { type: 'checkpoint_page', page: src.original.page(request.params.cut, request.params.domain, request.params.offset, () => true) };
  });
  server.handlers.set('session/traceValueRead', request => {
    if (request.method !== 'session/traceValueRead') throw Error('value');
    const src = request.params.domain.includes('.4.') ? f4 : f5;
    return { type: 'checkpoint_value_chunk', chunk: src.original.value(request.params.cut, request.params, request.params.offset, () => true) };
  });
  await server.attached('A');
  render(<ConversationLive client={server.client} sessionId="A" mode="trajectory" disabled={false} onHistorical={() => {}} />);
  fireEvent.click(document.querySelector('[data-request-owner="trace:4"]')!);
  fireEvent.click(screen.getByRole('tab', { name: 'Options' }));
  await screen.findByText('"VERIFIED_MODEL"');
  const readsBeforeSwitch = server.requests.filter(r => r.request.method === 'session/traceValueRead').length;

  await act(async () => { server.socket.close(); });
  expect(screen.getByText('"VERIFIED_MODEL"')).toBeTruthy();
  expect(screen.getAllByRole('status').some(el => el.textContent?.includes('Offline'))).toBe(true);

  fireEvent.click(document.querySelector('[data-request-owner="trace:5"]')!);
  expect(screen.queryByText('Loading details…')).toBeNull();
  expect(screen.getByText(/Connection lost/)).toBeTruthy();

  await act(async () => { await server.connect(); await server.client.attach('A'); });
  await screen.findByText('"RESUMED_MODEL"');

  const readsBeforeCached = server.requests.filter(r => r.request.method === 'session/traceValueRead').length;
  fireEvent.click(document.querySelector('[data-request-owner="trace:4"]')!);
  await screen.findByText('"VERIFIED_MODEL"');
  expect(server.requests.filter(r => r.request.method === 'session/traceValueRead').length).toBe(readsBeforeCached);
  expect(readsBeforeSwitch).toBeGreaterThan(0);

  server.client.getSnapshot().views.A.trace!.contentCache!.clear();
  fireEvent.click(document.querySelector('[data-request-owner="trace:5"]')!);
  fireEvent.click(document.querySelector('[data-request-owner="trace:4"]')!);
  await waitFor(() => expect(server.requests.filter(r => r.request.method === 'session/traceValueRead').length).toBeGreaterThan(readsBeforeCached));
  await screen.findByText('"VERIFIED_MODEL"');
});

it('does not reset or re-run trace search on streaming appends while query and epoch are unchanged', async () => {
  const { replaceTrace, refreshTrace } = await import('../src/client/trace');
  const search = vi.fn(async () => ({ records: [traceRecord(4)], next_cursor: null }));
  const cut = checkpoint(snapshot('A')).read_cut;
  let cache = replaceTrace({ read_cut: cut, records: [traceRecord(4)], next_cursor: null });
  const ui = render(<Trajectory cache={cache} searchTrace={search} loadEarlier={() => {}} onSelect={() => {}} onLoadDetail={() => {}} />);
  fireEvent.change(screen.getByRole('searchbox', { name: 'Search trajectory' }), { target: { value: 'hello' } });
  await waitFor(() => expect(search).toHaveBeenCalledTimes(1));
  cache = refreshTrace(cache, { read_cut: { ...cut, revision: '2', through: '2' }, records: [traceRecord(4), traceRecord(5)], next_cursor: null });
  ui.rerender(<Trajectory cache={cache} searchTrace={search} loadEarlier={() => {}} onSelect={() => {}} onLoadDetail={() => {}} />);
  await new Promise(resolve => setTimeout(resolve, 250));
  expect(search).toHaveBeenCalledTimes(1);
});

it('refreshes open Code Mode children when durable detail cut advances with revision zero', async () => {
  const { replaceTrace, completeTraceDetail } = await import('../src/client/trace');
  const { CODE_MODE_TOOL_ID, codeModeDomain } = await import('../../protocol/app-server/code-mode');
  const occurrence = { locator: { type: 'by_ledger_position' as const, position: 10 }, block_index: 0 };
  const domain = codeModeDomain(occurrence);
  const baseCut = checkpoint(snapshot('A')).read_cut;
  const cut1: CheckpointReadCut = { ...baseCut, revision: '0', through: '5', source_cut: { read: { conversation_id: baseCut.conversation_id, through: '5', journal: '5', transcript: '5', mutation_revision: '1', ledger_through: '5', surface_revision: '1', transcript_total: '5', pending_through: '0', pending_total: '0' }, ledger_through: '5', transcript_total: '5', surface_revision: '1', inherited_through: '0' } };
  const cut2: CheckpointReadCut = { ...cut1, through: '9', source_cut: { ...cut1.source_cut!, read: { ...cut1.source_cut!.read, through: '9', journal: '9', transcript: '9', mutation_revision: '2', ledger_through: '9', transcript_total: '9' }, ledger_through: '9', transcript_total: '9' } };
  const toolRecord = (state: 'running' | 'completed') => ({
    id: 'trace:10',
    position: '10',
    kind: 'tool' as const,
    state,
    location: { attempt_id: 'attempt-1', step_id: 'step-1' },
    timing: { started_at: '2026-10-20T00:00:00Z', ended_at: state === 'completed' ? '2026-10-20T00:00:02Z' : null, duration_ms: state === 'completed' ? '2000' : null },
    calls: [],
    attachments: [],
    fields: [],
    collections: [],
    native_id: null,
    has_detail: true,
    truncated: false,
    tool: { tool_id: CODE_MODE_TOOL_ID, name: 'execute_code', occurrence, started: true, fields: [], outcome: state === 'completed' ? ('success' as const) : null },
  });
  const detailPageFor = (cut: CheckpointReadCut, rec: ReturnType<typeof toolRecord>): CheckpointPage => ({
    domain: 'trace.records.10.detail',
    cursor: cut.revision,
    read_cut: cut,
    total: '1',
    collections: [],
    next_offset: null,
    items: [{
      offset: '0',
      identity: 'trace:10',
      key: null,
      deferred: true,
      body_complete: false,
      content: [],
      value: { id: 'trace:10', kind: 'tool', record: rec, content: { type: 'tool', definition: { type: 'absent' } } },
    }],
  });
  const childItem = (sequence: number, name: string, status: 'running' | 'completed') => ({
    offset: String(sequence),
    identity: String(sequence),
    key: null,
    deferred: false,
    body_complete: true,
    content: [],
    value: {
      sequence,
      tool_id: name,
      name,
      arguments: JSON.stringify({ path: `file-${sequence}.ts` }),
      arguments_truncated: false,
      state: status === 'running' ? { type: 'running' } : { type: 'settled', status: { type: 'success' } },
      result: status === 'completed' ? { status: { type: 'success' }, content: [{ type: 'text', text: `done-${sequence}` }] } : null,
    },
  });
  const reader = {
    scope: 'code-mode-test',
    value: vi.fn(),
    content: vi.fn(),
    page: vi.fn(async (cut: CheckpointReadCut, reqDomain: string, offset: number): Promise<CheckpointPage> => {
      expect(reqDomain).toBe(domain);
      const finished = cut.through === '9';
      if (offset === 0) {
        return { domain, cursor: cut.revision, read_cut: cut, total: finished ? '3' : '2', collections: [], next_offset: null, items: [{ offset: '0', identity: 'header', key: null, deferred: false, body_complete: true, content: [], value: null }] };
      }
      return {
        domain,
        cursor: cut.revision,
        read_cut: cut,
        total: finished ? '3' : '2',
        collections: [],
        next_offset: null,
        items: finished
          ? [childItem(1, 'first_tool', 'completed'), childItem(2, 'second_tool', 'completed')]
          : [childItem(1, 'first_tool', 'running')],
      };
    }),
  };
  const running = toolRecord('running');
  let cache = replaceTrace({ read_cut: cut1, records: [running], next_cursor: null });
  cache = { ...cache, selection: running };
  cache = completeTraceDetail(cache, 'trace:10', cache.epoch, undefined, undefined, [], undefined, detailPageFor(cut1, running), reader);
  const ui = render(<Trajectory cache={cache} loadEarlier={() => {}} onSelect={() => {}} onLoadDetail={() => {}} />);
  const inspector = screen.getByRole('complementary', { name: 'Event details' });
  const details = inspector.querySelector<HTMLDetailsElement>('details')!;
  expect(details).not.toBeNull();
  details.open = true;
  fireEvent(details, new Event('toggle'));
  await screen.findByText('first_tool');
  expect(screen.queryByText('second_tool')).toBeNull();

  const completed = toolRecord('completed');
  const nextCache = completeTraceDetail(
    { ...cache, page: { ...cache.page, read_cut: cut2, records: [completed] }, selection: completed, readCuts: { 'trace:10': cut2 } },
    'trace:10',
    cache.epoch,
    undefined,
    undefined,
    [],
    undefined,
    detailPageFor(cut2, completed),
    reader,
  );
  ui.rerender(<Trajectory cache={nextCache} loadEarlier={() => {}} onSelect={() => {}} onLoadDetail={() => {}} />);
  await screen.findByText('second_tool');
});

it('keeps loaded completed tool output visible offline after detachTraceTransport for root and subagent activations', async () => {
  const { TraceImmutableCache, replaceTrace, completeTraceDetail, detachTraceTransport } = await import('../src/client/trace');
  for (const activationId of [null, 'act-child-1']) {
    const baseCut = checkpoint(snapshot('A')).read_cut;
    const cut: CheckpointReadCut = { ...baseCut, revision: activationId ? '3' : '0', through: '8', activation_id: activationId };
    const toolRow = {
      id: 'trace:12',
      position: '12',
      kind: 'tool' as const,
      state: 'completed' as const,
      location: { attempt_id: 'attempt-1', step_id: 'step-1' },
      timing: { started_at: '2026-10-20T00:00:00Z', ended_at: '2026-10-20T00:00:01Z', duration_ms: '1000' },
      calls: [],
      attachments: [],
      fields: [],
      collections: [{ domain: 'messages.ledger:12.blocks', revision: '1', total: '1', loaded: '0', next_offset: '0' }],
      native_id: null,
      has_detail: true,
      truncated: false,
      tool: { tool_id: 'read_file', name: 'read_file', occurrence: { locator: { type: 'by_ledger_position' as const, position: 12 }, block_index: 0 }, started: true, fields: [], outcome: 'success' as const },
    };
    const detailPage: CheckpointPage = {
      domain: 'trace.records.12.detail',
      cursor: cut.revision,
      read_cut: cut,
      total: '1',
      collections: [],
      next_offset: null,
      items: [{
        offset: '0',
        identity: 'trace:12',
        key: null,
        deferred: true,
        body_complete: false,
        content: [],
        value: { id: 'trace:12', kind: 'tool', record: toolRow, content: { type: 'tool', definition: { type: 'absent' } } },
      }],
    };
    const reader = {
      scope: `tool-offline-${activationId ?? 'root'}`,
      value: vi.fn(),
      content: vi.fn(),
      page: vi.fn(async (_cut: CheckpointReadCut, domain: string): Promise<CheckpointPage> => ({
        domain,
        cursor: cut.revision,
        read_cut: cut,
        total: '1',
        collections: [],
        next_offset: null,
        items: [{
          offset: '0',
          identity: 'text',
          key: null,
          deferred: false,
          body_complete: true,
          content: [],
          value: { text: `TOOL_OUTPUT_${activationId ?? 'ROOT'}` },
        }],
      })),
    };
    let cache = replaceTrace({ read_cut: cut, records: [toolRow], next_cursor: null });
    cache = { ...cache, selection: toolRow, contentCache: new TraceImmutableCache() };
    cache = completeTraceDetail(cache, 'trace:12', cache.epoch, undefined, undefined, [], undefined, detailPage, reader);
    const ui = render(<Trajectory cache={cache} conversationId={cut.conversation_id} loadEarlier={() => {}} onSelect={() => {}} onLoadDetail={() => {}} />);
    fireEvent.click(screen.getByRole('tab', { name: 'Result' }));
    await screen.findByText(`TOOL_OUTPUT_${activationId ?? 'ROOT'}`);

    const detached = detachTraceTransport(cache);
    ui.rerender(<Trajectory cache={detached} offline conversationId={cut.conversation_id} loadEarlier={() => {}} onSelect={() => {}} onLoadDetail={() => {}} />);
    expect(screen.getByText(`TOOL_OUTPUT_${activationId ?? 'ROOT'}`)).toBeTruthy();
    expect(screen.queryByText(/Connection lost/)).toBeNull();
    ui.unmount();
  }
});

it('reloads Context continuation when the owning cut or cache epoch changes without mixing cuts', async () => {
  const { replaceTrace } = await import('../src/client/trace');
  const { useTraceContexts } = await import('../src/app/trajectory/useTraceContexts');
  const baseCut = checkpoint(snapshot('A')).read_cut;
  const cut1: CheckpointReadCut = { ...baseCut, revision: '0', through: '5' };
  const cut2: CheckpointReadCut = { ...baseCut, revision: '0', through: '9' };
  const cut3: CheckpointReadCut = { ...baseCut, revision: '0', through: '12' };
  const makeContextRow = (position: number, text: string) => ({
    locator: { type: 'by_ledger_position' as const, position },
    context_kind: 'native_environment' as const,
    producer: { Native: 'workspace_instructions' as const },
    source: { type: 'runtime' as const },
    fields: [],
    attachments: [],
    preview: { text, truncated: false },
    truncated: false,
  });
  const baseRecord = traceRecord(4);
  baseRecord.request!.context_domain = 'trace.records.4.context';
  baseRecord.request!.context_total = '2';
  baseRecord.request!.context_next_offset = 1;
  baseRecord.request!.context_additions = [makeContextRow(1, 'INLINE_PREFIX')];

  const pageCalls: string[] = [];
  const reader = {
    scope: 'context-reload',
    value: vi.fn(),
    content: vi.fn(),
    page: vi.fn(async (cut: CheckpointReadCut, domain: string, offset: number): Promise<CheckpointPage> => {
      pageCalls.push(`${cut.through}:${offset}`);
      return {
        domain,
        cursor: cut.revision,
        read_cut: cut,
        total: '2',
        collections: [],
        next_offset: null,
        items: [{
          offset: '1',
          identity: `ctx-${cut.through}`,
          key: null,
          deferred: false,
          body_complete: true,
          content: [],
          value: makeContextRow(2, `CONT_CUT_${cut.through}`) as unknown as Record<string, unknown>,
        }],
      };
    }),
  };

  function Harness({ cache }: { cache: ReturnType<typeof replaceTrace> }) {
    const { records } = useTraceContexts(cache, 'trace:4');
    const texts = records[0]?.request?.context_additions.map(item => item.preview?.text ?? '') ?? [];
    return <div data-testid="ctx-list">{texts.join('|')}</div>;
  }

  const cache1 = { ...replaceTrace({ read_cut: cut1, records: [baseRecord], next_cursor: null }), fields: reader };
  const ui = render(<Harness cache={cache1} />);
  await waitFor(() => expect(screen.getByTestId('ctx-list').textContent).toBe('INLINE_PREFIX|CONT_CUT_5'));

  const cache2 = { ...cache1, readCuts: { 'trace:4': cut2 } };
  ui.rerender(<Harness cache={cache2} />);
  await waitFor(() => expect(screen.getByTestId('ctx-list').textContent).toBe('INLINE_PREFIX|CONT_CUT_9'));
  expect(screen.getByTestId('ctx-list').textContent).not.toContain('CONT_CUT_5');

  const cache3 = { ...replaceTrace({ read_cut: cut3, records: [baseRecord], next_cursor: null }, cache2), fields: reader };
  ui.rerender(<Harness cache={cache3} />);
  await waitFor(() => expect(screen.getByTestId('ctx-list').textContent).toBe('INLINE_PREFIX|CONT_CUT_12'));
  expect(screen.getByTestId('ctx-list').textContent).not.toContain('CONT_CUT_9');
  expect(pageCalls).toEqual(['5:1', '9:1', '12:1']);

  const replacement = { ...reader, scope: 'other-conversation', page: vi.fn().mockRejectedValue(new Error('Access revoked')) };
  ui.rerender(<Harness cache={{ ...cache3, fields: replacement }} />);
  expect(screen.getByTestId('ctx-list').textContent).toBe('INLINE_PREFIX');
  await waitFor(() => expect(replacement.page).toHaveBeenCalledOnce());
  expect(screen.getByTestId('ctx-list').textContent).toBe('INLINE_PREFIX');
});

it('retries a transient Context capacity error at the same cut without spontaneous retry loops', async () => {
  const { RpcFailure } = await import('../src/client/errors');
  const { replaceTrace } = await import('../src/client/trace');
  const { useTraceContexts } = await import('../src/app/trajectory/useTraceContexts');
  const baseCut = checkpoint(snapshot('A')).read_cut;
  const cut: CheckpointReadCut = { ...baseCut, revision: '0', through: '7' };
  const makeContextRow = (position: number, text: string) => ({
    locator: { type: 'by_ledger_position' as const, position },
    context_kind: 'native_environment' as const,
    producer: { Native: 'workspace_instructions' as const },
    source: { type: 'runtime' as const },
    fields: [],
    attachments: [],
    preview: { text, truncated: false },
    truncated: false,
  });
  const baseRecord = traceRecord(4);
  baseRecord.request!.context_domain = 'trace.records.4.context';
  baseRecord.request!.context_total = '2';
  baseRecord.request!.context_next_offset = 1;
  baseRecord.request!.context_additions = [makeContextRow(1, 'INLINE_PREFIX')];

  let calls = 0;
  const reader = {
    scope: 'context-capacity-retry',
    value: vi.fn(),
    content: vi.fn(),
    page: vi.fn(async (reqCut: CheckpointReadCut, domain: string): Promise<CheckpointPage> => {
      calls += 1;
      if (calls === 1) {
        throw new RpcFailure({ code: -32000, message: 'Server busy', data: { kind: 'request_capacity' } });
      }
      return {
        domain,
        cursor: reqCut.revision,
        read_cut: reqCut,
        total: '2',
        collections: [],
        next_offset: null,
        items: [{
          offset: '1',
          identity: 'ctx-after-retry',
          key: null,
          deferred: false,
          body_complete: true,
          content: [],
          value: makeContextRow(2, 'RECOVERED_CONTEXT') as unknown as Record<string, unknown>,
        }],
      };
    }),
  };

  function Harness({ cache, tick }: { cache: ReturnType<typeof replaceTrace>; tick: number }) {
    const { records, error, errorKind, retry } = useTraceContexts(cache, 'trace:4');
    const texts = records[0]?.request?.context_additions.map(item => item.preview?.text ?? '') ?? [];
    return (
      <div data-tick={tick}>
        <div data-testid="ctx-rows">{texts.join('|')}</div>
        <div data-testid="ctx-err">{errorKind ?? ''}:{error ?? ''}</div>
        <button type="button" onClick={retry}>Retry context</button>
      </div>
    );
  }

  const cache = { ...replaceTrace({ read_cut: cut, records: [baseRecord], next_cursor: null }), fields: reader };
  const ui = render(<Harness cache={cache} tick={0} />);
  await waitFor(() => expect(screen.getByTestId('ctx-err').textContent).toContain('capacity:'));
  expect(screen.getByTestId('ctx-rows').textContent).toBe('INLINE_PREFIX');
  expect(calls).toBe(1);

  ui.rerender(<Harness cache={cache} tick={1} />);
  await new Promise(resolve => setTimeout(resolve, 50));
  expect(calls).toBe(1);

  fireEvent.click(screen.getByRole('button', { name: 'Retry context' }));
  await waitFor(() => expect(screen.getByTestId('ctx-rows').textContent).toBe('INLINE_PREFIX|RECOVERED_CONTEXT'));
  expect(screen.getByTestId('ctx-err').textContent).toBe(':');
  expect(calls).toBe(2);

  ui.rerender(<Harness cache={cache} tick={2} />);
  await new Promise(resolve => setTimeout(resolve, 50));
  expect(calls).toBe(2);
  expect(screen.getByTestId('ctx-rows').textContent).toBe('INLINE_PREFIX|RECOVERED_CONTEXT');
});
