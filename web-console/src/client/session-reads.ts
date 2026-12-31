import { viewSourcesKey } from '../../../protocol/app-server/content-identity';
import { materializeApplication } from '../../../protocol/app-server/application-observation';
import { sourceObservation } from '../../../protocol/app-server/source-observation';
import { materializeFields } from '../../../protocol/app-server/field-observation';
import { materializeEffective } from '../../../protocol/app-server/effective-observation';
import { domainItems, domainValue, type DomainReader } from '../../../protocol/app-server/domain-observation';
import { materializeSettings } from '../../../protocol/app-server/settings-observation';
import type { AttachmentTarget, CatalogModelView, CheckpointPage, ModelProfileView } from '../../../protocol/app-server/v108';
import type { ConnectionRequest } from './contracts';

/** Bounded, exactly fenced native reads of Session domains, models, settings,
 * configuration and canonical content. Each read materializes its own native
 * cut through the connection's request pipeline and retains nothing. */
export class SessionReads {
  constructor(private readonly request: ConnectionRequest) {}
  domainReader(target: AttachmentTarget, current: () => boolean, agentId?: string): DomainReader {
    return {current,
      page:async(page,offset)=>(await this.request({method:'conversation/checkpointPage',params:{target,agent_id:agentId??null,cut:page.read_cut,domain:page.domain,offset,limit:32}},'checkpoint_page',undefined,current)).page,
      value:async(page,item,offset)=>(await this.request({method:'conversation/checkpointValueRead',params:{target,agent_id:agentId??null,cut:page.read_cut,domain:page.domain,item_offset:Number(item.offset),path:[],offset,max_bytes:65536}},'checkpoint_value_chunk',undefined,current)).chunk};
  }
  async modelRead(target: AttachmentTarget, current: () => boolean) {
    const {page}=await this.request({method:'session/model',params:{target}},'domain_page',undefined,current);
    return domainValue<import('../../../protocol/app-server/v108').SessionModelView>(page,this.domainReader(target,current));
  }
  async modelCatalogRead(target: AttachmentTarget, current: () => boolean, previous?: import('../../../protocol/app-server/v108').CheckpointPage) {
    const reader=this.domainReader(target,current);
    const page=previous?.next_offset!=null ? await reader.page(previous,Number(previous.next_offset)) : (await this.request({method:'session/models',params:{target}},'domain_page',undefined,current)).page;
    if (!current() || page.items.length > 32) throw new Error('Model catalog observation was replaced or exceeded its bound.');
    const models = await domainItems<CatalogModelView>(page, reader);
    if (!current()) throw new Error('Model catalog observation was replaced.');
    return {catalog:{models},page};
  }
  async modelProfilesRead(target: AttachmentTarget, current: () => boolean, parent: CheckpointPage, domain: string, offset: number) {
    const reader = this.domainReader(target, current);
    const frontier = parent.collections?.find(row => row.domain === domain);
    if (!frontier || !current()) throw new Error('Profile collection is unavailable.');
    const page = await reader.page({...parent, domain}, offset);
    const end = offset + page.items.length;
    if (!current() || page.domain !== domain || viewSourcesKey(page.read_cut) !== viewSourcesKey(parent.read_cut)
      || page.total !== frontier.total || !page.items.length || end > Number(page.total)
      || page.items.some((item, index) => Number(item.offset) !== offset + index)
      || (end < Number(page.total) ? page.next_offset !== String(end) : page.next_offset != null)) {
      throw new Error('Profile page changed or failed to advance.');
    }
    const profiles = await domainItems<ModelProfileView>(page, reader);
    if (!current()) throw new Error('Profile observation was replaced.');
    return profiles;
  }
  async sourceModelCatalogRead(source: import('../../../protocol/app-server/v108').SourceSettings, current: () => boolean, offset = 0) {
    const cut = sourceObservation(source);
    if (!cut || !current()) throw new Error('Model source observation is unavailable.');
    const {page} = await this.request({method:'configuration/sourcePage',params:{target:cut.target,revision:cut.revision,field:'session_models',offset,limit:32}},'source_page',undefined,current);
    if (page.revision !== cut.revision || page.field !== 'session_models' || page.items.length > 32) throw new Error('Model source page cut changed.');
    const models: import('../../../protocol/app-server/v108').CatalogModelView[] = [];
    for (const [index,item] of page.items.entries()) {
      if (Number(item.index) !== offset + index || !current()) throw new Error('Model source page failed to advance.');
      const value = await materializeFields<{model:import('../../../protocol/app-server/v108').CatalogModelView},import('../../../protocol/app-server/v108').SourceFieldRef>(
        {revision:cut.revision,fields:[{name:'model',value:item.value,reference:item.reference}]},
        async(reference,offset)=>(await this.request({method:'configuration/sourceValueRead',params:{target:cut.target,reference,offset,max_bytes:65536}},'source_value_chunk',undefined,current)).chunk,current);
      models.push(value.model);
    }
    if (page.next_offset != null && (page.items.length === 0 || page.next_offset !== offset + page.items.length)) throw new Error('Model source continuation did not advance.');
    return {catalog:{models},page};
  }
  async effectiveConfigurationRead(target: AttachmentTarget, current: () => boolean) {
    const {projection}=await this.request({method:'session/effectiveConfiguration',params:{target}},'effective_configuration',undefined,current);
    return materializeEffective(projection,async(reference,offset)=>(await this.request({method:'session/effectiveConfigurationValueRead',params:{target,reference,offset,max_bytes:65536}},'configuration_value_chunk',undefined,current)).chunk,current);
  }
  async readApplication(id:string,current:()=>boolean) {
    const {projection}=await this.request({method:'session/configuration',params:{session_id:id}},'session_configuration',undefined,current);
    return materializeApplication(projection,async(reference,offset)=>(await this.request({method:'session/configurationValueRead',params:{session_id:id,reference,offset,max_bytes:65536}},'session_application_value_chunk',undefined,current)).chunk,current);
  }
  async readSettings(id: string, current: () => boolean = () => true) {
    const {projection} = await this.request({method:'session/settings',params:{session_id:id}},'settings',undefined,current);
    const settings = await materializeSettings(projection, async(reference,offset)=>(await this.request({method:'session/settingsValueRead',params:{session_id:id,reference,offset,max_bytes:65_536}},'settings_value_chunk',undefined,current)).chunk, current);
    return {revision:projection.revision,settings};
  }
  async readContent(target: AttachmentTarget, agentId: string | undefined, content_ref: import('../../../protocol/app-server/v108').ContentRef, offset: number, current: () => boolean) {
    return (await this.request({ method: 'conversation/contentRead', params: { target, agent_id: agentId ?? null, content_ref, offset, max_bytes: 65_536 } }, 'content_chunk', undefined, current)).chunk;
  }
}
