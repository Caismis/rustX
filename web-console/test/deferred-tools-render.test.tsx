import { cleanup, render, waitFor } from '@testing-library/react';
import { afterEach, expect, it } from 'vitest';
import type { ForegroundToolExecution, RuntimeClientMessageDescriptor, RuntimeClientTranscriptEntry, RuntimeClientTranscriptPage } from '../../protocol/app-server/v89';
import { AgentTranscript } from '../src/app/agent/AgentTranscript';
import { CompactionCheckpoint } from '../src/app/agent/CompactionCheckpoint';
import { deferredToolDescriptors } from '../src/bindings/deferred-tools';
import { isFinalTurnDescriptor } from '../src/bindings/turn-process';
import { JournalSourceProvider } from '../src/app/agent/ObservationSource';
import { checkpoint, projectionHead, readCut, Server, snapshot } from './fixture';
import { Tool, ToolDisclosureContext } from '../src/app/agent/Tool';

afterEach(cleanup);
it('merges live descriptor fields without erasing deferred completion facts or read frontiers', () => {
  const locator = { type: 'by_ledger_position' as const, position: 17 };
  const turn_process = { conversation_id: 'original', attempt_id: 'final', outcome: 'completed' as const, control_cursor: '20', message_count: 1, tool_call_count: 0, final_message_id_deferred: false };
  const completed_response = { origin: turn_process, closing_locator: locator, closing_message_id: null, deferred_fields: [], surface_revision: '2', completed_at: '2026-10-20T00:00:00Z' };
  const binding = (path: string, readable_end: number) => ({ path: [path], deferred: true, content_ref: { conversation_id: 'original', source: { type: 'canonical_message_block' as const, component: 'payload' as const, locator, block_index: 0 }, representation: 'utf8_text' as const, content_revision: 1, readable_end } });
  const frozen: RuntimeClientMessageDescriptor = { identity: 'final', locator, role: 'assistant', kind: 'message', block_count: '1', tool_call_count: '0', tool_calls: [{ occurrence: { locator, block_index: 0 }, block_index: 0, name: 'read', assembly_complete: true, committed_result_deferred: false, state: { type: 'running', arguments: '{}' } }], turn_process, completed_response, deliveries: { domain: 'deliveries', total: '0', items: [] }, collections: [{ domain: 'shared', total: '1', revision: '0', loaded: '0' }, { domain: 'frozen', total: '2', revision: '0', loaded: '0' }], content: [binding('shared', 1), binding('frozen', 2)] };
  const live: RuntimeClientMessageDescriptor = { locator, role: 'user', kind: 'current', block_count: '3', tool_call_count: '4', tool_calls: [], turn_process: null, completed_response: null, collections: [{ domain: 'shared', total: '3', revision: '1', loaded: '1' }, { domain: 'live', total: '4', revision: '1', loaded: '0' }], content: [binding('shared', 3), binding('live', 4)] };
  const added = { ...live, locator: { type: 'by_ledger_position' as const, position: 18 } };
  const rows = deferredToolDescriptors([live, added], { entries: [], deferred_entries: [{ offset: '20', identity: 'final', value: frozen, content: [], deferred: true }] }, [], false);
  expect.soft(rows[0]?.turn_process).toBe(turn_process);
  expect.soft(rows[0]?.completed_response).toBe(completed_response);
  expect.soft(rows[0]?.identity).toBe('final');
  expect.soft(rows[0]?.deliveries).toBe(frozen.deliveries);
  expect.soft(rows[0]).toMatchObject({ role: 'user', kind: 'current', block_count: '3', tool_call_count: '4', tool_calls: live.tool_calls });
  expect.soft(rows[0]?.collections).toEqual([live.collections[0], frozen.collections[1], live.collections[1]]);
  expect.soft(rows[0]?.content).toEqual([live.content[0], frozen.content[1], live.content[1]]);
  expect(rows[1]).toBe(added);
});

it('cold remounts a deferred final response with its body, latest tail and following checkpoint', async () => {
  const server = new Server(); await server.attached('A');
  try {
    const base = snapshot(), cut = server.client.getSnapshot().views.A.checkpoint!.read_cut;
    const locator = { type: 'by_ledger_position' as const, position: 17 };
    const owner = { conversation_id: base.conversation_id, attempt_id: 'newer', outcome: 'completed' as const, control_cursor: '20', message_count: 1, tool_call_count: 0, final_message_id: null, final_message_locator: locator, final_message_id_deferred: false };
    const completed_response = { origin: owner, closing_locator: locator, closing_message_id: null, deferred_fields: [], surface_revision: '2', completed_at: '2026-10-20T00:00:00Z' };
    const descriptor: RuntimeClientMessageDescriptor = { locator, role: 'assistant', kind: 'message', block_count: '1', tool_call_count: '0', tool_calls: [], turn_process: owner, completed_response, content: [], collections: [{ domain: 'messages.ledger:17.blocks', total: '1', revision: '0', loaded: '0' }] };
    const earlier: RuntimeClientTranscriptEntry = { cursor: '10', item: { type: 'message', message: { role: 'assistant', id: 'earlier', content: [{ type: 'text', text: 'Earlier answer' }] } }, completed_response: { ...completed_response, origin: { conversation_id: base.conversation_id, attempt_id: 'earlier' }, closing_locator: { type: 'by_message_id', message_id: 'earlier' }, closing_message_id: 'earlier' } };
    const head = { ...projectionHead('Deferred checkpoint'), checkpoint_id: '1', activation_id: '1', transcript_anchor: '20' };
    server.handlers.set('conversation/checkpointPage', request => {
      if (request.method !== 'conversation/checkpointPage' || request.params.domain !== 'messages.ledger:17.blocks') throw Error('Deferred final blocks');
      return { type: 'checkpoint_page', page: { domain: request.params.domain, read_cut: cut, cursor: cut.revision, total: '1', items: [{ offset: '0', identity: 'text', value: { type: 'text', text: 'Deferred final answer' }, deferred: false, content: [] }], collections: [], next_offset: null } };
    });
    const view = () => <JournalSourceProvider source={{ client: server.client, target: server.target('A'), cut: () => cut, owned: () => true }}><AgentTranscript snapshot={{ ...base, transcript: { entries: [earlier], deferred_entries: [{ offset: '20', identity: 'native-ledger:17', value: descriptor, content: [], deferred: true }] }, message_descriptors: [{ ...descriptor, turn_process: null, completed_response: null }] }} compactions={[{ head, content: <CompactionCheckpoint head={head}/> }]}/></JournalSourceProvider>;
    for (let mount = 0; mount < 2; mount++) {
      const ui = render(view());
      await ui.findByText('Deferred final answer');
      const tail = ui.container.querySelector('[data-turn-tail=\'["conversation-A","newer"]\']');
      const oldTail = ui.container.querySelector('[data-turn-tail=\'["conversation-A","earlier"]\']');
      const checkpoint = ui.container.querySelector('[data-compaction-checkpoint="1"]');
      expect.soft(tail?.getAttribute('data-response-reveal')).toBe('always');
      expect.soft(oldTail?.getAttribute('data-response-reveal')).toBe('hover');
      expect.soft(ui.container.querySelector('[data-chat-anchor-key="message:earlier"]')?.getAttribute('data-response-reveal')).toBe('hover');
      expect.soft(checkpoint).not.toBeNull();
      if (tail && checkpoint) expect.soft(tail.compareDocumentPosition(checkpoint) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
      ui.unmount();
    }
  } finally { server.client.dispose(); }
});

it('a remounted expanded Tool rehydrates its deferred arguments without another toggle', async () => {
  const server = new Server(); await server.attached('A');
  try {
    const cut = server.client.getSnapshot().views.A.checkpoint!.read_cut;
    const tool: ForegroundToolExecution = { occurrence: { locator: { type: 'by_message_id', message_id: 'm' }, block_index: 0 }, message_id: 'm', block_index: 0, call_id: 'call', tool_id: 'tool-read', name: 'read', assembly_complete: true, committed_result_deferred: false, state: { type: 'running', arguments: '' } };
    server.handlers.set('conversation/checkpointPage', request => {
      if (request.method !== 'conversation/checkpointPage') throw Error('Tool occurrence');
      return { type: 'checkpoint_page', page: { domain: request.params.domain, read_cut: cut, cursor: cut.revision, total: '1', items: [{ offset: '0', identity: 'tool', value: { ...tool, state: { type: 'running', arguments: "{\"arguments\":{\"path\":\"deferred.txt\"}}" } } as never, deferred: false, content: [] }], collections: [], next_offset: null } };
    });
    const ui = render(<ToolDisclosureContext.Provider value={{ scope: 'native-conversation', choice: () => 'open', toggle: () => {}, openOnFailure: () => {} }}><JournalSourceProvider source={{ client: server.client, target: server.target('A'), cut: () => cut, owned: () => true }}><Tool tool={tool} messageId="m"/></JournalSourceProvider></ToolDisclosureContext.Provider>);
    await ui.findByText('deferred.txt');
    await waitFor(() => expect(ui.container.querySelector('[data-disclosure-row]')?.getAttribute('aria-expanded')).toBe('true'));
    expect(server.requests.filter(row => row.request.method === 'conversation/checkpointPage')).toHaveLength(1);
  } finally { server.client.dispose(); }
});
it('T11/T14 a historical deferred Tool row keeps its captured cut even when the same Message is present in the live tail',()=>{
  const locator = {type:'by_ledger_position' as const,position:7};
  const frozen:ForegroundToolExecution = {occurrence:{locator,block_index:0},message_id:'m',block_index:0,
    call_id:'original',name:'bash',assembly_complete:true,committed_result_deferred:true,
    state:{type:'running',arguments:"{\"arguments\":{}}"},committed_result:{status:{type:'success'},content:[],duration_ms:'1'}};
  const descriptor:RuntimeClientMessageDescriptor = {identity:'m',locator,role:'assistant',kind:'message',
    block_count:'9007199254740993',tool_call_count:'1',tool_calls:[frozen],turn_process:null,completed_response:null,content:[],collections:[]};
  const page:RuntimeClientTranscriptPage = {entries:[],deferred_entries:[{offset:'0',identity:'m',value:descriptor,content:[],deferred:true}]};
  const terminal:ForegroundToolExecution = {...frozen,state:{type:'settled',arguments:"{\"arguments\":{}}",result:{status:{type:'failed',error:'late native failure'},content:[],duration_ms:'2'}}};
  const live = {...snapshot(),messages:[{role:'assistant' as const,id:'m',content:[]}],
    attempt:{attempt_id:'a',turn:1,phase:{type:'running' as const},foreground:[terminal]},
    message_descriptors:[{...descriptor,tool_calls:[terminal]}]};
  const ui = render(<AgentTranscript snapshot={live} history={{epoch:1,page,window:{cut:readCut(),target_cursor:'7',page}}}/>);
  expect(ui.container.querySelector('[data-canonical-locator]')).not.toBeNull();
  expect(ui.container.querySelector('[data-tool-call-id="original"] [data-state]')?.getAttribute('data-state')).toBe('running');
  expect(ui.container.querySelector('[data-tool-result-committed]')).toBeNull();
  expect(ui.queryByText('late native failure')).toBeNull();
});


it('T14 a deferred process seat displays only original native completion and exact final locator',()=>{
  const locator={type:'by_ledger_position' as const,position:17};
  const owner={attempt_id_source:null,conversation_id:'origin',attempt_id:'attempt-original',outcome:'completed' as const,control_cursor:'22',message_count:2,tool_call_count:0,
    final_message_id:null,final_message_locator:locator,final_message_id_deferred:false,final_message_id_source:null};
  const descriptor:RuntimeClientMessageDescriptor={locator,role:'assistant',kind:'message',block_count:'1',tool_call_count:'0',tool_calls:[],turn_process:owner,completed_response:null,content:[],collections:[]};
  const page:RuntimeClientTranscriptPage={entries:[],deferred_entries:[{offset:'21',identity:'native-ledger:17',value:descriptor,content:[],deferred:true}]};
  const original=JSON.stringify(page);
  const ui=render(<AgentTranscript snapshot={{...snapshot(),message_descriptors:[],transcript:page}}/>);
  expect(ui.getByRole('button',{name:'Worked'}).getAttribute('data-turn-process')).toBe(JSON.stringify(['origin','attempt-original']));
  expect(ui.container.querySelector('[data-native-final-message]')).toBeNull();
  expect(isFinalTurnDescriptor({...descriptor,locator:{type:'by_ledger_position',position:18}})).toBe(false);
  for(const outcome of ['running','failed','cancelled','incomplete_at_cut'] as const)expect(isFinalTurnDescriptor({...descriptor,turn_process:{...owner,outcome}})).toBe(false);
  ui.rerender(<AgentTranscript snapshot={{...snapshot(),message_descriptors:[],transcript:{...page,deferred_entries:[{...page.deferred_entries![0]!,value:{...descriptor,turn_process:{...owner,outcome:'incomplete_at_cut'}}}]}}}/>);
  expect(ui.getByRole('button',{name:'Incomplete'})).toBeTruthy();
  expect(ui.queryByRole('button',{name:'Worked'})).toBeNull();
  expect(ui.container.querySelector('[data-native-final-message]')).toBeNull();
  expect(JSON.stringify(page)).toBe(original);
});


it('deferred completion metadata stays in the native owner without adding raw-value UI to chat',async()=>{
 const server=new Server();await server.attached('A');
 try {
  const base=snapshot(),cut=checkpoint(base).read_cut,locator={type:'by_ledger_position' as const,position:17};
  const reference={conversation_id:base.conversation_id,source:{type:'canonical_message_block' as const,component:'message_metadata' as const,block_index:0,locator},representation:'canonical_json_v1' as const,content_revision:1,readable_end:16384};
  const descriptor:RuntimeClientMessageDescriptor={locator,role:'assistant',kind:'message',block_count:'1',tool_call_count:'0',tool_calls:[],content:[],collections:[],completed_response:null,turn_process:{attempt_id_source:null,conversation_id:base.conversation_id,attempt_id:'original',outcome:'completed',control_cursor:'22',message_count:2,tool_call_count:0,final_message_id:null,final_message_locator:locator,final_message_id_deferred:true,final_message_id_source:reference}};
  const ui=render(<JournalSourceProvider source={{client:server.client,target:server.target('A'),cut:()=>cut,owned:()=>true}}><AgentTranscript snapshot={{...base,message_descriptors:[descriptor]}}/></JournalSourceProvider>);
  expect(ui.getByRole('button',{name:'Worked'})).toBeTruthy();expect(ui.queryByText(/Content deferred|16384|Read content|Read original/)).toBeNull();
  expect(server.requests.filter(row=>row.request.method==='conversation/contentRead')).toHaveLength(0);
 }finally{server.client.disconnect();}
});
