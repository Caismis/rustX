import { afterEach, expect, it, vi } from 'vitest';
import type { ObservedTurn, ObservedTurnPage, RuntimeClientTranscriptEntry } from '../../protocol/app-server/v108';
import { traceRecord } from './trace-fixture';
import { Server, snapshot, checkpoint, traceRefreshed, domainReceipt } from './fixture';
import { HISTORY_PAGE_MAX_BYTES, turnKey } from '../src/client/transcript';
const owner=(n:number)=>({attempt_id_source:null, final_message_locator:null,final_message_id_deferred:false,final_message_id_source:null,conversation_id:'conversation-A',attempt_id:`attempt-${n}`,control_cursor:String(n),message_count:1,tool_call_count:0,outcome:'completed' as const});
const entry=(n:number):RuntimeClientTranscriptEntry=>({cursor:String(n),item:{type:'message',message:{role:'assistant',id:`m${n}`,content:[{type:'text',text:`answer-${n}`}]}},turn_process:owner(n)});
const turn=(n:number):ObservedTurn=>({id:{conversation_id:'conversation-A',attempt_id:`attempt-${n}`},ordinal:n,cursor:String(n),prompt:`prompt-${n}`,response:''});
const cut={conversation_id:'conversation-A',through:'6063', journal:'6063',transcript:'6063',mutation_revision: '0',ledger_through:'0',surface_revision:'0',transcript_total:'0',pending_through:'0',pending_total:'0'};
const outline:ObservedTurnPage={cut,offset:0,total:"6063",turns:Array.from({length:64},(_,i)=>turn(i+1))};
const cursors=()=>server.client.getSnapshot().views.A.history?.page.entries?.map(row=>Number(row.cursor));
const reads=()=>server.windowRequests();
let server:Server;
afterEach(()=>server?.client.disconnect());
async function ready(){
 server=new Server();server.snapshots.set('A',{...snapshot(),transcript:{entries:Array.from({length:32},(_,i)=>entry(6032+i)),next_cursor:'6032'}});await server.attached('A');
 server.handlers.set('session/turns',()=>({type:'conversation_turns',page:outline}));await server.client.readTurns('A');
 server.handlers.set('session/history',request=>{
  if(request.method!=='session/history')throw new Error('transcript read');
  const {at,limit}=request.params;
  const start=at.type==='message'?Number(at.id.slice(1)):at.type==='turn_ordinal'?at.ordinal:at.type==='older'?Math.max(1,Number(at.before)-limit):at.type==='newer'?Number(at.after)+1:6000;
  const end=at.type==='older'?Number(at.before):Math.min(start+limit,6064);
  return {type: 'session_history', conversation_id: 'conversation-A',window:{cut,target:at.type==='turn_ordinal'?turn(start).id:null,target_cursor:at.type==='turn_ordinal'||at.type==='message'?String(start):null,newer_cursor:end<6064?String(end-1):null,page:{entries:Array.from({length:end-start},(_,i)=>entry(start+i)),next_cursor:start>1?String(start):null}}};
 });
 server.held.add('session/history');
}
async function serve(count=1){server.reply(await server.waitForWindow(count));}
async function finishWindow(work: Promise<void>) {
 server.held.delete('session/history');
 for (const row of reads()) { try { server.reply(row.request); } catch {  } }
 await work; server.held.add('session/history');
}

it('a loaded native anchor lands without a read',async()=>{await ready();expect(await server.client.navigateTurn('A',{turn:turn(6040),cut})).toEqual(turn(6040));expect(reads()).toHaveLength(0);});

it('exact source message uses one bounded native request without scanning intervening history',async()=>{
 await ready();expect(await server.client.navigateMessage('A','m6040')).toBe(true);expect(reads()).toHaveLength(0);
 const work=server.client.navigateMessage('A','m530');
 const request=await server.waitForWindow(1);
 expect(request.params).toMatchObject({at:{type:'message',id:'m530',cut:null},limit:32});
 server.reply(request);expect(await work).toBe(true);expect(reads()).toHaveLength(1);
 expect(cursors()).toEqual(Array.from({length:32},(_,i)=>530+i));
});
it('a message rendered only in the live tail beside a frozen window needs no read',async()=>{
 await ready();
 const jump=server.client.navigateMessage('A','m530');await serve(1);expect(await jump).toBe(true);
 const frozen=server.client.getSnapshot().views.A.history;expect(frozen?.window).toBeTruthy();
 await server.update('A',{...snapshot(),transcript:{entries:[entry(6064)],next_cursor:'6032'}});
 expect(await server.client.navigateMessage('A','m6064')).toBe(true);
 expect(reads()).toHaveLength(1);expect(server.client.getSnapshot().views.A.history).toBe(frozen);
});
it('a canonical message head already rendered needs no read',async()=>{
 await ready();
 await server.update('A',{...snapshot(),messages:[{id:'m-head',role:'user',source:'human',kind:'message',content:[{type:'text',text:'pending'}]}],transcript:{entries:Array.from({length:32},(_,i)=>entry(6032+i)),next_cursor:'6032'}});
 expect(await server.client.navigateMessage('A','m-head')).toBe(true);expect(reads()).toHaveLength(0);
});
it('a frozen window keeps a canonical-only message on the native read path',async()=>{
 await ready();
 const jump=server.client.navigateMessage('A','m530');await serve(1);expect(await jump).toBe(true);
 await server.update('A',{...snapshot(),messages:[{id:'m700',role:'user',source:'human',kind:'message',content:[{type:'text',text:'pending'}]}],transcript:{entries:[entry(6064)],next_cursor:'6032'}});
 const work=server.client.navigateMessage('A','m700');
 const request=await server.waitForWindow(2);
 expect(request.params).toMatchObject({at:{type:'message',id:'m700',cut:null},limit:32});
 server.reply(request);expect(await work).toBe(true);expect(reads()).toHaveLength(2);
});
it('obsolete source jump cannot publish or continue reading after a newer turn jump',async()=>{
 await ready();const old=server.client.navigateMessage('A','m1'),fresh=server.client.navigateTurn('A',{turn:turn(400),cut});
 await serve(2);expect(await fresh).toEqual(turn(400));const history=server.client.getSnapshot().views.A.history;
 await serve(1);expect(await old).toBe(false);expect(server.client.getSnapshot().views.A.history).toBe(history);expect(reads()).toHaveLength(2);
});
it('a source-message reply cannot substitute a different native message',async()=>{
 await ready();const history=server.client.getSnapshot().views.A.history,work=server.client.navigateMessage('A','m1');
 const request=await server.waitForWindow(1);
 server.socket.success(request,{type: 'session_history', conversation_id: 'conversation-A',window:{cut,target:null,target_cursor:'2',newer_cursor:'65',page:{entries:Array.from({length:64},(_,i)=>entry(i+2))}}});
 expect(await work).toBe(false);expect(server.client.getSnapshot().views.A.history).toBe(history);expect(server.client.getSnapshot().views.A.turnNavigation?.error).toContain('Invalid native message window');
});
it.each(['loaded', 'held'] as const)('a %s source-message jump cannot land after Node switching revokes its observation', async kind => {
 await ready();
 server.nodeSnapshots.set('next-node', { ...snapshot(), conversation_id: 'conversation-next' });
 server.held.add('session/switchNode');
 const source = kind === 'held' ? server.client.navigateMessage('A', 'm1') : undefined;
 const read = source ? await server.waitForWindow(1) : undefined;
 const switching = server.client.switchNode('A', 'next-node');
 const mutation = await server.waitFor('session/switchNode', 1);
 const view = server.client.getSnapshot().views.A;
 expect(server.client.isAttachmentObservationCurrent('A', view.attachmentObservation)).toBe(false);
 const history = view.history;
 if (read) { server.reply(read); expect(await source).toBe(false); }
 else expect(await server.client.navigateMessage('A', 'm6040')).toBe(false);
 expect(server.client.getSnapshot().views.A.history).toBe(history);
 expect(reads()).toHaveLength(kind === 'held' ? 1 : 0);
 server.reply(mutation); await switching;
});
it('6063 Turns: distant jump is one read and 32 retained entries; live authority continues independently',async()=>{
 await ready();const work=server.client.navigateTurn('A',{turn:turn(1),cut});
 expect(server.client.getSnapshot().views.A.turnNavigation?.pending).toBe(turnKey(turn(1).id));
 const request=await server.waitForWindow(1);
 expect(request.params).toMatchObject({at:{type:'turn_ordinal',ordinal:1,cut},limit:32});
 server.reply(request);expect(await work).toEqual(turn(1));
 expect(cursors()).toEqual(Array.from({length:32},(_,i)=>i+1));expect(reads()).toHaveLength(1);
 const historical=server.client.getSnapshot().views.A.history;
 await server.update('A',{...snapshot(),transcript:{entries:[entry(6063),entry(6064)]}});
 expect(server.client.getSnapshot().views.A.history).toBe(historical);
 expect(server.client.getSnapshot().views.A.snapshot?.transcript.entries?.at(-1)?.cursor).toBe('6064');
 server.client.returnToLatest('A');expect(cursors()).toEqual([6063,6064]);expect(reads()).toHaveLength(1);
});
it('new navigation retires an older in-flight jump without waiting for it',async()=>{
 await ready();const old=server.client.navigateTurn('A',{turn:turn(500),cut}),fresh=server.client.navigateTurn('A',{turn:turn(200),cut});
 await serve(2);expect(await fresh).toEqual(turn(200));const installed=server.client.getSnapshot().views.A.history;
 await serve(1);expect(await old).toBe(false);expect(server.client.getSnapshot().views.A.history).toBe(installed);expect(reads()).toHaveLength(2);
});
it('a newer jump retires an ordinary older read; late completion cannot prepend into its window',async()=>{
 await ready();const older=server.client.loadEarlier('A');await server.client.loadEarlier('A');
 expect(reads()).toHaveLength(1);const jump=server.client.navigateTurn('A',{turn:turn(400),cut});
 await serve(2);expect(await jump).toEqual(turn(400));const installed=server.client.getSnapshot().views.A.history;
 await serve(1);await older;expect(server.client.getSnapshot().views.A.history).toBe(installed);
});
it('older gestures evict distant rows and can reread newer rows at the frozen cut',async()=>{
 await ready();
 let before = 6032;
 for(let n=1;n<=20;n++){const work=server.client.loadEarlier('A');await finishWindow(work);
 const entries=server.client.getSnapshot().views.A.history!.page.entries!;
 expect(entries.length).toBeLessThanOrEqual(512);
 const first = Number(entries[0].cursor);
 expect([32, 64]).toContain(before - first);
 expect(cursors()!.slice(0, before - first)).toEqual(Array.from({length: before - first}, (_, i) => first + i));
 before = first;
 expect(new Set(entries.map(row=>row.cursor)).size).toBe(entries.length);
 expect(cursors()).toEqual([...cursors()!].sort((a,b)=>a-b));}
 const last = cursors()!.at(-1)!;
 await finishWindow(server.client.loadLater('A'));
 expect(cursors()!.at(-1)).toBe(last + 32);
 expect(reads().at(-1)?.request.params).toMatchObject({at:{type:'newer',after:String(last),cut}});
});
for(const replacement of ['attachment','node','runtime','generation'] as const)it(`${replacement} replacement fences navigation`,async()=>{
 await ready();const work=server.client.navigateTurn('A',{turn:turn(1),cut});const request=await server.waitForWindow(1),socket=server.socket;
 if(replacement==='attachment'){await server.client.release('A');await server.client.attach('A');}
 if(replacement==='node'){await server.client.switchNode('A','another-node');await server.client.attach('A','another-node');}
 if(replacement==='runtime'||replacement==='generation')await server.connect();

 const before=server.client.getSnapshot().views.A;socket.deliver(server.commit(request,socket));expect(await work).toBe(false);
 expect(server.client.getSnapshot().views.A.history).toBe(before.history);expect(server.client.getSnapshot().views.A.turnNavigation).toBe(before.turnNavigation);
});
it('failed jump preserves the last valid presentation and explicit retry recovers',async()=>{
 await ready();const before=server.client.getSnapshot().views.A.history,work=server.client.navigateTurn('A',{turn:turn(1),cut});const request=await server.waitForWindow(1);
 server.socket.deliver({jsonrpc:'2.0',id:request.id,error:{code:-32000,message:'History mutation invalidated this cut'}});expect(await work).toBe(false);
 expect(server.client.getSnapshot().views.A.history).toBe(before);expect(server.client.getSnapshot().views.A.turnNavigation?.error).toContain('History mutation');
 const retry=server.client.navigateTurn('A',{turn:turn(200),cut});await serve(2);expect(await retry).toEqual(turn(200));
});
it('an inbox edit keeps a held jump and its committed window',async()=>{
 await ready();const work=server.client.navigateTurn('A',{turn:turn(1),cut});const request=await server.waitForWindow(1);
 server.durableUpdate('A', server.snapshots.get('A')!);
 server.reply(request);expect(await work).toEqual(turn(1));
 const before=server.client.getSnapshot().views.A.history;
 expect(cursors()?.[0]).toBe(1);
 server.durableUpdate('A', server.snapshots.get('A')!);
 expect(server.client.getSnapshot().views.A.history).toBe(before);expect(reads()).toHaveLength(1);
});
it('outline read survives a transcript page but a release retires it synchronously', async () => {
 await ready();server.held.add('session/turns');const work=server.client.readTurns('A',64),req=await server.waitFor('session/turns',2);
 const older=server.client.loadEarlier('A');await finishWindow(older);
 server.socket.success(req,{type:'conversation_turns',page:{...outline,offset:64}});await work;
 expect(server.client.getSnapshot().views.A.turnOutline?.page?.offset).toBe(64);
 const pending=server.client.readTurns('A',128),old=await server.waitFor('session/turns',3);
 const releasing=server.client.release('A');
 expect(server.client.getSnapshot().views.A.turnOutline).toBeUndefined();
 server.socket.success(old,{type:'conversation_turns',page:{...outline,offset:128}});await pending;
 expect(server.client.getSnapshot().views.A.turnOutline).toBeUndefined(); await releasing;
});
it('replacement retires a queued outline refresh; the old reply cannot retire new authority demand',async()=>{
 await ready();server.held.add('session/turns');
 const oldWork=server.client.readTurns('A'),old=await server.waitFor('session/turns',2);
 await server.client.refreshTurns('A');
 await server.client.release('A'); await server.client.attach('A');
 const newWork=server.client.readTurns('A'),fresh=await server.waitFor('session/turns',3);
 await server.client.refreshTurns('A');
 server.socket.success(old,{type:'conversation_turns',page:{...outline,cut:{...cut,journal:'599'}}});await oldWork;
 expect(server.client.getSnapshot().views.A.turnOutline?.loading).toBe(true);
 server.socket.success(fresh,{type:'conversation_turns',page:outline});await newWork;
 const demanded=await server.waitFor('session/turns',4);
 await new Promise<void>(resolve=>{
  const unsubscribe=server.client.subscribe(()=>{if(server.client.getSnapshot().views.A.turnOutline?.page?.cut.journal==='664'){unsubscribe();resolve();}});
  server.socket.success(demanded,{type:'conversation_turns',page:{...outline,cut:{...cut,journal:'664'}}});
 });
 expect(server.client.getSnapshot().views.A.turnOutline?.page?.cut.journal).toBe('664');
 expect(server.requests.filter(row=>row.request.method==='session/turns')).toHaveLength(4);
});
it.each(['byte bound','entry bound','foreign cut'] as const)('%s rejects a malformed window without replacing presentation',async failure=>{
 await ready();const before=server.client.getSnapshot().views.A.history;
 const work=server.client.navigateTurn('A',{turn:turn(1),cut}),request=await server.waitForWindow(1);
 const entries=failure==='entry bound'?Array.from({length:65},(_,i)=>entry(i+1)):[entry(1)];
 if(failure==='byte bound'&&entries[0].item.type==='message'&&entries[0].item.message.role==='assistant')entries[0].item.message.content=[{type:'text',text:'x'.repeat(HISTORY_PAGE_MAX_BYTES)}];
 server.socket.success(request,{type: 'session_history', conversation_id: 'conversation-A',window:{cut:failure==='foreign cut'?{...cut,mutation_revision:'1'}:cut,page:{entries},target:turn(1).id,target_cursor:'1'}});
 expect(await work).toBe(false);expect(reads()).toHaveLength(1);expect(server.client.getSnapshot().views.A.history).toBe(before);
 if(failure==='byte bound'){expect(server.client.getSnapshot().connection).toBe('stale');expect(server.client.getSnapshot().views.A.cursor).toBe('0');}
 else expect(server.client.getSnapshot().views.A.turnNavigation?.error).toBeTruthy();
});

it('later paging moves a finite cut and returning to latest releases it',async()=>{
 await ready();const jump=server.client.navigateTurn('A',{turn:turn(1),cut});await serve(1);await jump;
 for(let n=2;n<=12;n++){const next=server.client.loadLater('A');await serve(n);await next;
  expect(cursors()!.length).toBe(n * 32);
  expect(reads().at(-1)!.request.params).toMatchObject({at:{type:'newer',cut},limit:32});}
 expect(reads()).toHaveLength(12);expect(cursors()![0]).toBe(1);expect(cursors()!.at(-1)).toBe(384);
 expect(server.client.getSnapshot().views.A.history?.page.next_cursor).toBeNull();
 server.client.returnToLatest('A');expect(reads()).toHaveLength(12);
 expect(server.client.getSnapshot().views.A.history?.window).toBeUndefined();
 expect(cursors()).toEqual(Array.from({length:32},(_,i)=>6032+i));
});

it('a failed replacement jump releases the obsolete page loading owner and allows recovery', async () => {
 await ready();const entries=cursors(),older=server.client.loadEarlier('A');
 const jump=server.client.navigateTurn('A',{turn:turn(400),cut});const request=await server.waitForWindow(2);
 server.socket.deliver({jsonrpc:'2.0',id:request.id,error:{code:-32000,message:'read failed'}});expect(await jump).toBe(false);
 expect(cursors()).toEqual(entries);expect(server.client.getSnapshot().views.A.history?.loading).toBe(false);
 await serve(1);await older;expect(cursors()).toEqual(entries);
 const retry=server.client.loadEarlier('A');await finishWindow(retry);
 expect(reads().length).toBeGreaterThanOrEqual(3);expect(cursors()![0]).toBeLessThanOrEqual(6000);
});

it('an obsolete user gesture cannot install a native window or publish its failure', async () => {
 await ready();let current=true;
 const before=server.client.getSnapshot().views.A.history;
 const work=server.client.navigateTurn('A',{turn:turn(1),cut},()=>current);
 const reply=await server.waitForWindow(1);
 current=false;server.reply(reply);expect(await work).toBe(false);
 expect(server.client.getSnapshot().views.A.history).toBe(before);
 const failed=server.client.navigateTurn('A',{turn:turn(2),cut},()=>true);
 const error=await server.waitForWindow(2);
 server.client.invalidateReading('A');
 server.socket.deliver({jsonrpc:'2.0',id:error.id,error:{code:-32000,message:'obsolete failure'}});
 expect(await failed).toBe(false);expect(server.client.getSnapshot().views.A.history).toBe(before);
 expect(server.client.getSnapshot().views.A.turnNavigation?.error).toBeUndefined();
});

for(const source of ['gesture','refresh'] as const)it(`latest unloaded navigation survives an in-flight ${source} without an unbounded queue`,async()=>{
 await ready();server.held.add('session/turns');
 server.handlers.set('session/turns',request=>{if(request.method!=='session/turns')throw Error();const offset=request.params.offset??6016;return {type:'conversation_turns',page:{...outline,offset,turns:Array.from({length:Math.min(64,6063-offset)},(_,i)=>turn(offset+i+1))}};});
 const first=source==='gesture'?server.client.navigateTurn('A',100):server.client.refreshTurns('A');
 const old=await server.waitFor('session/turns',2);
 const replaced=server.client.navigateTurn('A',150),skipped=server.client.navigateTurn('A',200),latest=server.client.navigateTurn('A',300);
 expect(await replaced).toBe(false);expect(await skipped).toBe(false);
 expect(server.requests.filter(row=>row.request.method==='session/turns')).toHaveLength(2);
 const original=server.client.getSnapshot().views.A.turnOutline?.page;
 server.reply(old);await first;
 const fresh=await server.waitFor('session/turns',3);expect(fresh.params).toMatchObject({offset:256,limit:64});
 expect(server.client.getSnapshot().views.A.turnOutline?.page).toBe(original);
 server.reply(fresh);const window=await server.waitForWindow(1);expect(window.params).toMatchObject({at:{type:'turn_ordinal',ordinal:300}});
 server.reply(window);expect(await latest).toEqual(turn(300));expect(reads()).toHaveLength(1);expect(cursors()![0]).toBe(300);
 if(source==='refresh'){const owed=await server.waitFor('session/turns',4);expect(owed.params).toMatchObject({offset:256});server.reply(owed);}
 expect(server.requests.filter(row=>row.request.method==='session/turns')).toHaveLength(source==='refresh'?4:3);
});
it('equivalent pending outline demands coalesce but only the last gesture lands',async()=>{
 await ready();server.held.add('session/turns');
 const a=server.client.navigateTurn('A',100),read=await server.waitFor('session/turns',2);
 const b=server.client.navigateTurn('A',110);
 server.socket.success(read,{type:'conversation_turns',page:{...outline,offset:64,turns:Array.from({length:64},(_,i)=>turn(i+65))}});
 expect(await a).toBe(false);await serve();expect(await b).toEqual(turn(110));
 expect(server.requests.filter(row=>row.request.method==='session/turns')).toHaveLength(2);expect(reads()).toHaveLength(1);
});
it.each(['attachment','disconnect'] as const)('%s retires both the active and deferred outline navigation',async reason=>{
 await ready();server.held.add('session/turns');
 const a=server.client.navigateTurn('A',100),old=await server.waitFor('session/turns',2),socket=server.socket;
 const b=server.client.navigateTurn('A',300);
 if(reason==='attachment'){await server.client.release('A');await server.client.attach('A');}else server.client.disconnect();
 expect(await a).toBe(false);expect(await b).toBe(false);
 const before=server.client.getSnapshot().views.A;
 socket.deliver(server.commit(old,socket));
 expect(server.client.getSnapshot().views.A.history).toBe(before.history);expect(reads()).toHaveLength(0);
 expect(server.requests.filter(row=>row.request.method==='session/turns')).toHaveLength(2);
});

it('retired user intent removes deferred outline demand without issuing its RPC',async()=>{
 await ready();server.held.add('session/turns');
 const refresh=server.client.refreshTurns('A'),old=await server.waitFor('session/turns',2);
 let current=true;const jump=server.client.navigateTurn('A',300,()=>current);
 current=false;server.client.invalidateReading('A');
 const before=server.client.getSnapshot().views.A.history;
 server.reply(old);await refresh;expect(await jump).toBe(false);
 expect(server.requests.filter(row=>row.request.method==='session/turns')).toHaveLength(2);
 expect(reads()).toHaveLength(0);expect(server.client.getSnapshot().views.A.history).toBe(before);
});
it('failed latest outline settles its pending mark without replacing history or navigating',async()=>{
 await ready();server.held.add('session/turns');
 const before=server.client.getSnapshot().views.A.history,work=server.client.navigateTurn('A',300);
 const read=await server.waitFor('session/turns',2);
 server.socket.deliver({jsonrpc:'2.0',id:read.id,error:{code:-32000,message:'outline unavailable'}});
 expect(await work).toBe(false);expect(server.client.getSnapshot().views.A.history).toBe(before);
 expect(server.client.getSnapshot().views.A.turnOutline?.error).toContain('outline unavailable');
 expect(server.client.getSnapshot().views.A.turnNavigation?.pending).toBeUndefined();expect(reads()).toHaveLength(0);
});

it.each([64,128,192])('ordinal %i stays fixed across growth into the next latest page',async ordinal=>{
 await ready();let total=ordinal;
 server.handlers.set('session/turns',request=>{
  if(request.method!=='session/turns')throw Error();
  const offset=request.params.offset??Math.floor((total-1)/64)*64;
  return {type:'conversation_turns',page:{...outline,cut:{...cut,journal:String(7000+total),transcript:String(7000+total)},total:String(total),offset,turns:Array.from({length:Math.min(64,total-offset)},(_,i)=>turn(offset+i+1))}};
 });
 await server.client.readTurns('A');server.held.add('session/turns');
 const navigation=server.client.navigateTurn('A',ordinal),held=await server.waitFor('session/turns',3);
 expect(held.params).toMatchObject({offset:ordinal-64,limit:64});
 total=ordinal+1;const resolvedCut={...cut,journal:String(7000+total),transcript:String(7000+total)};server.reply(held);
 const window=await server.waitForWindow(1);
 expect(window.params).toMatchObject({at:{type:'turn_ordinal',ordinal,cut:resolvedCut},limit:32});
 server.socket.success(window,{type: 'session_history', conversation_id: 'conversation-A',window:{cut:resolvedCut,target:turn(ordinal).id,target_cursor:String(ordinal),page:{entries:[entry(ordinal)]}}});expect(await navigation).toEqual(turn(ordinal));expect(reads()).toHaveLength(1);
 expect(cursors()![0]).toBe(ordinal);expect(server.client.getSnapshot().views.A.turnOutline?.paging).toEqual({type:'latest'});
 const refresh=server.client.refreshTurns('A'),latest=await server.waitFor('session/turns',4);
 expect(latest.params).toMatchObject({offset:null});server.reply(latest);await refresh;
 expect(server.client.getSnapshot().views.A.turnOutline?.page?.turns.map(t=>t.ordinal)).toEqual([ordinal+1]);
});

it.each(['success','failure'] as const)('canceled pending navigation preserves active automatic %s and committed paging',async outcome=>{
 await ready();server.held.add('session/turns');
 const original=server.client.getSnapshot().views.A.turnOutline!;
 const refresh=server.client.refreshTurns('A'),held=await server.waitFor('session/turns',2);
 const navigation=server.client.navigateTurn('A',300);
 expect(server.client.getSnapshot().views.A.turnOutline?.paging).toEqual(original.paging);
 server.client.invalidateReading('A');
 const page={...outline,cut:{...cut,journal:'7000'}};
 if(outcome==='success')server.socket.success(held,{type:'conversation_turns',page});
 else server.socket.deliver({jsonrpc:'2.0',id:held.id,error:{code:-32000,message:'authoritative refresh failure'}});
 await refresh;expect(await navigation).toBe(false);
 const result=server.client.getSnapshot().views.A.turnOutline!;
 expect(result.paging).toEqual(original.paging);
 if(outcome==='success'){expect(result.page).toEqual(page);expect(result.error).toBeUndefined();}
 else {expect(result.page).toBe(original.page);expect(result.error).toContain('authoritative refresh failure');}
 expect(server.requests.filter(row=>row.request.method==='session/turns')).toHaveLength(2);expect(reads()).toHaveLength(0);
 const next=server.client.refreshTurns('A'),request=await server.waitFor('session/turns',3);
 expect(request.params).toMatchObject({offset:null});server.reply(request);await next;
});

it('coalesced automatic refresh survives canceled explicit reads and pending replacements',async()=>{
 await ready();server.held.add('session/turns');
 const a=server.client.navigateTurn('A',100),held=await server.waitFor('session/turns',2);
 await server.client.refreshTurns('A');await server.client.refreshTurns('A');
 const b=server.client.navigateTurn('A',200),c=server.client.navigateTurn('A',300);
 expect(await b).toBe(false);server.client.invalidateReading('A');
 server.socket.deliver({jsonrpc:'2.0',id:held.id,error:{code:-32000,message:'obsolete explicit failure'}});
 expect(await a).toBe(false);expect(await c).toBe(false);
 const refresh=await server.waitFor('session/turns',3);expect(refresh.params).toMatchObject({offset:null});
 expect(server.client.getSnapshot().views.A.turnOutline?.error).toBeUndefined();
 expect(server.client.getSnapshot().views.A.turnOutline?.paging).toEqual({type:'latest'});
 const done=new Promise<void>(resolve=>{const stop=server.client.subscribe(()=>{if(!server.client.getSnapshot().views.A.turnOutline?.loading){stop();resolve();}});});
 server.reply(refresh);await done;
 expect(server.requests.filter(row=>row.request.method==='session/turns')).toHaveLength(3);expect(reads()).toHaveLength(0);
});

it.each(['attachment','disconnect'] as const)('%s retires active refresh, pending selection and queued refresh together',async reason=>{
 await ready();server.held.add('session/turns');
 const active=server.client.refreshTurns('A'),held=await server.waitFor('session/turns',2),socket=server.socket;
 const pending=server.client.navigateTurn('A',300);await server.client.refreshTurns('A');

 if(reason==='attachment'){await server.client.release('A');await server.client.attach('A');}
 if(reason==='disconnect')server.client.disconnect();
 await active;expect(await pending).toBe(false);const before=server.client.getSnapshot().views.A;
 socket.deliver(server.commit(held,socket));
 expect(server.client.getSnapshot().views.A.turnOutline).toBe(before.turnOutline);expect(server.client.getSnapshot().views.A.history).toBe(before.history);
 expect(server.requests.filter(row=>row.request.method==='session/turns')).toHaveLength(2);expect(reads()).toHaveLength(0);
});

it('an automatic refresh queued during pending replacement survives and uses the committed explicit page',async()=>{
 await ready();server.held.add('session/turns');
 const a=server.client.navigateTurn('A',100),first=await server.waitFor('session/turns',2);
 const b=server.client.navigateTurn('A',200);await server.client.refreshTurns('A');
 const c=server.client.navigateTurn('A',300);expect(await b).toBe(false);
 server.reply(first);expect(await a).toBe(false);
 const selected=await server.waitFor('session/turns',3);expect(selected.params).toMatchObject({offset:256});
 server.socket.success(selected,{type:'conversation_turns',page:{...outline,offset:256,turns:Array.from({length:64},(_,i)=>turn(257+i))}});
 const owed=await server.waitFor('session/turns',4);expect(owed.params).toMatchObject({offset:256});
 await serve();expect(await c).toEqual(turn(300));expect(reads()).toHaveLength(1);
 server.reply(owed);expect(server.requests.filter(row=>row.request.method==='session/turns')).toHaveLength(4);
});

it('a genuinely missing ordinal reports unavailability without a transcript read',async()=>{
 await ready();server.held.add('session/turns');
 const work=server.client.navigateTurn('A',128),held=await server.waitFor('session/turns',2);
 server.socket.success(held,{type:'conversation_turns',page:{...outline,total:"64",offset:0,turns:outline.turns}});
 expect(await work).toBe(false);expect(reads()).toHaveLength(0);
 expect(server.client.getSnapshot().views.A.turnNavigation?.error).toBe('This Turn is no longer in the native outline.');
});

for (const outcome of ['complete', 'leave', 'navigate', 'error', 'growth'] as const) it(`a disposable outline preview preserves committed reading: ${outcome}`, async () => {
 await ready(); let total=128;
 server.handlers.set('session/turns', request => {
  if(request.method!=='session/turns') throw new Error('outline method');
  const offset=request.params.offset??Math.floor((total-1)/64)*64;
  return {type:'conversation_turns',page:{cut:{...cut,journal:String(6063+total-128)},offset,total:String(total),turns:Array.from({length:Math.min(64,total-offset)},(_,i)=>turn(offset+i+1))}};
 });
 await server.client.refreshTurns('A');
 const before=server.client.getSnapshot().views.A;
 server.held.add('session/turns'); let current=true;
 const count=server.requests.filter(row=>row.request.method==='session/turns').length;
 const preview=server.client.previewTurns('A',0,()=>current);
 const held=await server.waitFor('session/turns',count+1), reply=server.commit(held);
 expect(server.client.getSnapshot().views.A.turnOutline).toBe(before.turnOutline);
 if(outcome==='leave') current=false;
 if(outcome==='navigate') {
  const latest=turn(128);
  const navigation=server.client.navigateTurn('A',{turn:latest,cut:before.turnOutline!.page!.cut});
  await serve(); expect(await navigation).toEqual(latest);
 }
 if(outcome==='growth') { total=129; await server.client.refreshTurns('A'); }
 if(outcome==='error') server.socket.deliver({jsonrpc:'2.0',id:held.id,error:{code:-32000,message:'obsolete preview error'}});
 else server.socket.deliver(reply);
 const result=await preview;
 expect(result?.offset).toBe(outcome==='leave'||outcome==='navigate'||outcome==='error'?undefined:0);
 const after=server.client.getSnapshot().views.A;
 expect(after.turnOutline?.paging).toEqual({type:'latest'});
 expect(after.turnOutline?.error).toBeUndefined();
 if(outcome!=='navigate') expect(after.history).toBe(before.history);
 if(outcome!=='growth') expect(after.turnOutline?.page).toBe(before.turnOutline?.page);
 total=129;
 const refresh=server.client.refreshTurns('A');
 const next=await server.waitFor('session/turns',count+2);
 expect(next.params).toMatchObject({offset:null});
 const published=new Promise<void>(resolve=>{const stop=server.client.subscribe(()=>{if(server.client.getSnapshot().views.A.turnOutline?.page?.turns.at(-1)?.ordinal===129){stop();resolve();}});});
 server.reply(next); await refresh; await published;
 expect(server.client.getSnapshot().views.A.turnOutline?.page?.turns.at(-1)?.ordinal).toBe(129);
});

it('explicit navigation can acquire the matching in-flight preview without a duplicate outline RPC', async()=>{
 await ready(); server.held.add('session/turns');
 const preview=server.client.previewTurns('A',64,()=>true);
 const held=await server.waitFor('session/turns',2);
 const navigate=server.client.navigateTurn('A',100);
 expect(server.requests.filter(row=>row.request.method==='session/turns')).toHaveLength(2);
 server.socket.success(held,{type:'conversation_turns',page:{...outline,offset:64,turns:Array.from({length:64},(_,i)=>turn(65+i))}});
 await serve(); expect(await navigate).toEqual(turn(100)); await preview;
 expect(server.client.getSnapshot().views.A.turnOutline?.paging).toEqual({type:'page',offset:64});
 expect(server.requests.filter(row=>row.request.method==='session/turns')).toHaveLength(2);
});

it.each(['owned','released'] as const)('a selected inherited Turn retains its original outline cut after replacement and respects %s ownership',async disposition=>{
 await ready();
 const source={type:'inherited' as const,kind:'turn' as const,ordinal:0,domain:'transcript.turns.0.identity',encoded_bytes:9000};
 const selected={turn:{...turn(1),id:{conversation_id:'original-parent-owner',attempt_id:null,attempt_id_source:source}},cut};
 const replacementCut={...cut,journal:'7000',transcript:'7000'};
 server.handlers.set('session/turns',()=>({type:'conversation_turns',page:{...outline,cut:replacementCut}}));
 await server.client.readTurns('A');expect(server.client.getSnapshot().views.A.turnOutline!.page!.cut).toEqual(replacementCut);
 const work=server.client.navigateTurn('A',selected),request=await server.waitForWindow(1);
 expect(request.params).toMatchObject({session_id:'A',node_id:'node-A',at:{type:'turn_ordinal',ordinal:1,cut},limit:32});
 const row={...entry(1),turn_process:{...owner(1),...selected.turn.id}};
 if(disposition==='released')await server.client.release('A');
 const before=server.client.getSnapshot().views.A.history;
 server.socket.success(request,{type: 'session_history', conversation_id: 'conversation-A',window:{cut,target:selected.turn.id,target_cursor:'1',page:{entries:[row]}}});
 if(disposition==='owned'){expect(await work).toEqual(selected.turn);expect(server.client.getSnapshot().views.A.history!.window!.cut).toEqual(cut);}
 else{expect(await work).toBe(false);expect(server.client.getSnapshot().views.A.history).toBe(before);}
});

it('an exact oversized directory count preserves its source facts and reports unavailable geometry without retrying or clamping',async()=>{
 await ready();const page={...outline,total:'18446744073709551615'};
 server.handlers.set('session/turns',()=>({type:'conversation_turns',page}));
 const before=server.requests.filter(row=>row.request.method==='session/turns').length;
 expect(await server.client.readTurns('A')).toBeUndefined();
 const view=server.client.getSnapshot().views.A;
 expect(view.turnOutline!.page).toEqual(page);
 expect(view.turnOutline!.error).toContain(page.total);
 expect(view.turnOutline!.loading).toBe(false);
 expect(server.requests.filter(row=>row.request.method==='session/turns')).toHaveLength(before+1);
 expect(reads()).toHaveLength(0);expect(view.attachment).toBe('attached');
});

it('an older page resolving late retains live rows admitted while it was in flight',async()=>{
 server=new Server();
 server.snapshots.set('A',{...snapshot(),transcript:{entries:Array.from({length:8},(_,i)=>entry(3+i)),next_cursor:'3'}});
 await server.attached('A');
 server.handlers.set('session/history',request=>{
  if(request.method!=='session/history'||request.params.at.type!=='older')throw new Error('Expected bounded older read');
  const before=Number(request.params.at.before),start=Math.max(1,before-Number(request.params.limit));
  return {type: 'session_history', conversation_id: 'conversation-A',window:{cut,page:{entries:Array.from({length:before-start},(_,i)=>entry(start+i)),next_cursor:start>1?String(start):null}}};
 });
 server.held.add('session/history');
 const work=server.client.loadEarlier('A');
 const held=await server.waitForWindow(1);
 await server.update('A',{...snapshot(),transcript:{entries:Array.from({length:8},(_,i)=>entry(12+i)),next_cursor:'12'}});
 await server.update('A',{...snapshot(),transcript:{entries:Array.from({length:8},(_,i)=>entry(13+i)),next_cursor:'13'}});
 expect(cursors()).toEqual([3,4,5,6,7,8,9,10,12,13,14,15,16,17,18,19,20]);
 server.socket.success(held,{type: 'session_history', conversation_id: 'conversation-A',window:{cut:{...cut,transcript:'10'},page:{entries:[entry(1),entry(2)],next_cursor:null}}});
 await work;
 expect(cursors()).toEqual([1,2,3,4,5,6,7,8,9,10,12,13,14,15,16,17,18,19,20]);
 expect(server.client.getSnapshot().views.A.history?.page.next_cursor).toBe('12');
 server.held.delete('session/history');
 await server.client.loadEarlier('A');
 expect(cursors()).toEqual(Array.from({length:20},(_,i)=>i+1));
 expect(server.client.getSnapshot().views.A.history?.page.next_cursor).toBeNull();
});

it('a held read cannot clear a gap the live head opened while it was in flight',async()=>{
 server=new Server();
 server.snapshots.set('A',{...snapshot(),transcript:{entries:Array.from({length:8},(_,i)=>entry(3+i)),next_cursor:'3'}});
 await server.attached('A');
 server.held.add('session/history');
 const work=server.client.loadEarlier('A');
 const held=await server.waitForWindow(1);
 await server.update('A',{...snapshot(),transcript:{entries:Array.from({length:8},(_,i)=>entry(12+i)),next_cursor:'12'}});
 server.socket.success(held,{type: 'session_history', conversation_id: 'conversation-A',window:{cut:{...cut,transcript:'10'},page:{entries:[entry(1),entry(2)],next_cursor:null}}});
 await work;
 expect(cursors()).toEqual([1,2,3,4,5,6,7,8,9,10,12,13,14,15,16,17,18,19]);
 expect(server.client.getSnapshot().views.A.history?.page.next_cursor).toBe('12');
});

const olderHistory = (target: Server) => target.handlers.set('session/history', request => {
 if(request.method!=='session/history'||request.params.at.type!=='older')throw new Error('Expected bounded older read');
 const before=Number(request.params.at.before),start=Math.max(1,before-Number(request.params.limit));
 return {type: 'session_history', conversation_id: 'conversation-A',window:{cut,page:{entries:Array.from({length:before-start},(_,i)=>entry(start+i)),next_cursor:start>1?String(start):null}}};
});

it('a retained cache still fills the slide gap when hydration is re-judged',async()=>{
 server=new Server();
 server.snapshots.set('A',{...snapshot(),transcript:{entries:Array.from({length:8},(_,i)=>entry(120+i)),next_cursor:'120'}});
 await server.attached('A');olderHistory(server);
 await server.client.loadInitialHistory('A');
 expect(cursors()).toEqual(Array.from({length:72},(_,i)=>56+i));
 await server.update('A',{...snapshot(),transcript:{entries:Array.from({length:8},(_,i)=>entry(160+i)),next_cursor:'160'}});
 expect(server.client.getSnapshot().views.A.history?.page.next_cursor).toBe('56');
 const before=reads().length;
 await server.client.loadInitialHistory('A');
 expect(reads().slice(before).map(row=>row.request.params)).toMatchObject([{at:{type:'older',before:'160'}},{at:{type:'older',before:'128',cut}}]);
 expect(cursors()).toEqual(Array.from({length:112},(_,i)=>56+i));
});

it('an already-bottomed cache refills the slide gap without re-reading below the bottom',async()=>{
 server=new Server();
 server.snapshots.set('A',{...snapshot(),transcript:{entries:Array.from({length:64},(_,i)=>entry(i+1)),next_cursor:null}});
 await server.attached('A');olderHistory(server);
 await server.update('A',{...snapshot(),transcript:{entries:Array.from({length:8},(_,i)=>entry(193+i)),next_cursor:'193'}});
 expect(server.client.getSnapshot().views.A.history?.page.next_cursor).toBe('193');
 await server.client.loadInitialHistory('A');
 expect(cursors()).toEqual(Array.from({length:200},(_,i)=>i+1));
 const befores=reads().map(row=>(row.request.params as {at:{before:string}}).at.before);
 expect(befores).not.toContain('1');
 expect(server.client.getSnapshot().views.A.history?.page.next_cursor).toBeNull();
});

it('a slide during an in-flight hydration read is owed a re-judgement at settle',async()=>{
 server=new Server();
 server.snapshots.set('A',{...snapshot(),transcript:{entries:Array.from({length:8},(_,i)=>entry(120+i)),next_cursor:'120'}});
 await server.attached('A');olderHistory(server);
 server.held.add('session/history');
 const work=server.client.loadInitialHistory('A');
 await server.waitForWindow(1);
 await server.update('A',{...snapshot(),transcript:{entries:Array.from({length:8},(_,i)=>entry(160+i)),next_cursor:'160'}});
 const rejudged=server.client.loadInitialHistory('A');
 for(let n=1;n<=4;n++)server.reply(await server.waitForWindow(n));
 await work;await rejudged;
 expect(cursors()).toEqual(Array.from({length:112},(_,i)=>56+i));
 expect(server.client.getSnapshot().views.A.history?.page.next_cursor).toBe('56');
});

it('automatic hydration preserves a held message jump', async () => {
  await ready();
  const jump = server.client.navigateMessage('A', 'm530');
  await server.waitForWindow(1);
  await server.client.loadInitialHistory('A');
  await serve();
  expect(await jump).toBe(true);
  expect(cursors()?.[0]).toBe(530);
  expect(reads()).toHaveLength(1);
});

it('the final free page fills a visible gap before walking below the retained history', async () => {
  server = new Server();
  server.snapshots.set('A', { ...snapshot(), transcript: { entries: Array.from({ length: 448 }, (_, i) => entry(133 + i)), next_cursor: '133' } });
  await server.attached('A');
  olderHistory(server);
  await server.update('A', { ...snapshot(), transcript: { entries: Array.from({ length: 32 }, (_, i) => entry(613 + i)), next_cursor: '613' } });
  await server.client.loadInitialHistory('A');
  expect(reads().map(row => row.request.params)).toMatchObject([{ at: { before: '613' } }, { at: { before: '581', cut } }]);
  expect(cursors()).toEqual(Array.from({ length: 512 }, (_, i) => 133 + i));
  expect(server.client.getSnapshot().views.A.history?.page.next_cursor).toBe('133');
});

it.each(['hidden', 'reconnect'])('keeps a reading window on the same branch after %s', async mode => {
  await ready();
  const jump = server.client.navigateTurn('A', { turn: turn(1), cut });
  await serve();
  await jump;
  expect(cursors()?.[0]).toBe(1);
  server.held.delete('session/history');
  if (mode === 'hidden') await server.client.focusSession('B');
  else {
    await server.client.disconnect();
    await server.connect();
  }
  await server.client.attach('A');
  expect(cursors()?.[0]).toBe(1);
  expect(server.client.getSnapshot().views.A.history?.window?.target_cursor).toBe('1');
  expect(reads()).toHaveLength(1);
});

it('reselects the trace record from the fresh view on refocus', async () => {
  server = new Server();
  server.snapshots.set('A', { ...snapshot(), trace: { records: [traceRecord(10), traceRecord(11)] } });
  await server.attached('A');
  server.client.selectTrace('A', 'trace:10');
  await server.client.focusSession('B');
  await server.client.attach('A');
  const trace = server.client.getSnapshot().views.A.trace!;
  expect(trace.selection).toBe(trace.page.records.find(row => row.id === 'trace:10'));
  expect(trace.selection?.id).toBe('trace:10');
});

it('restores the visible message after the hidden transcript cache evicts its page', async () => {
  await ready();
  const jump = server.client.navigateTurn('A', { turn: turn(1), cut });
  await serve();
  await jump;
  await server.client.focusSession('B');
  server.client['recentHistory'].clear();
  server.held.delete('session/history');
  await server.client.attach('A');
  await vi.waitFor(() => expect(cursors()?.[0]).toBe(1));
  expect(server.requests.filter(({ request }) =>
    request.method === 'session/history' && request.params.at.type === 'message'
  )).toHaveLength(1);
});

it.each(['hidden', 'reconnect'])('reselects an earlier trace after the tail moves while %s', async mode => {
  server = new Server();
  server.snapshots.set('A', { ...snapshot(), trace: { records: [traceRecord(10), traceRecord(11)] } });
  await server.attached('A');
  server.client.selectTrace('A', 'trace:10');
  if (mode === 'hidden') await server.client.focusSession('B');
  else {
    await server.client.disconnect();
    await server.connect();
  }
  server.snapshots.set('A', { ...snapshot(), trace: { records: [traceRecord(11), traceRecord(12)], next_cursor: 'trace:11' } });
  server.handlers.set('session/trace', request => ({
    type: 'trace', refreshed: traceRefreshed(request),
    page: { read_cut: checkpoint(snapshot()).read_cut, records: [traceRecord(10)] },
  }));
  await server.client.attach('A');
  await server.client.loadEarlierTrace('A');
  expect(server.client.getSnapshot().views.A.trace?.selection?.id).toBe('trace:10');
});

it('keeps an evicted bookmark if the user switches away during restoration', async () => {
  await ready();
  const jump = server.client.navigateTurn('A', { turn: turn(1), cut });
  await serve();
  await jump;
  await server.client.focusSession('B');
  server.client['recentHistory'].clear();
  await server.client.attach('A');
  const restore = await server.waitForWindow(2);
  await server.client.focusSession('B');
  server.reply(restore);
  server.held.delete('session/history');
  await server.client.attach('A');
  await vi.waitFor(() => expect(cursors()?.[0]).toBe(1));
});

it('observed turns use the selected node and exact outline cut, retain the tail and reject revoked jumps without resuming', async () => {
  server = new Server();
  await server.connect();
  server.idleHistory.add('A');
  const source_cut = { read: cut, ledger_through: '0', transcript_total: '0', surface_revision: '0', inherited_through: '0' };
  server.handlers.set('session/turns', () => ({ type: 'conversation_turns', page: outline }));
  server.handlers.set('session/history', request => {
    if (request.method !== 'session/history') throw Error('Expected history read');
    const at = request.params.at;
    const n = at.type === 'turn_ordinal' ? at.ordinal : 6063;
    return { type: 'session_history', conversation_id: cut.conversation_id, window: { cut,
      target: turn(n).id, target_cursor: String(n), page: { source_cut, entries: [entry(n)], next_cursor: null } } };
  });
  await server.client.browseHistory('A', () => true);
  const preview = () => server.client.getSnapshot().views.A.preview;
  await vi.waitFor(() => expect(preview()?.history.loading).toBe(false));
  expect(await server.client.refreshTurns('A')).toEqual(outline);
  expect(await server.client.navigateTurn('A', 1)).toEqual(turn(1));
  expect((await server.waitFor('session/history', 2)).params).toMatchObject({ node_id: 'node-A', at: { type: 'turn_ordinal', ordinal: 1, cut }, limit: 32 });
  expect(preview()?.history.page.entries).toEqual([entry(1)]);
  expect(preview()?.tail?.entries).toEqual([entry(6063)]);
  let authorized = true;
  server.client.setSessionAdmission(async (_id, current) => ({ current: () => authorized && current(), validate: async () => authorized }));
  server.held.add('session/history');
  const jump = server.client.navigateTurn('A', { turn: turn(2), cut });
  const request = await server.waitFor('session/history', 3);
  authorized = false;
  server.reply(request);
  expect(await jump).toBe(false);
  expect(preview()?.history.page.entries).toEqual([entry(1)]);
  server.held.delete('session/history');
  authorized = true;
  server.client.returnToLatest('A');
  expect(preview()?.history.page.entries).toEqual([entry(6063)]);
  expect(server.requests.filter(row => row.request.method === 'session/history')).toHaveLength(3);
  expect(server.requests.filter(row => row.request.method === 'thread/resume')).toEqual([]);
});

it.each(['latest', 'jump'])('the last navigation wins a race with an older observed page (%s)', async last => {
  server = new Server();
  await server.connect();
  server.idleHistory.add('A');
  server.handlers.set('session/historyPage', () => ({ type: 'checkpoint_page', page: domainReceipt('projections', []).page }));
  let read = cut;
  server.handlers.set('session/history', request => {
    if (request.method !== 'session/history') throw Error('Expected history read');
    const { at } = request.params;
    const n = at.type === 'turn_ordinal' ? at.ordinal : at.type === 'newer' ? 2 : 6063;
    const source_cut = { read, inherited_through: '0', ledger_through: '0', surface_revision: '0', transcript_total: '0' };
    return { type: 'session_history', conversation_id: cut.conversation_id, window: { cut: read, target: turn(n).id, target_cursor: String(n),
      newer_cursor: at.type === 'turn_ordinal' ? '1' : null, page: { source_cut, entries: [entry(n)], next_cursor: null } } };
  });
  const preview = () => server.client.getSnapshot().views.A.preview;
  await server.client.browseHistory('A', () => true);
  await vi.waitFor(() => expect(preview()?.history.loading).toBe(false));
  read = { ...cut, mutation_revision: '1' };
  expect(await server.client.navigateTurn('A', { turn: turn(1), cut: read })).toEqual(turn(1));
  expect(preview()?.tail).toBeUndefined();
  server.held.add('session/history');
  const pending = last === 'latest' ? server.client.loadLaterPreview('A') : server.client.returnToLatest('A');
  const late = await server.waitFor('session/history', 3);
  expect(late.params).toMatchObject({ at: { type: last === 'latest' ? 'newer' : 'latest' } });
  server.held.delete('session/history');
  if (last === 'latest') server.client.returnToLatest('A');
  else expect(await server.client.navigateTurn('A', { turn: turn(2), cut: read })).toEqual(turn(2));
  const expected = [entry(last === 'latest' ? 6063 : 2)];
  await vi.waitFor(() => expect(preview()?.history.page.entries).toEqual(expected));
  server.reply(late);
  await pending;
  expect(preview()?.history.page.entries).toEqual(expected);
  expect(server.requests.some(row => row.request.method === 'thread/resume')).toBe(false);
});
