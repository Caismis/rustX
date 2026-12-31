import type {CheckpointPage,TraceInspectionCompactionCall,TraceInspectionHead,TraceInspectionMessage,TraceKind} from './v107.ts';

const object=(value:unknown):value is Record<string,unknown>=>!!value&&typeof value==='object'&&!Array.isArray(value);
const userSource=(value:unknown)=>value==='human'||value==='fleet'||value==='external_system'||value==='runtime'||object(value)&&(object(value.agent)&&typeof value.agent.agent_id==='string'||object(value.extension)&&typeof value.extension.contributor==='string');
const coordinate=(value:unknown)=>typeof value==='number'&&Number.isSafeInteger(value)&&value>=0;
const count=(value:unknown):value is string=>typeof value==='string'&&/^(0|[1-9][0-9]{0,19})$/.test(value)&&BigInt(value)<=18446744073709551615n;
const contentKinds={hook:'hook',attempt:'lifecycle',step:'lifecycle',request:'request',assistant:'messages',user:'messages',context:'messages',tool:'tool',compaction:'compaction',background:'lifecycle',subagent:'lifecycle',workflow:'workflow',interaction:'lifecycle',configuration:'lifecycle'} satisfies Record<TraceKind,string>;

export function traceCompactionCall(call:unknown, domain:string, previous:bigint): TraceInspectionCompactionCall {
 if(!object(call)||typeof call.call_id!=='string'||!count(call.started_sequence)||BigInt(call.started_sequence)<=previous
  ||call.requests_domain!==`${domain}.${call.call_id}.requests`||!count(call.request_count))throw Error('Original Compaction Call identity changed.');
 return call as unknown as TraceInspectionCompactionCall;
}

/** Decode only the complete native finite head, never a partial original TraceDetail. */
export function traceInspectionHead(page:CheckpointPage,recordId:string):TraceInspectionHead|undefined {
 const item=page.items[0],value=item?.value;
 if(!item?.deferred)return;
 if(object(value)&&value.kind==='request')return;
 const sequence=/^trace:([1-9][0-9]*)$/.exec(recordId)?.[1];
 if(!sequence||page.domain!==`trace.records.${sequence}.detail`||page.total!=='1'||page.cursor!==page.read_cut.revision||page.items.length!==1||page.next_offset!=null||item.offset!=='0'||item.identity!==recordId||item.body_complete!==false
  ||!object(value)||value.id!==recordId||typeof value.kind!=='string'||!(value.kind in contentKinds)||value.kind==='request'||!object(value.record)||!object(value.content))throw Error('Original Trace inspection head changed.');
 const record=value.record,content=value.content;
 if(record.id!==recordId||record.kind!==value.kind||typeof record.position!=='string'||!object(record.location)||!object(record.timing)||typeof record.state!=='string'||typeof record.has_detail!=='boolean'||typeof record.truncated!=='boolean'
  ||!Array.isArray(record.fields)||!Array.isArray(record.collections)||!Array.isArray(record.calls)||!Array.isArray(record.attachments)
  ||(content.type!==contentKinds[value.kind as TraceKind]&&!(value.kind==='compaction'&&record.native_id==null&&content.type==='lifecycle')))throw Error('Original Trace inspection facts changed.');
 if(content.type==='hook'){
  const run=content.run;
  if(!object(run)||typeof run.run_id!=='string'||typeof run.scoped_rule_id!=='string'
    ||!['session_start','user_prompt_submit','before_model_request','pre_tool_use','post_tool_use','stop','after_run'].includes(String(run.phase))
    ||(run.tool_call_id!=null&&typeof run.tool_call_id!=='string')
    ||(content.outcome!=null&&(!object(content.outcome)||typeof content.outcome.status!=='string'))
    ||(content.disposition!=null&&typeof content.disposition!=='string'))throw Error('Invalid native hook inspection.');
 }else if(content.type==='tool'){
  if(!object(record.tool)||!Array.isArray(record.tool.fields)||!object(content.definition))throw Error('Original Tool inspection head changed.');
  const definition=content.definition;
  if(definition.type==='available'){
   const field=definition.field;
   if(!object(field)||field.type!=='value'||field.field!=='definition'||typeof field.domain!=='string'||!/^trace\.records\.[1-9][0-9]*\.detail\.request\.tools$/.test(field.domain)||!coordinate(field.item_offset)||!Array.isArray(field.path)||field.path.length!==0||!count(field.encoded_bytes))throw Error('Original Tool definition selector changed.');
  }else if(definition.type!=='absent'&&definition.type!=='unavailable')throw Error('Original Tool definition evidence changed.');
 }else if(content.type==='compaction'){
  if(content.checkpoint!=null){
   const checkpoint=content.checkpoint;
   if(!object(record.compaction)||record.compaction.outcome!=='committed'||!object(checkpoint)
    ||typeof checkpoint.checkpoint_id!=='string'||!checkpoint.checkpoint_id||!count(checkpoint.activation_id)||!count(checkpoint.transcript_anchor)
    ||checkpoint.summary_preview!=null&&(!object(checkpoint.summary_preview)||typeof checkpoint.summary_preview.text!=='string'||typeof checkpoint.summary_preview.truncated!=='boolean'))throw Error('Original Compaction checkpoint relation changed.');
  }
  const collection=content.page;
  if(!object(collection)||collection.domain!==`${page.domain}.calls`||!count(collection.total)||!Array.isArray(collection.items)||collection.items.length>4
   ||collection.next_offset!=null&&!count(collection.next_offset))throw Error('Original Compaction Call collection changed.');
  const items=collection.items;
  if(BigInt(items.length)>BigInt(collection.total)||((collection.next_offset!=null)!==(BigInt(items.length)<BigInt(collection.total))))throw Error('Original Compaction Call collection did not advance.');
  let previous=0n;
  for(const item of items){
   previous=BigInt(traceCompactionCall(item, collection.domain, previous).started_sequence);
  }
  if(collection.next_offset!=null&&BigInt(collection.next_offset)!==previous)throw Error('Original Compaction Call cursor changed.');
 }else if(content.type==='messages'){
  const collection=content.page;
  if(!object(collection)||collection.domain!==`${page.domain}.messages`||!count(collection.total)||!Array.isArray(collection.items)||collection.items.length>32
   ||collection.next_offset!=null&&!coordinate(collection.next_offset))throw Error('Original Trace message collection changed.');
  const end=collection.items.length;
  if(BigInt(end)>BigInt(collection.total)||(collection.next_offset??null)!==(BigInt(end)<BigInt(collection.total)?end:null))throw Error('Original Trace message collection did not advance.');
  collection.items.forEach(traceInspectionMessage);
 }else if(content.type==='workflow'){
  const run=content.run_id;
  if(!object(run)||typeof run.conversation_id!=='string'||!run.conversation_id||!object(run.origin)||!count(run.invocation)
   ||!(run.origin.type==='tool'&&typeof run.origin.attempt_id==='string'&&run.origin.attempt_id.length>0
    ||run.origin.type==='programmatic'&&typeof run.origin.attempt_id==='string'&&run.origin.attempt_id.length>0
     &&object(run.origin.parent)&&typeof run.origin.parent.assistant_message_id==='string'&&run.origin.parent.assistant_message_id.length>0
     &&coordinate(run.origin.parent.block_index)&&coordinate(run.origin.child_sequence)
    ||run.origin.type==='scheduled'&&typeof run.origin.start_id==='string'&&run.origin.start_id.length>0)
   ||typeof content.workflow_id!=='string'||!content.workflow_id)throw Error('Original Workflow inspection head changed.');
 }
 return value as unknown as TraceInspectionHead;
}

/** A selected canonical head keeps its original identity, sources and continuations. */
export function traceInspectionMessage(value:unknown):TraceInspectionMessage {
 if(!object(value)||!object(value.locator)||value.locator.type!=='by_ledger_position'||!coordinate(value.locator.position)||value.locator.position===0
  ||value.identity!=null&&typeof value.identity!=='string'||typeof value.ordinary_input!=='boolean'||value.source!=null&&!userSource(value.source)
  ||value.context_kind!=null&&typeof value.context_kind!=='string'||!Array.isArray(value.fields)||!Array.isArray(value.collections)||!Array.isArray(value.attachments)
  ||value.preview!=null&&(!object(value.preview)||typeof value.preview.text!=='string'||typeof value.preview.truncated!=='boolean'))throw Error('Original Trace canonical head changed.');
 return value as unknown as TraceInspectionMessage;
}

/** Native canonical Tool pages use original block coordinates, independently of Tool count. */
export function validateCanonicalInspectionPage(page:CheckpointPage,offset:number,total:string,advertisedContinuation=false):void {
 if(page.total!==total||!count(page.total)||page.items.length>32||!coordinate(offset)||page.items.some(item=>!count(item.offset))||page.next_offset!=null&&!count(page.next_offset))throw new Error('Original canonical collection changed.');
 if(advertisedContinuation&&!page.items.length)throw new Error('Advertised original canonical continuation did not advance.');
 const extent=BigInt(page.total),positions=page.items.map(item=>Number(item.offset)),next=page.next_offset==null?undefined:Number(page.next_offset);
 if(positions.some((at,index)=>!coordinate(at)||String(at)!==page.items[index]!.offset||at<offset||index>0&&at<=positions[index-1]!)||next!==undefined&&(!coordinate(next)||String(next)!==page.next_offset||next<offset||!positions.length||next<=positions.at(-1)!))throw new Error('Original canonical collection coordinates changed.');
 if(page.domain.endsWith('.tools')){
  if(BigInt(positions.length)>extent||offset===0&&BigInt(positions.length)<extent&&next===undefined)throw new Error('Original canonical Tool collection failed to advance.');
  return;
 }
 const end=offset+positions.length;
 if(!coordinate(end)||positions.some((at,index)=>at!==offset+index)||BigInt(end)>extent||(page.next_offset??null)!==(BigInt(end)<extent?String(end):null)||BigInt(end)<extent&&!positions.length)throw new Error('Original canonical collection failed to advance.');
}
