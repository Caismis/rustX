import {renderEditor, openResourceModule, openResourceRow} from './settings-harness';
import { changeJson, readJson } from './json-editor-helpers';
// @vitest-environment jsdom
import {afterEach,expect,it} from 'vitest';
import {act,cleanup,fireEvent,render,screen,waitFor} from '@testing-library/react';
import {cfg3Client,cfg3Host} from './cfg3-fixture';
import {cfg3SourceApplication} from './cfg3-data';
import {SettingsSurface,settingsContext,settingsReady,openSettingsPage} from './settings-harness';
import {userSettingsTarget} from '../src/app/settings/projection';
import {formatMcpJson,parseMcpJson} from '../src/app/resources/mcp/json';
afterEach(cleanup);
const writes=(s:ReturnType<typeof cfg3Client>)=>s.request.mock.calls.flatMap(([op])=>op.method==='configuration/sourceWrite'?[op.params]:[]);
async function open(){let writeCount=0;const s=cfg3Client(async (op,source)=>{if(op.method==='configuration/sourceWrite' && op.params.mutation.kind==='mcp') {const mutation=op.params.mutation;writeCount+=1;source.user_mcp.revision=`mcp-saved-${writeCount}`;if(mutation.authored){const {env,headers,...definition}=mutation.authored.definition;source.user_mcp.authored![mutation.id]={definition,retained_env:Object.keys(env??{}),retained_headers:Object.keys(headers??{})};}else delete source.user_mcp.authored![mutation.id];}});render(<SettingsSurface client={s.client} target={userSettingsTarget} host={cfg3Host(s)}/>);await settingsReady();await openResourceModule('mcp');return s;}
it('MCP has its own navigation and saves a new HTTP server before returning to the list',async()=>{
 const s=await open();
 expect(screen.queryByRole('tab',{name:'All'})).toBeNull();
 fireEvent.click(screen.getByRole('button',{name:'＋ New MCP server'}));
 fireEvent.change(screen.getByLabelText('Name'),{target:{value:'exa'}});
 fireEvent.change(screen.getByLabelText('Description (optional)'),{target:{value:'Search the web'}});
 fireEvent.click(screen.getByRole('button',{name:'URL'}));
 fireEvent.change(screen.getByLabelText('URL'),{target:{value:'https://mcp.example.com/mcp'}});
 fireEvent.click(screen.getByRole('button',{name:'Save'}));

 await screen.findByRole('listitem',{name:'exa'});
 expect(screen.getByText('Search the web')).toBeTruthy();
 await openResourceRow('exa');
 expect(screen.getByLabelText('Description (optional)')).toHaveProperty('value','Search the web');
 expect((screen.getByLabelText('URL') as HTMLInputElement).value).toBe('https://mcp.example.com/mcp');
 expect(writes(s)[0]).toMatchObject({target:{kind:'user'},expected_revision:'mcp-1',mutation:{kind:'mcp',id:'exa',authored:{definition:{type:'http',url:'https://mcp.example.com/mcp'}}}});
 await openSettingsPage('Tools & Permissions');
 expect(screen.queryByRole('listitem',{name:'exa'})).toBeNull();
});
it('JSON import requires a supported configuration and saves only the selected identity',async()=>{
 const s=await open();fireEvent.click(screen.getByRole('button',{name:'More actions'}));
 fireEvent.click(await screen.findByRole('menuitem',{name:'Import'}));
 changeJson(await screen.findByLabelText('Complete configuration'), JSON.stringify({mcpServers:{docs:{command:'npx',args:['-y','docs'],sensitive_env:{TOKEN:'$TOKEN'}}}}));
 fireEvent.click(screen.getByRole('button',{name:'Form'}));
 expect((screen.getByLabelText('Name') as HTMLInputElement).value).toBe('docs');
 fireEvent.click(screen.getByRole('button',{name:'Save'}));
 await screen.findByRole('listitem',{name:'docs'});
 expect(writes(s)).toHaveLength(1);
 expect(writes(s)[0].mutation).toMatchObject({kind:'mcp',id:'docs',authored:{definition:{command:'npx',args:['-y','docs'],sensitive_env:{TOKEN:'$TOKEN'}}}});
 expect(screen.queryByDisplayValue(/test-secret/)).toBeNull();
});
it('JSON rejects foreign options instead of silently discarding them',()=>{
 expect(()=>parseMcpJson('{"command":"npx","timeoutMs":30000}')).toThrow('Unsupported field');
 expect(()=>parseMcpJson('{"type":"http","url":"file:///tmp/mcp"}')).toThrow();
 expect(parseMcpJson('{"command":"npx","sensitive_env":{"KEY":"$TOKEN"}}')[''].definition.sensitive_env).toEqual({KEY:'$TOKEN'});
});
it('canceling creation does not write a server',async()=>{
 const s=await open();fireEvent.click(screen.getByRole('button',{name:'＋ New MCP server'}));
 fireEvent.change(screen.getByLabelText('Name'),{target:{value:'cancelled'}});
 fireEvent.change(screen.getByLabelText('Command'),{target:{value:'server'}});
 fireEvent.click(screen.getByRole('button',{name:'Cancel'}));
 expect(screen.getByText('No MCP servers installed')).toBeTruthy();expect(writes(s)).toHaveLength(0);
});
it('uses a compact argument input and reference rows without generic unit controls',async()=>{
 const s=await open();fireEvent.click(screen.getByRole('button',{name:'＋ New MCP server'}));
 expect(screen.queryByText(/New User definition/)).toBeNull();
 expect(screen.queryByRole('button',{name:'Add Arguments'})).toBeNull();
 expect(screen.queryByText('Empty list · no entries')).toBeNull();
 fireEvent.change(screen.getByLabelText('Name'),{target:{value:'compact'}});
 fireEvent.change(screen.getByLabelText('Command'),{target:{value:'npx'}});
 fireEvent.change(screen.getByLabelText('Arguments (space-separated)'),{target:{value:'-y server --path "/a b" ""'}});
 fireEvent.click(screen.getByRole('button',{name:'Add variable'}));
 fireEvent.change(screen.getByLabelText('Variable name'),{target:{value:'TOKEN'}});
 fireEvent.change(screen.getByLabelText('Environment reference'),{target:{value:'$TOKEN'}});
 fireEvent.click(screen.getByRole('button',{name:'Save'}));
 await screen.findByRole('listitem',{name:'compact'});
 expect(writes(s)[0].mutation).toMatchObject({id:'compact',authored:{definition:{command:'npx',args:['-y','server','--path','/a b',''],sensitive_env:{TOKEN:'$TOKEN'}}}});
});
it('invalid reference rows cannot save an earlier valid draft or escape through JSON mode',async()=>{
 const s=await open();fireEvent.click(screen.getByRole('button',{name:'＋ New MCP server'}));
 fireEvent.change(screen.getByLabelText('Name'),{target:{value:'invalid-map'}});
 fireEvent.change(screen.getByLabelText('Command'),{target:{value:'server'}});
 fireEvent.click(screen.getByRole('button',{name:'Add variable'}));
 fireEvent.change(screen.getByLabelText('Variable name'),{target:{value:'TOKEN'}});
 fireEvent.change(screen.getByLabelText('Environment reference'),{target:{value:'$TOKEN'}});
 fireEvent.change(screen.getByLabelText('Environment reference'),{target:{value:'literal'}});
 expect((screen.getByRole('button',{name:'JSON'}) as HTMLButtonElement).disabled).toBe(true);
 fireEvent.click(screen.getByRole('button',{name:'Save'}));
 expect(writes(s)).toHaveLength(0);
 fireEvent.click(screen.getByRole('button',{name:'Delete'}));
 fireEvent.click(screen.getByRole('button',{name:'Save'}));
 await screen.findByRole('listitem',{name:'invalid-map'});
 expect(writes(s)[0].mutation).toMatchObject({authored:{definition:{sensitive_env:{}}}});
});
it('saves directly from JSON using the same native source transaction',async()=>{
 const s=await open();fireEvent.click(screen.getByRole('button',{name:'More actions'}));
 fireEvent.click(await screen.findByRole('menuitem',{name:'Import'}));
 changeJson(await screen.findByLabelText('Complete configuration'), '{"mcpServers":{"json-save":{"url":"https://example.com/mcp"}}}');
 fireEvent.click(screen.getByRole('button',{name:'Save'}));
 await screen.findByRole('listitem',{name:'json-save'});
 expect(writes(s)).toHaveLength(1);
 expect(writes(s)[0]).toMatchObject({expected_revision:'mcp-1',mutation:{kind:'mcp',id:'json-save',authored:{definition:{url:'https://example.com/mcp'}}}});
});
it('shows the complete form immediately and keeps fields entered before the name through renaming',async()=>{
 const s=await open();fireEvent.click(screen.getByRole('button',{name:'＋ New MCP server'}));
 const save=()=>screen.getByRole('button',{name:'Save'}) as HTMLButtonElement;
 expect(screen.getByLabelText('Command')).toBeTruthy();
 expect(screen.getByText('Arguments (space-separated)')).toBeTruthy();
 expect(screen.queryByLabelText('Working directory')).toBeNull();
 expect(screen.getByText('Add variable')).toBeTruthy();
 expect(save().disabled).toBe(true);
 fireEvent.change(screen.getByLabelText('Command'),{target:{value:'npx'}});
 expect(save().disabled).toBe(false);
 fireEvent.click(save());expect(writes(s)).toHaveLength(0);
 fireEvent.change(screen.getByLabelText('Name'),{target:{value:'first'}});
 await waitFor(()=>expect((screen.getByLabelText('Command') as HTMLInputElement).value).toBe('npx'));
 fireEvent.change(screen.getByLabelText('Name'),{target:{value:'renamed'}});
 await waitFor(()=>expect(save().disabled).toBe(false));
 expect((screen.getByLabelText('Command') as HTMLInputElement).value).toBe('npx');
 fireEvent.click(save());await screen.findByRole('listitem',{name:'renamed'});
 expect(writes(s)).toHaveLength(1);
 expect(writes(s)[0].mutation).toMatchObject({kind:'mcp',id:'renamed',authored:{definition:{command:'npx'}}});
 fireEvent.click(screen.getByRole('button',{name:'＋ New MCP server'}));
 expect((screen.getByLabelText('Command') as HTMLInputElement).value).toBe('');
 fireEvent.change(screen.getByLabelText('Name'),{target:{value:'first'}});
 expect((screen.getByLabelText('Command') as HTMLInputElement).value).toBe('');
});
it('JSON edits survive repeated mode selection and are applied when returning to the form',async()=>{
 const s=await open();fireEvent.click(screen.getByRole('button',{name:'＋ New MCP server'}));
 fireEvent.change(screen.getByLabelText('Name'),{target:{value:'json-form'}});
 fireEvent.change(screen.getByLabelText('Command'),{target:{value:'original'}});
 fireEvent.click(screen.getByRole('button',{name:'JSON'}));
 const json='{"type":"http","url":"https://example.com/mcp"}';
 changeJson(await screen.findByLabelText('Complete configuration'), json);
 fireEvent.click(screen.getByRole('button',{name:'JSON'}));
 expect(readJson(screen.getByLabelText('Complete configuration'))).toBe(json);
 fireEvent.click(screen.getByRole('button',{name:'Form'}));
 await waitFor(()=>expect((screen.getByLabelText('URL') as HTMLInputElement).value).toBe('https://example.com/mcp'));
 fireEvent.click(screen.getByRole('button',{name:'Save'}));
 await screen.findByRole('listitem',{name:'json-form'});
 expect(writes(s)[0].mutation).toMatchObject({id:'json-form',authored:{definition:{type:'http',url:'https://example.com/mcp'}}});
});
it('invalid JSON remains editable when switching back to the form',async()=>{
 const s=await open();fireEvent.click(screen.getByRole('button',{name:'More actions'}));
 fireEvent.click(await screen.findByRole('menuitem',{name:'Import'}));
 changeJson(await screen.findByLabelText('Complete configuration'), '{broken');
 fireEvent.click(screen.getByRole('button',{name:'Form'}));
 expect(readJson(screen.getByLabelText('Complete configuration'))).toBe('{broken');
 expect(screen.getByRole('alert').textContent).toContain('Invalid JSON');expect(writes(s)).toHaveLength(0);
});
it('retained raw JSON cannot overwrite a newly observed MCP source revision', async () => {
 const s = await open();
 fireEvent.click(screen.getByRole('button', { name: '＋ New MCP server' }));
 fireEvent.change(screen.getByLabelText('Name'), { target: { value: 'docs' } });
 fireEvent.change(screen.getByLabelText('Command'), { target: { value: 'initial' } });
 fireEvent.click(screen.getByRole('button', { name: 'Save' }));
 await screen.findByRole('listitem', { name: 'docs' });
 const openServer = () => openResourceRow('docs');
 await openServer();
 fireEvent.click(screen.getByRole('button', { name: 'JSON' }));
 const draft = '{"docs":{"command":"stale-draft"}}';
 changeJson(await screen.findByLabelText('Complete configuration'), draft);
 fireEvent.click(screen.getByRole('button', { name: 'MCP servers' }));
 fireEvent.click(await screen.findByRole('button', { name: 'Discard and leave' }));
 s.source.user_mcp.revision = 'external-mcp';
 s.source.user_mcp.authored!.docs.definition.command = 'external-command';
 s.source.user_mcp.authored!.docs.retained_env = ['NEW_TOKEN'];
 fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
 await screen.findByText('external-command');
 await openServer();
 expect((screen.getByLabelText('Command') as HTMLInputElement).value).toBe('external-command');
 expect(writes(s)).toHaveLength(1);
 fireEvent.click(screen.getByRole('button', { name: 'JSON' }));
 changeJson(await screen.findByLabelText('Complete configuration'), draft);
 fireEvent.click(screen.getByRole('button', { name: 'Save' }));
 await screen.findByRole('listitem', { name: 'docs' });
 expect(writes(s)).toHaveLength(2);
 expect(writes(s)[1]).toMatchObject({ expected_revision: 'external-mcp', mutation: {
   id: 'docs', authored: { definition: { command: 'stale-draft' }, retained_env: ['NEW_TOKEN'] },
 } });
});
it.each([
 ['Save', 'review'],
 ['Form', 'review'],
 ['Save', 'discard'],
] as const)('%s keeps stale JSON visible until %s after an external MCP revision', async (action, recovery) => {
 const s = await open();
 fireEvent.click(screen.getByRole('button', { name: '＋ New MCP server' }));
 fireEvent.change(screen.getByLabelText('Name'), { target: { value: 'docs' } });
 fireEvent.change(screen.getByLabelText('Command'), { target: { value: 'initial' } });
 fireEvent.click(screen.getByRole('button', { name: 'Save' }));
 await screen.findByRole('listitem', { name: 'docs' });
 await openResourceRow('docs');
 fireEvent.click(screen.getByRole('button', { name: 'JSON' }));
 const json = () => screen.getByLabelText('Complete configuration');
 const draft = '{"docs":{"command":"initial","args":["local-argument"]}}';
 changeJson(await screen.findByLabelText('Complete configuration'), draft);

 s.source.user_mcp.revision = 'external-mcp';
 s.source.user_mcp.authored!.docs = {
   definition: { type: 'stdio', command: 'external-command', args: ['external-argument'] },
   retained_env: ['NEW_TOKEN'], retained_headers: [],
 };
 const application = cfg3SourceApplication();
 s.source.application = application;
 act(() => s.publish({ configuration: { [application.scope]: application } }));
 await waitFor(() => expect(settingsContext().observation?.user_mcp.revision).toBe('external-mcp'));

 fireEvent.click(screen.getByRole('button', { name: action }));
 expect(writes(s)).toHaveLength(1);
 expect(readJson(json())).toBe(draft);
 const revisedDraft = `${draft}\n`;
 changeJson(json(), revisedDraft);
 const review = screen.getByRole('button', { name: 'Use latest setting' });
 if (recovery === 'discard') {
   fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
   expect(JSON.parse(readJson(json()))).toEqual({ docs: s.source.user_mcp.authored!.docs.definition });
   expect(screen.queryByRole('button', { name: 'Use latest setting' })).toBeNull();
   expect(writes(s)).toHaveLength(1);
   return;
 }

 fireEvent.click(review);
 expect(readJson(json())).toBe(revisedDraft);
 expect(writes(s)).toHaveLength(1);
 if (action === 'Form') {
   fireEvent.click(screen.getByRole('button', { name: 'Form' }));
   expect((screen.getByLabelText('Arguments (space-separated)') as HTMLInputElement).value).toBe('local-argument');
 }
 fireEvent.click(screen.getByRole('button', { name: 'Save' }));
 await screen.findByRole('listitem', { name: 'docs' });
 expect(writes(s)).toHaveLength(2);
 expect(writes(s)[1]).toMatchObject({ expected_revision: 'external-mcp', mutation: {
   id: 'docs', authored: { definition: { command: 'initial', args: ['local-argument'] }, retained_env: ['NEW_TOKEN'] },
 } });
});
it('an unfinished form can visit JSON and return without being forced to complete it',async()=>{
 const s=await open();fireEvent.click(screen.getByRole('button',{name:'＋ New MCP server'}));
 fireEvent.click(screen.getByRole('button',{name:'JSON'}));
 fireEvent.click(screen.getByRole('button',{name:'Form'}));
 expect(screen.getByLabelText('Command')).toBeTruthy();
 expect(screen.queryByRole('alert')).toBeNull();expect(writes(s)).toHaveLength(0);
});
it('a duplicate name cannot overwrite a server and resolving it preserves the new draft',async()=>{
 const s=await open();
 fireEvent.click(screen.getByRole('button',{name:'＋ New MCP server'}));
 fireEvent.change(screen.getByLabelText('Name'),{target:{value:'existing'}});
 fireEvent.change(screen.getByLabelText('Command'),{target:{value:'original'}});
 fireEvent.click(screen.getByRole('button',{name:'Save'}));
 await screen.findByRole('listitem',{name:'existing'});
 fireEvent.click(screen.getByRole('button',{name:'＋ New MCP server'}));
 fireEvent.change(screen.getByLabelText('Command'),{target:{value:'new-command'}});
 fireEvent.change(screen.getByLabelText('Name'),{target:{value:'existing'}});
 expect(screen.getByRole('alert').textContent).toContain('already exists');
 fireEvent.click(screen.getByRole('button',{name:'Save'}));
 await new Promise(done => setTimeout(done, 20));
 expect(writes(s)).toHaveLength(1);
 fireEvent.change(screen.getByLabelText('Name'),{target:{value:'different'}});
 await waitFor(()=>expect((screen.getByLabelText('Command') as HTMLInputElement).value).toBe('new-command'));
 fireEvent.click(screen.getByRole('button',{name:'Save'}));
 await screen.findByRole('listitem',{name:'different'});
 expect(writes(s)).toHaveLength(2);
 expect(s.source.user_mcp.authored!.existing.definition.command).toBe('original');
 expect(writes(s)[1].mutation).toMatchObject({id:'different',authored:{definition:{command:'new-command'}}});
});
it('HTTP authors header references without literal credential fields',async()=>{
 const s=await open();fireEvent.click(screen.getByRole('button',{name:'＋ New MCP server'}));
 fireEvent.change(screen.getByLabelText('Name'),{target:{value:'headers-server'}});
 fireEvent.click(screen.getByRole('button',{name:'URL'}));
 fireEvent.change(screen.getByLabelText('URL'),{target:{value:'https://example.com/mcp'}});
 expect(screen.queryByText('Environment variables (optional)')).toBeNull();
 fireEvent.click(screen.getByRole('button',{name:'Add header'}));
 fireEvent.change(screen.getByLabelText('Header name'),{target:{value:'Authorization'}});
 fireEvent.change(screen.getByLabelText('Environment reference'),{target:{value:'$TOKEN'}});
 fireEvent.click(screen.getByRole('button',{name:'Save'}));
 await screen.findByRole('listitem',{name:'headers-server'});
 expect(writes(s)[0].mutation).toMatchObject({kind:'mcp',authored:{definition:{sensitive_headers:{Authorization:'$TOKEN'}}}});
});

it('MCP cards only list definitions belonging to their authored scope',async()=>{
 const s=cfg3Client();
 s.source.target={kind:'workspace',directory:'/workspace/A'};
 s.source.user_mcp.authored={exa:{definition:{type:'http',url:'https://mcp.exa.ai/mcp'},retained_env:[],retained_headers:[]}};
 s.source.prospective_resources={...s.effective.resources,definitions:[]};
 s.source.prospective_resources.definitions.push({family:'mcp',name:'exa',valid:true,location:{scope:'user',path:s.source.user_mcp.path}});
 const {McpPage}=await import('../src/app/resources/mcp/McpPage');
 const {vi}=await import('vitest');
 const onFocus=vi.fn();
 const props={source:s.source,scope:'workspace' as const,onFocus,query:'',view:'cards' as const};
 const ui=await renderEditor(<McpPage {...props}/>, { source:s.source,context:s.source });
 expect(screen.getByText('No MCP servers installed')).toBeTruthy();
 expect(screen.queryByRole('listitem',{name:'exa'})).toBeNull();
 expect(screen.queryByText('Inherited from user')).toBeNull();
 expect(s.request.mock.calls.some(([op])=>String(op.method).startsWith('mcp/'))).toBe(false);
 s.source.target={kind:'user'};
 ui.rerender(<McpPage {...props} source={{...s.source}} scope="user"/>);
 expect(screen.getByRole('listitem',{name:'exa'})).toBeTruthy();
 expect(writes(s)).toHaveLength(0);
 ui.rerender(<McpPage {...props} source={{...s.source}} scope="user" query="missing"/>);
 expect(screen.queryByRole('listitem',{name:'exa'})).toBeNull();
 expect(screen.getByText('Try another name, description, or path.')).toBeTruthy();
});

it('literal imports and malformed JSON never echo secret input',()=>{
 for(const text of ['{"command":"server","env":{"TOKEN":"private-value"}}','{"url":"https://example.invalid","headers":{"Authorization":"private-value"}}','{"private-value":']) {
  try {parseMcpJson(text);throw new Error('accepted');} catch(error) {expect(String(error)).not.toContain('private-value');expect(String(error)).not.toContain('accepted');}
 }
});

it('a shadowed User definition stays editable at its exact source and retained headers survive form and JSON edits',async()=>{
 const s=cfg3Client();
 s.source.user_mcp.authored={docs:{definition:{type:'http',url:'https://user.invalid'},retained_env:[],retained_headers:['Authorization']}};
 s.source.workspace_mcp!.authored={docs:{definition:{type:'http',url:'https://workspace.invalid'},retained_env:[],retained_headers:[]}};
 s.source.prospective_resources={...s.effective.resources,definitions:[{family:'mcp',name:'docs',valid:true,location:{scope:'workspace',path:'/workspace/.agents/mcp.toml',shadowed:s.source.user_mcp.path}}]};
 render(<SettingsSurface client={s.client} target={userSettingsTarget} host={cfg3Host(s)}/>);
 await settingsReady();await openResourceModule('mcp');
 await openResourceRow('docs');
 expect((screen.getByLabelText('URL') as HTMLInputElement).value).toBe('https://user.invalid');
 expect(screen.queryByRole('textbox',{name:'Authorization'})).toBeNull();
 expect(screen.queryByLabelText('Authorization')).toBeNull();
 fireEvent.click(screen.getByRole('button',{name:'JSON'}));
 changeJson(await screen.findByLabelText('Complete configuration'), '{"docs":{"type":"http","url":"https://user.invalid/updated"}}');
 fireEvent.click(screen.getByRole('button',{name:'Save'}));
 await screen.findByRole('listitem',{name:'docs'});
 expect(writes(s)).toHaveLength(1);
 expect(writes(s)[0]).toMatchObject({target:{kind:'user'},expected_revision:'mcp-1',mutation:{kind:'mcp',id:'docs',authored:{retained_headers:['Authorization'],definition:{url:'https://user.invalid/updated'}}}});
 expect(s.source.workspace_mcp!.authored!.docs.definition.url).toBe('https://workspace.invalid');
});

it('JSON presents a named definition without transaction metadata and accepts both reference formats',()=>{
 const value={definition:{type:'stdio' as const,command:'server',args:['a b']},retained_env:['TOKEN'],retained_headers:[]};
 const text=formatMcpJson('docs',value);
 expect(JSON.parse(text)).toEqual({docs:value.definition});
 expect(parseMcpJson(text).docs.definition).toEqual(value.definition);
 expect(parseMcpJson(JSON.stringify({mcpServers:{docs:value.definition}})).docs.definition).toEqual(value.definition);
 expect(text).not.toContain('retained_env');
});

it('round-trips native MCP service defaults and tool selection in the JSON editor',()=>{
 for (const definition of [
  {inherit:false,resources:false,paused:false,type:'stdio' as const,command:'docs',args:[],selection:['read']},
  {inherit:false,resources:true,paused:true,type:'http' as const,url:'https://example.com/mcp',selection:[]},
 ]) {
  expect(parseMcpJson(formatMcpJson('docs',{definition})).docs.definition).toEqual(definition);
 }
 expect(()=>parseMcpJson('{"inherit":"false","command":"server"}')).toThrow('Expected a boolean');
 expect(()=>parseMcpJson('{"inherit":true,"command":"server"}')).toThrow('Unsupported field');
});

it('JSON round-trips native permission defaults, mixed overrides, and optional tool permissions',()=>{
 const permissions={plan:'ask' as const,automatic:'default' as const,full_access:'allow' as const};
 const tools={
  read:{},
  write:{permissions:null},
  search:{permissions:{plan:'deny' as const,automatic:'ask' as const,full_access:'default' as const}},
 };
 for (const definition of [
  {command:'server',permissions,tools},
  {command:'server',permissions:null,tools:{read:{}}},
  {type:'http' as const,url:'https://example.com/mcp',permissions,tools:{read:{permissions:null}}},
 ]) {
  const value={definition};
  const text=formatMcpJson('docs',value);
  expect(parseMcpJson(text).docs.definition).toEqual(definition);
  expect(parseMcpJson(JSON.stringify({mcpServers:{docs:definition}})).docs.definition).toEqual(definition);
 }
 expect(()=>parseMcpJson(JSON.stringify({command:'server',permissions:{plan:'ask',automatic:'default',full_access:'maybe'}}))).toThrow(/default, allow, ask, or deny/);
 expect(()=>parseMcpJson(JSON.stringify({command:'server',tools:{read:{permissions:{plan:'ask',automatic:'ask'}}}}))).toThrow(/plan, automatic, and full_access/);
 expect(()=>parseMcpJson(JSON.stringify({command:'server',tools:{read:{timeoutMs:1}}}))).toThrow('Unsupported field');
});
