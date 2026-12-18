import { afterEach,expect,it,vi } from 'vitest';
import { act,cleanup,render,fireEvent,waitFor } from '@testing-library/react';
import { ChangeComparison,ChangesReview } from '../src/app/components/ChangesReview';
import { ChangesReviewContext } from '../src/app/changes-review';
import { TurnChanges } from '../src/app/agent/TurnChanges';
import { AgentTranscript } from '../src/app/agent/AgentTranscript';
import { JournalSourceProvider } from '../src/app/agent/ObservationSource';
import { conversationPreferences } from '../src/app/conversation-preferences';
import { Server,snapshot,checkpoint } from './fixture';
import type { ChangesSummary,RuntimeClientSnapshot } from '../../protocol/app-server/v100';

afterEach(()=>{cleanup();conversationPreferences().update({codingView:true},false);});
const summary:ChangesSummary={offset:0,previous_offset:null,next_offset:null,files:Array.from({length:6},(_,i)=>({path:`/workspace/A/file-${i}.ts`,display:`file-${i}.ts`,added:2,deleted:1,binary:false,oversized:false})),total:6,added:12,deleted:6};
async function sourceFixture() {
  const server=new Server();await server.attached('A');
  const source={client:server.client,target:server.client.target('A')!,owned:()=>true,cut:()=>checkpoint(snapshot()).read_cut};
  server.handlers.set('conversation/changes',()=>({type:'workspace_changes',summary}));
  return {server,source};
}

it('navigates the last changes page and compares file 501 by absolute index',async()=>{
  const {server,source}=await sourceFixture();
  const page=(offset:number):ChangesSummary=>({offset,previous_offset:offset===0?null:offset-32,next_offset:offset+32<501?offset+32:null,
    total:501,added:501,deleted:0,files:Array.from({length:Math.min(32,501-offset)},(_,i)=>({...summary.files[0],path:'/workspace/A/'+(offset+i),display:'file-'+(offset+i)}))});
  server.handlers.set('conversation/changes',request=>{
    if(request.method!=='conversation/changes')throw Error('unexpected method');
    return {type:'workspace_changes',summary:page(request.params.offset)};
  });
  server.handlers.set('conversation/changeDiff',request=>{
    if(request.method!=='conversation/changeDiff')throw Error('unexpected method');
    return {type:'workspace_change_diff',comparison:{hunks:[{old_start:1,new_start:1,old_text:'',new_text:'snapshot '+request.params.index+'\n'}],binary:false,oversized:false,truncated:false}};
  });
  try {
    const request={client:server.client,target:source.target,attemptId:'attempt-1',summary:page(448),index:0,owned:source.owned};
    const ui=render(<ChangesReview request={request} visible/>);
    await ui.findByText('snapshot 448');
    fireEvent.click(ui.getByRole('button',{name:'Next page'}));
    await ui.findByText('snapshot 480');
    expect(ui.getByText('481–501 / 501')).toBeTruthy();
    fireEvent.click(ui.getByRole('button',{name:'Select a file'}));
    fireEvent.click(ui.getAllByRole('menuitem')[20]!);
    await ui.findByText('snapshot 500');
    fireEvent.click(ui.getByRole('button',{name:'Previous page'}));
    await ui.findByText('snapshot 448');
  } finally {server.client.disconnect();}
});

it('a late comparison never appears under another file after a rapid switch',async()=>{
  const {server,source}=await sourceFixture();
  try {
    server.held.add('conversation/changeDiff');
    const request={client:server.client,target:source.target,attemptId:'attempt-1',summary,index:0,owned:source.owned};
    const ui=render(<ChangeComparison request={request} index={0}/>);
    const first=await server.waitFor('conversation/changeDiff',1);
    ui.rerender(<ChangeComparison request={request} index={1}/>);
    const second=await server.waitFor('conversation/changeDiff',2);
    const comparison=(text:string)=>({type:'workspace_change_diff' as const,comparison:{hunks:[{old_start:1,new_start:1,old_text:'old\n',new_text:text}],binary:false,oversized:false,truncated:false}});
    await act(async()=>server.socket.success(second,comparison('second file\n')));
    expect(ui.getByText('second file')).toBeTruthy();
    await act(async()=>server.socket.success(first,comparison('obsolete file\n')));
    expect(ui.queryByText('obsolete file')).toBeNull();
    expect(ui.container.querySelector('[data-diff-hunk-header]')?.textContent).toBe('@@ -1,1 +1,1 @@');
  } finally {server.client.disconnect();}
});

it('replaced ownership restarts a pending comparison even for the same file identity',async()=>{
  const {server,source}=await sourceFixture();
  let firstCurrent=true;
  try {
    server.held.add('conversation/changeDiff');
    const request={client:server.client,target:source.target,attemptId:'attempt-1',summary,index:0,owned:()=>firstCurrent};
    const ui=render(<ChangeComparison request={request} index={0}/>);
    const first=await server.waitFor('conversation/changeDiff',1);
    firstCurrent=false;
    ui.rerender(<ChangeComparison request={{...request,owned:()=>true}} index={0}/>);
    const second=await server.waitFor('conversation/changeDiff',2);
    const comparison=(text:string)=>({type:'workspace_change_diff' as const,comparison:{hunks:[{old_start:1,new_start:1,old_text:'old\n',new_text:text}],binary:false,oversized:false,truncated:false}});
    await act(async()=>server.socket.success(second,comparison('current owner\n')));
    await act(async()=>server.socket.success(first,comparison('retired owner\n')));
    expect(ui.getByText('current owner')).toBeTruthy();
    expect(ui.queryByText('retired owner')).toBeNull();
  } finally {server.client.disconnect();}
});

it('a hidden row keeps its loaded comparison when it is shown again',async()=>{
  const {server,source}=await sourceFixture();
  try {
    server.held.add('conversation/changeDiff');
    const request={client:server.client,target:source.target,attemptId:'attempt-1',summary,index:0,owned:()=>true};
    const ui=render(<ChangeComparison request={request} index={0}/>);
    const first=await server.waitFor('conversation/changeDiff',1);
    await act(async()=>server.socket.success(first,{type:'workspace_change_diff' as const,comparison:{hunks:[{old_start:1,new_start:1,old_text:'old\n',new_text:'kept\n'}],binary:false,oversized:false,truncated:false}}));
    expect(ui.container.textContent).toContain('kept');
    ui.rerender(<ChangeComparison request={request} index={0} visible={false}/>);
    ui.rerender(<ChangeComparison request={request} index={0}/>);
    expect(server.requests.filter(row=>row.request.method==='conversation/changeDiff')).toHaveLength(1);
    expect(ui.container.textContent).toContain('kept');
  } finally {server.client.disconnect();}
});

it('replacing the chat owner restarts an unresolved summary under the same attachment',async()=>{
  const {server,source}=await sourceFixture();
  let firstCurrent=true;
  try {
    server.held.add('conversation/changes');
    const firstSource={...source,owned:()=>firstCurrent};
    const ui=render(<JournalSourceProvider source={firstSource}><TurnChanges attemptId="attempt-1" conversationId="conversation-A"/></JournalSourceProvider>);
    const first=await server.waitFor('conversation/changes',1);
    firstCurrent=false;
    ui.rerender(<JournalSourceProvider source={{...source,owned:()=>true}}><TurnChanges attemptId="attempt-1" conversationId="conversation-A"/></JournalSourceProvider>);
    const second=await server.waitFor('conversation/changes',2);
    await act(async()=>server.socket.success(second,{type:'workspace_changes',summary}));
    await act(async()=>server.socket.success(first,{type:'workspace_changes',summary:null}));
    expect(ui.getByText('Edited 6 files')).toBeTruthy();
  } finally {server.client.disconnect();}
});

it('renders native counts, folds at four files, opens the exact file and reads no comparison before hover',async()=>{
  const {server,source}=await sourceFixture(),open=vi.fn();
  try {
    const ui=render(<JournalSourceProvider source={source}><ChangesReviewContext value={open}><TurnChanges attemptId="attempt-1" conversationId="conversation-A"/></ChangesReviewContext></JournalSourceProvider>);
    await ui.findByText('Edited 6 files');
    expect(ui.getAllByRole('listitem')).toHaveLength(4);
    fireEvent.click(ui.getByRole('button',{name:'All 6 files'}));
    expect(ui.getAllByRole('listitem')).toHaveLength(6);
    fireEvent.click(ui.getByRole('button',{name:'View changes to file-5.ts'}));
    expect(open).toHaveBeenCalledWith(expect.objectContaining({attemptId:'attempt-1',index:5,target:source.target,summary}));
    expect(server.requests.some(row=>row.request.method==='conversation/changeDiff')).toBe(false);
  } finally {server.client.disconnect();}
});

it('keeps distinct native file indices when serialized paths and display names are identical',async()=>{
  const {server,source}=await sourceFixture(),open=vi.fn();
  const errors=vi.spyOn(console,'error').mockImplementation(()=>{});
  // Different non-UTF8 native paths can have the same lossy JSON spelling.
  const collided:ChangesSummary={offset:0,previous_offset:null,next_offset:null,files:Array.from({length:2},()=>({path:'/workspace/A/\ufffd.txt',display:'\ufffd.txt',added:1,deleted:1,binary:false,oversized:false})),total:2,added:2,deleted:2};
  const endpoints=[{old:'first original',current:'first changed'},{old:'second original',current:'second changed'}];
  server.handlers.set('conversation/changes',()=>({type:'workspace_changes',summary:collided}));
  server.handlers.set('conversation/changeDiff',request=>{
    if(request.method!=='conversation/changeDiff')throw new Error('Unexpected comparison request');
    const file=endpoints[request.params.index];
    return {type:'workspace_change_diff',comparison:{hunks:[{old_start:1,new_start:1,old_text:file.old+'\n',new_text:file.current+'\n'}],binary:false,oversized:false,truncated:false}};
  });
  try {
    const chat=render(<JournalSourceProvider source={source}><ChangesReviewContext value={open}><TurnChanges attemptId="attempt-1" conversationId="conversation-A"/></ChangesReviewContext></JournalSourceProvider>);
    await chat.findByText('Edited 2 files');
    const rows=chat.getAllByRole('button',{name:'View changes to \ufffd.txt'});
    expect(rows).toHaveLength(2);
    fireEvent.click(rows[0]);
    expect(open).toHaveBeenNthCalledWith(1,expect.objectContaining({index:0,summary:collided}));
    const review=render(<ChangesReview request={open.mock.calls[0][0]} visible/>);
    await review.findByText('first original');
    expect(review.getByText('first changed')).toBeTruthy();
    fireEvent.click(review.getByRole('button',{name:'Select a file'}));
    expect(review.getAllByRole('menuitem')).toHaveLength(2);
    fireEvent.click(review.getByRole('button',{name:'Select a file'}));
    fireEvent.click(rows[1]);
    expect(open).toHaveBeenNthCalledWith(2,expect.objectContaining({index:1,summary:collided}));
    review.rerender(<ChangesReview request={open.mock.calls[1][0]} visible/>);
    await review.findByText('second original');
    expect(review.getByText('second changed')).toBeTruthy();
    expect(review.queryByText('first changed')).toBeNull();
    fireEvent.click(review.getByRole('button',{name:'Select a file'}));
    fireEvent.click(review.getAllByRole('menuitem')[0]!);
    await review.findByText('first original');
    expect(review.getByText('first changed')).toBeTruthy();
    expect(review.queryByText('second changed')).toBeNull();
    expect(errors.mock.calls.flat().map(String).join('\n')).not.toMatch(/same key/);
  } finally {errors.mockRestore();server.client.disconnect();}
});

it('sidebar comparisons outlive a retired chat view but stop with the original attachment',async()=>{
  const {server,source}=await sourceFixture(),open=vi.fn();
  let chatCurrent=true;
  source.owned=()=>chatCurrent;
  server.handlers.set('conversation/changeDiff',()=>({type:'workspace_change_diff',comparison:{hunks:[{old_start:1,new_start:1,old_text:'old\n',new_text:'still available\n'}],binary:false,oversized:false,truncated:false}}));
  try {
    const chat=render(<JournalSourceProvider source={source}><ChangesReviewContext value={open}><TurnChanges attemptId="attempt-1" conversationId="conversation-A"/></ChangesReviewContext></JournalSourceProvider>);
    await chat.findByText('Edited 6 files');
    fireEvent.click(chat.getByRole('button',{name:'View changes to file-0.ts'}));
    const request=open.mock.calls[0][0];
    chatCurrent=false;chat.unmount();
    const sidebar=render(<ChangeComparison request={request} index={0}/>);
    await sidebar.findByText('still available');
    await act(async()=>server.client.release('A'));
    expect(sidebar.getByText('Changes from this turn are no longer available.')).toBeTruthy();
  } finally {server.client.disconnect();}
});

it('places an actual changes card after the final reply and before completed-turn actions',async()=>{
  const {server,source}=await sourceFixture();
  const state:RuntimeClientSnapshot=snapshot();
  const message={role:'assistant' as const,id:'final',content:[{type:'text' as const,text:'The implementation is complete.'}]};
  state.messages=[message];state.transcript.entries=[{cursor:'1',item:{type:'message',message},completed_response:{completed_at:'2026-10-22T05:00:00Z',closing_message_id:'final',closing_locator:{type:'by_message_id',message_id:'final'},deferred_fields:[],surface_revision:'1',origin:{conversation_id:'conversation-A',attempt_id:'attempt-1',attempt_id_source:null,closing_message_id:'final'}}}];
  try {
    const ui=render(<JournalSourceProvider source={source}><AgentTranscript snapshot={state}/></JournalSourceProvider>);
    const title=await ui.findByText('Edited 6 files'),card=title.closest('[data-changed-files]')!;
    expect(ui.getByText('The implementation is complete.').compareDocumentPosition(card)&Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(card.compareDocumentPosition(ui.getByLabelText('Completed Turn'))&Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(ui.container.querySelectorAll('[data-changed-files]')).toHaveLength(1);
  } finally {server.client.disconnect();}
});

it('absent records have no placeholder card and another conversation never borrows current changes',async()=>{
  const {server,source}=await sourceFixture();
  try {
    server.handlers.set('conversation/changes',()=>({type:'workspace_changes',summary:null}));
    const ui=render(<JournalSourceProvider source={source}><TurnChanges attemptId="gone" conversationId="conversation-A"/></JournalSourceProvider>);
    await server.waitFor('conversation/changes',1);await waitFor(()=>expect(ui.container.querySelector('[data-changed-files]')).toBeNull());
    const count=server.requests.length;
    ui.rerender(<JournalSourceProvider source={source}><TurnChanges attemptId="old" conversationId="old-conversation"/></JournalSourceProvider>);
    await waitFor(()=>expect(server.requests.length).toBe(count));
  } finally {server.client.disconnect();}
});

it('coding view and child scopes do not request or show top-level change records',async()=>{
  const {server,source}=await sourceFixture();
  try {
    conversationPreferences().update({codingView:false},false);
    const ui=render(<JournalSourceProvider source={source}><TurnChanges attemptId="attempt-1" conversationId="conversation-A"/></JournalSourceProvider>);
    expect(ui.container.querySelector('[data-changed-files]')).toBeNull();
    expect(server.requests.some(row=>row.request.method==='conversation/changes')).toBe(false);
    ui.unmount();conversationPreferences().update({codingView:true},false);
    render(<JournalSourceProvider source={{...source,agentId:'child'}}><TurnChanges attemptId="attempt-1" conversationId="conversation-A"/></JournalSourceProvider>);
    expect(server.requests.some(row=>row.request.method==='conversation/changes')).toBe(false);
  } finally {server.client.disconnect();}
});

it('a visible preview copies the admitted diff with the full path and truncation notice; full review copies it separately',async()=>{
  const {server,source}=await sourceFixture();
  const path='/workspace/A/'+ 'very-long-directory/'.repeat(12)+'配置.json';
  const changed={...summary,files:[{...summary.files[0],path,display:'配置.json'}]};
  const writeText=vi.fn().mockResolvedValue(undefined);
  const original=Object.getOwnPropertyDescriptor(navigator,'clipboard');
  Object.defineProperty(navigator,'clipboard',{configurable:true,value:{writeText}});
  server.handlers.set('conversation/changeDiff',()=>({type:'workspace_change_diff',comparison:{hunks:[{old_start:1,new_start:1,old_text:'old\n',new_text:Array.from({length:80},(_,i)=>`line ${i}`).join('\n')}],binary:false,oversized:false,truncated:true}}));
  try {
    const request={client:server.client,target:source.target,attemptId:'attempt-1',summary:changed,index:0,owned:source.owned};
    const ui=render(<ChangeComparison request={request} index={0} visible={false} preview/>);
    expect(server.requests.some(row=>row.request.method==='conversation/changeDiff')).toBe(false);
    ui.rerender(<ChangeComparison request={request} index={0} preview/>);
    await waitFor(()=>expect(ui.container.querySelector('[data-diff-line="add"]')?.textContent).toBe('1+line 0'));
    expect(ui.getAllByText(path)).toHaveLength(1);
    expect(ui.container.querySelector('[data-changes-preview-path]')?.textContent).toBe(path);
    expect(ui.queryByText('配置.json:1')).toBeNull();
    expect(ui.container.querySelector('[data-diff-line="add"]:last-child')?.textContent).toBe('80+line 79');
    fireEvent.click(ui.getByRole('button',{name:'Copy'}));
    const expected = '配置.json:1\n- old\n' + Array.from({length:80},(_,i)=>`+ line ${i}`).join('\n');
    await waitFor(()=>expect(writeText).toHaveBeenCalledWith(expected));
    expect(ui.container.querySelector('[data-changes-hover-preview]')).toBeTruthy();
    expect(ui.getByRole('button',{name:'Copied'})).toBeTruthy();
    expect(server.requests.filter(row=>row.request.method==='conversation/changeDiff')).toHaveLength(1);
    expect(ui.getByText('Only the first part of this comparison is shown.')).toBeTruthy();
    ui.rerender(<ChangeComparison request={request} index={0} split wrap/>);
    expect(ui.container.querySelector('[data-review-view="split"]')).toBeTruthy();
    expect(ui.container.querySelector('[data-review-wrap]')).toBeTruthy();
    expect(ui.getByText('Only the first part of this comparison is shown.')).toBeTruthy();
  } finally {
    if(original)Object.defineProperty(navigator,'clipboard',original);else Reflect.deleteProperty(navigator,'clipboard');
    server.client.disconnect();
  }
});

it.each([
  null,
  {hunks:[],binary:true,oversized:false,truncated:false},
  {hunks:[],binary:false,oversized:true,truncated:false},
  {hunks:[],binary:false,oversized:false,truncated:false},
  {hunks:[{old_start:1,new_start:1,old_text:'',new_text:''}],binary:false,oversized:false,truncated:false},
])('disables preview Copy when no admitted textual content is available (%j)',async comparison=>{
  const {server,source}=await sourceFixture();
  server.handlers.set('conversation/changeDiff',()=>({type:'workspace_change_diff',comparison}));
  try {
    const request={client:server.client,target:source.target,attemptId:'attempt-1',summary,index:0,owned:source.owned};
    const ui=render(<ChangeComparison request={request} index={0} preview/>);
    expect((ui.getByRole('button',{name:'Copy'}) as HTMLButtonElement).disabled).toBe(true);
    await server.waitFor('conversation/changeDiff',1);
    await waitFor(()=>expect(ui.queryByRole('status')).toBeNull());
    expect((ui.getByRole('button',{name:'Copy'}) as HTMLButtonElement).disabled).toBe(true);
  } finally {server.client.disconnect();}
});

it('preview Copy resets across file reads and never reports a refused or stale write as copied',async()=>{
  const {server,source}=await sourceFixture();
  const writeText=vi.fn();
  let finish!:()=>void;
  writeText.mockImplementationOnce(()=>Promise.reject(Error('denied'))).mockImplementationOnce(()=>new Promise<void>(resolve=>{finish=resolve;}));
  const original=Object.getOwnPropertyDescriptor(navigator,'clipboard');
  Object.defineProperty(navigator,'clipboard',{configurable:true,value:{writeText}});
  server.handlers.set('conversation/changeDiff',request=>({type:'workspace_change_diff',comparison:{hunks:[{old_start:1,new_start:1,old_text:'old\n',new_text:request.method==='conversation/changeDiff'?`file ${request.params.index}\n`:''}],binary:false,oversized:false,truncated:false}}));
  try {
    const request={client:server.client,target:source.target,attemptId:'attempt-1',summary,index:0,owned:source.owned};
    const ui=render(<ChangeComparison request={request} index={0} preview/>);
    await waitFor(()=>expect(ui.container.querySelector('[data-diff-line="add"]')?.textContent).toBe('1+file 0'));
    fireEvent.click(ui.getByRole('button',{name:'Copy'}));
    await act(async()=>{});
    expect(ui.queryByRole('button',{name:'Copied'})).toBeNull();
    fireEvent.click(ui.getByRole('button',{name:'Copy'}));
    ui.rerender(<ChangeComparison request={request} index={1} preview/>);
    await waitFor(()=>expect(ui.container.querySelector('[data-diff-line="add"]')?.textContent).toBe('1+file 1'));
    await act(async()=>finish());
    expect(ui.queryByRole('button',{name:'Copied'})).toBeNull();
    expect(ui.getByRole('button',{name:'Copy'})).toBeTruthy();
    expect(server.requests.filter(row=>row.request.method==='conversation/changeDiff')).toHaveLength(2);
  } finally {
    if(original)Object.defineProperty(navigator,'clipboard',original);else Reflect.deleteProperty(navigator,'clipboard');
    server.client.disconnect();
  }
});
