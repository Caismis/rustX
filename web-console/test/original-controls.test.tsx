import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { ForegroundToolExecution } from '../../protocol/app-server/v110';
import { JournalSourceProvider } from '../src/app/agent/ObservationSource';
import { Tool } from '../src/app/agent/Tool';
import { CopyMessage } from '../src/app/agent/TurnTail';
import type { AppServerClient } from '../src/client/app-server';
import { streamRef } from '../../protocol/app-server/test-support/stream';
import { checkpoint, snapshot } from './fixture';

afterEach(cleanup);
function fixture(code: boolean) {
  const cut = checkpoint(snapshot()).read_cut;
  const delta = 'x'.repeat(131072) + 'final bytes';
  const content_ref: import('../../protocol/app-server/v110').ContentRef = {
    conversation_id: cut.conversation_id, representation: 'utf8_text' as const, content_revision: 1, readable_end: delta.length,
    source: {type:'canonical_message_block' as const, component:'payload' as const, locator:{type:'by_message_id' as const,message_id:'msg'}, block_index:0},
  };
  const binding: import('../../protocol/app-server/v110').ContentBinding = {path:['state','arguments'],content_ref,deferred:true};
  const readContent = vi.fn(async (_target, _agent, _ref, offset: number) => {
    const end = Math.min(offset + 65536, delta.length);
    return { content_ref, offset, end_offset:end, readable_end:delta.length, complete:end === delta.length,
      next_offset:end === delta.length ? null : end, data_base64:btoa(delta.slice(offset,end)) };
  });
  const tool: ForegroundToolExecution = {
    block_index:0, call_id:'call', tool_id:code ? 'tool-codemode' : 'tool-read', name:code ? 'codemode' : 'read',
    message_id:'msg', assembly_complete:true, committed_result_deferred:code,
    occurrence:{locator:{type:'by_message_id',message_id:'msg'},block_index:0},
    state:{type:'assembled',arguments:code ? '{"code":"return 1"}' : ''},
    committed_result:{status:{type:'success'},duration_ms:'1',content:[]},
  };
  const request = vi.fn(async ({method,params:{domain,offset,content_ref:reference}}) => {
    if (method === 'session/traceContentRead') return {chunk:await readContent(null,null,reference,offset)};
    expect(method).toBe('session/tracePage');
    const page = {domain, read_cut:cut, cursor:cut.through};
    if (domain.endsWith('.tools')) return {page:{...page,total:'1',items:[{offset:'0',value:tool,content:[binding]}],
      collections:[{domain:'messages.ledger:2.blocks',total:'33',loaded:'0',revision:'1'}]}};
    if (!domain.endsWith('.blocks')) return {page:{...page,total:'1',items:[{offset:'0',value:{}}]}};
    return {page:{...page,total:'33',next_offset:offset ? null : '32',items:Array.from({length:offset ? 1 : 32}, (_,i) => ({
      offset:String(offset+i), identity:'text', content:offset+i ? [] : [binding],value:{text:`result-${offset+i}`},
    }))}};
  });
  const source = {client:{request,reads:{readContent}} as unknown as AppServerClient,
    target:{runtime_incarnation:'r',attachment_id:'one',node_id: 'node_00000000-0000-7000-8000-000000000001', session_id:'A',conversation_id:cut.conversation_id},cut:()=>cut,owned:()=>true,
    content:[binding],messages:[{role:'assistant' as const,id:'msg',content:[{type:'text' as const,text:''}]}]};
  return { source, tool, readContent };
}

it.each(['input','copy'])('opens a byte viewer for large %s without loading the whole original', async kind => {
  const {source,tool,readContent} = fixture(false);
  render(<JournalSourceProvider source={source} messages={source.messages} content={source.content}>{kind === 'copy' ? <CopyMessage text="" messageId="msg"/> : <Tool tool={tool}/>}</JournalSourceProvider>);
  fireEvent.click(screen.getAllByRole('button')[0]!);
  fireEvent.click(await screen.findByText('→'));
  await waitFor(() => expect(document.body.textContent).toContain('65536–131072'));
  fireEvent.click(screen.getByText('→'));
  expect(await screen.findByText('final bytes')).toBeTruthy();
  expect(readContent.mock.calls[0]![3]).toBe(0);
});

it('pages Code Mode results beyond block 32 and retains the oversized block viewer', async () => {
  const {source,tool} = fixture(true);
  render(<JournalSourceProvider source={source}><Tool tool={tool}/></JournalSourceProvider>);
  fireEvent.click(screen.getByRole('button',{expanded:false}));
  fireEvent.click(screen.getByRole('button', { name: 'Source code' }));
  await waitFor(() => expect(screen.getAllByText('→')).toHaveLength(2));
  fireEvent.click(screen.getAllByText('→')[1]!);
  await waitFor(() => expect(document.body.textContent).toContain('result-32'));
  expect(document.body.textContent).not.toContain('result-31');
  fireEvent.click(screen.getByText('↤'));
  await waitFor(() => expect(document.body.textContent).toContain('result-31'));
});

it('opens each large copy block without competing for the two content slots', async () => {
  const {source,readContent} = fixture(false);
  const delta = 'x'.repeat(131073);
  const refs = [0,1,2].map(block_index => streamRef('conversation-A','a','msg',block_index,delta));
  source.content = refs.map(content_ref => ({path:['state','arguments'],content_ref,deferred:true}));
  source.messages[0]!.content = refs.map(() => ({type:'text' as const,text:''}));
  readContent.mockImplementation(async (_target,_agent,ref,offset) => ({ content_ref:ref, offset, end_offset:65536, readable_end:delta.length, complete:false, next_offset:65536, data_base64:btoa(delta.slice(0,65536)) }));
  render(<JournalSourceProvider source={source} messages={source.messages} content={source.content}><CopyMessage text="" messageId="msg"/></JournalSourceProvider>);
  fireEvent.click(screen.getByRole('button'));
  for (const [index,ref] of refs.entries()) {
    if (index) fireEvent.click(await screen.findByText('↦'));
    await waitFor(() => expect(readContent.mock.calls.map(call => call[2])).toEqual(refs.slice(0,index+1)));
    expect(readContent.mock.calls[index]![2]).toEqual(ref);
    await waitFor(() => expect(document.body.textContent).toContain('0–65536'));
    expect(screen.queryByRole('alert')).toBeNull();
  }
});
