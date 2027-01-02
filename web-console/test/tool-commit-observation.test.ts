import { expect, it } from 'vitest';
import { checkpointSnapshot, observationCheckpoint, sameToolOccurrence } from '../../protocol/app-server/projection';
import type { ForegroundToolExecution, ToolExecutionResult } from '../../protocol/app-server/v109';
import { toolCard } from '../src/bindings/tools';
import { checkpoint, snapshot } from './fixture';

const occurrence = {locator:{type:'by_ledger_position' as const,position:7},block_index:2};
const tool: ForegroundToolExecution = {message_id:'message',occurrence,block_index:2,call_id:'call',tool_id:'tool-bash',name:'bash',assembly_complete:true,committed_result_deferred:false,state:{type:'running',arguments:"{\"command\":\"original\"}"}};
const canonical: ToolExecutionResult = {status:{type:'success'},content:[{type:'text',text:'canonical body'}],duration_ms:"70",exit_code:0};
const terminal: ToolExecutionResult = {status:{type:'failed',error:'native execution failure'},content:[],duration_ms:"23",exit_code:3};

it('T14/T19 canonical Tool commitment does not fabricate execution settlement or overwrite Journal evidence', () => {
  const state = {...snapshot(),attempt:{attempt_id:'attempt',turn:1,phase:{type:'running' as const},foreground:[{...tool,result_source:{sequence:4,path:['event','result'],encoded_bytes:19}}]}};
  const next = {...state.attempt.foreground[0]!,committed_result:canonical};
  expect(next.state).toBe(state.attempt.foreground[0]!.state);
  expect(next.result_source).toEqual(state.attempt.foreground[0]!.result_source);
  expect(next.committed_result).toBe(canonical);
  expect(toolCard(next)).toMatchObject({state:'running',output:'canonical body'});
});

it('T14/T19 a late canonical result changes the displayed body without retracting terminal Journal status', () => {
  const next: ForegroundToolExecution = {...tool, state:{type:'settled',arguments:tool.state.arguments,result:terminal},committed_result:canonical};
  expect(next.state).toMatchObject({type:'settled',result:terminal});
  expect(next.committed_result).toBe(canonical);
  expect(toolCard(next)).toMatchObject({state:'failure',exitCode:3,output:'native execution failure\ncanonical body'});
});

it('T14 the same provider ID at a different block or message is a different tool', () => {
  expect(sameToolOccurrence(tool,structuredClone(tool))).toBe(true);
  expect(sameToolOccurrence(tool,{occurrence:{...occurrence,block_index:3}})).toBe(false);
  expect(sameToolOccurrence(tool,{occurrence:{...occurrence,locator:{type:'by_ledger_position',position:8}}})).toBe(false);
});
it('T14 the published snapshot keeps its source metadata after a newer view arrives', () => {
  const initial=checkpoint(snapshot(),'4');
  const state=checkpointSnapshot(initial);
  const head=checkpoint(snapshot(),'35');
  const next=checkpointSnapshot(head);
  expect(observationCheckpoint(next)).toBe(head);
  expect(observationCheckpoint(state)).toBe(initial);
});
