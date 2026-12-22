import type { CheckpointPage, CheckpointReadCut, CheckpointValueChunk, RuntimeClientDeliveryHead, RuntimeClientDeliveryItem, SessionFileReference } from './v103.ts';
import { canonicalLocatorKey, checkpointReadCutKey } from './content-identity.ts';

const uint64 = (value:unknown):bigint => {
 if(typeof value!=="string"||value.length>20||!/^(0|[1-9][0-9]*)$/.test(value))throw new Error("Native delivery quantity is unavailable.");
 const integer=BigInt(value);if(integer>18446744073709551615n)throw new Error("Native delivery quantity exceeds u64.");return integer;
};
function workflowDeliveryDomain(sequence:number):string {
 return `workflow.journal:${sequence}.deliveries`;
}
function checkWorkflowCut(sequence:number,cut:CheckpointReadCut) {
 const read=cut.source_cut?.read;
 if(read&&(read.conversation_id!==cut.conversation_id||BigInt(sequence)>uint64(read.journal)))throw new Error('Native delivery is outside the journal cut.');
}
function itemInDomain(value:unknown,domain:string):RuntimeClientDeliveryItem {
 const item=deliveryItem(value);
 if(item.locator.type==='by_workflow_delivery' ? domain!==workflowDeliveryDomain(item.locator.sequence) : domain.startsWith('workflow.journal:'))throw new Error('Native delivery owner changed.');
 return item;
}
export function deliveryItem(value: unknown): RuntimeClientDeliveryItem {
 if(!value||typeof value!=='object'||Array.isArray(value))throw new Error('Native delivery item is unavailable.');
 const item=value as RuntimeClientDeliveryItem,locator=item.locator;
 if(!Number.isSafeInteger(item.index)||item.index<0||!locator||!(locator.type==='by_workflow_delivery'&&Number.isSafeInteger(locator.sequence)&&locator.sequence>0||locator.type==='by_ledger_position'&&Number.isSafeInteger(locator.position)&&locator.position>0||locator.type==='by_message_id'&&typeof locator.message_id==='string'&&locator.message_id.length>0&&locator.message_id.length<=256&&new TextEncoder().encode(locator.message_id).length<=256)
  ||typeof item.metadata_deferred!=='boolean'||typeof item.metadata_domain!=='string'||item.metadata_domain.length>256||!item.metadata_domain||typeof item.encoded_bytes!=='string'||item.encoded_bytes.length>5||uint64(item.encoded_bytes)>65_536n)throw new Error('Native delivery item is unavailable.');
 if(locator.type==='by_workflow_delivery'&&(Object.keys(locator).some(key=>key!=='type'&&key!=='sequence')
  ||item.metadata_domain!==`${workflowDeliveryDomain(locator.sequence)}.${item.index}.metadata`||item.metadata_deferred!==(item.file==null)||item.encoded_bytes==='0')
  ||locator.type!=='by_workflow_delivery'&&item.metadata_domain.startsWith('workflow.journal:'))throw new Error('Native delivery metadata owner changed.');
 if(item.file!=null)deliveryFile(item.file);
 return item;
}
/** Validate the finite prefix before traversing unknown selected-page values. */
export function deliveryHead(value:unknown,cut?:CheckpointReadCut):RuntimeClientDeliveryHead {
 if(!value||typeof value!=="object"||Array.isArray(value))throw new Error("Native delivery head is unavailable.");
 const head=value as RuntimeClientDeliveryHead;
 if(typeof head.domain!=="string"||!head.domain||head.domain.length>256||!Array.isArray(head.items)||head.items.length>8)throw new Error("Native delivery head exceeds its prefix bound.");
 const total=uint64(head.total);
 if(head.next_offset!=null&&(!Number.isSafeInteger(head.next_offset)||head.next_offset<0||BigInt(head.next_offset)>=total))throw new Error("Native delivery continuation is unavailable.");
 if(head.domain.startsWith('workflow.journal:')) {
  const sequence=Number(/^workflow\.journal:([1-9]\d*)\.deliveries$/.exec(head.domain)?.[1]);
  if(!Number.isSafeInteger(sequence)||head.domain!==workflowDeliveryDomain(sequence))throw new Error('Native delivery domain is unavailable.');
  if(cut)checkWorkflowCut(sequence,cut);
  const start=head.items[0]?.index??0,end=start+head.items.length;
  if(!Number.isSafeInteger(end)||head.items.some((item,i)=>item.index!==start+i)||(head.next_offset??null)!==(end<total?end:null))throw new Error('Native delivery continuation is unavailable.');
 }
 for(const item of head.items){itemInDomain(item,head.domain);if(BigInt(item.index)>=total)throw new Error("Native delivery index exceeds its original total.");}
 return head;
}
export function deliveryFile(value:unknown):SessionFileReference {
 if(!value||typeof value!=='object'||Array.isArray(value))throw new Error('Native delivery metadata is unavailable.');
 const file=value as SessionFileReference,scope=file.scope;
 if(!scope||typeof scope.conversation_id!=='string'||typeof scope.device!=='string'||typeof scope.inode!=='string'||Object.keys(scope).some(key=>!['conversation_id','device','inode'].includes(key))
  ||typeof file.path!=='string'||typeof file.name!=='string'||typeof file.mime_type!=='string'||file.description!=null&&typeof file.description!=='string'||Object.keys(file).some(key=>!['scope','path','name','description','mime_type','snapshot'].includes(key)))throw new Error('Native delivery metadata is unavailable.');
 const snapshot=file.snapshot;
 if(snapshot!=null&&(typeof snapshot.artifact_id!=='string'||!snapshot.artifact_id||!snapshot.invocation||!['agent','programmatic','workflow'].includes(snapshot.invocation.caller)||Object.keys(snapshot).some(key=>key!=='artifact_id'&&key!=='invocation')))throw new Error('Native delivery snapshot is unavailable.');
 return file;
}
export function deliveryPage(head:RuntimeClientDeliveryHead,page:CheckpointPage,cut:CheckpointReadCut,offset:number):RuntimeClientDeliveryHead {
 deliveryHead(head,cut);
 if(page.items.length>8)throw new Error("Native delivery page exceeds its item bound.");
 const items=page.items.map(row=>{const item=itemInDomain(row.value,head.domain);if(uint64(row.offset)!==BigInt(item.index))throw new Error('Native delivery index changed.');return item;});
 const end=offset+items.length,total=uint64(head.total),next=end<total?end:null;
 if(checkpointReadCutKey(page.read_cut)!==checkpointReadCutKey(cut)||page.domain!==head.domain||uint64(page.total)!==total||!Number.isSafeInteger(offset)||offset<0||!Number.isSafeInteger(end)||items.length>8||items.some((item,i)=>item.index!==offset+i)||BigInt(end)>total||BigInt(offset)<total&&!items.length||(page.next_offset==null?null:uint64(page.next_offset))!==(next==null?null:BigInt(next)))throw new Error('Native delivery page did not advance exactly.');
 return {...head,items:items as RuntimeClientDeliveryHead["items"],next_offset:next};
}
/** One selected original reference, capped by the native per-delivery bound, never the whole Tool result. */
export async function readDeliveryMetadata(item:RuntimeClientDeliveryItem,cut:CheckpointReadCut,read:(offset:number)=>Promise<CheckpointValueChunk>,current:()=>boolean):Promise<SessionFileReference> {
 deliveryItem(item);
 if(item.locator.type==='by_workflow_delivery')checkWorkflowCut(item.locator.sequence,cut);
 const end=Number(BigInt(item.encoded_bytes)),bytes=new Uint8Array(end);let offset=0;
 while(offset<end){if(!current())throw new Error('Native delivery view changed.');const chunk=await read(offset);if(!current())throw new Error('Native delivery view changed.');
  const encoded=chunk.bytes_base64;
  if(encoded.length>87_384||encoded.length%4!==0||encoded.length/4*3-(encoded.endsWith('==')?2:encoded.endsWith('=')?1:0)>65_536)throw new Error('Native delivery chunk exceeds its byte bound.');
  const data=Uint8Array.from(atob(encoded),c=>c.charCodeAt(0)),next=offset+data.length;
  if(chunk.representation!=='canonical_json_v1'||checkpointReadCutKey(chunk.cut)!==checkpointReadCutKey(cut)||chunk.domain!==item.metadata_domain||chunk.item_offset!==0||chunk.path.length!==0||chunk.offset!==offset||chunk.readable_end!==end||!data.length||next>end||(chunk.next_offset??null)!==(next<end?next:null))throw new Error('Native delivery metadata range changed.');
  bytes.set(data,offset);offset=next;
 }
 if(!current())throw new Error('Native delivery view changed.');return deliveryFile(JSON.parse(new TextDecoder('utf-8',{ignoreBOM:true,fatal:true}).decode(bytes)));
}
export function deliveryItemKey(item:Pick<RuntimeClientDeliveryItem,'locator'|'index'>):string{return JSON.stringify([canonicalLocatorKey(item.locator),item.index]);}
