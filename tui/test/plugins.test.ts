import assert from 'node:assert/strict';
import { test, type TestContext } from 'node:test';
import { TUI, type Component } from '@earendil-works/pi-tui';
import type { MethodResult, PluginComponent, PluginInventoryEntry, PluginInventoryItem, PluginList, PluginRef } from '../../protocol/app-server/v103.ts';
import { RustxTuiApp } from '../src/ui/app.ts';
import { PopupFrame } from '../src/ui/components/popup-frame.ts';
import { plainText } from '../src/ui/theme.ts';
import { summaryFor } from '../../protocol/app-server/testing.ts';
import { harness } from './support/app-server-harness.ts';
import { applicationReceipt, sessionView } from './support/fixtures.ts';

const turn = () => new Promise<void>(resolve => setImmediate(resolve));
const reference: PluginRef = {source: {scope: 'user', authority: 'server-1', binding: 'cad'}, name: 'cad', release: {kind: 'version', version: '1.2'}, refresh: 'generation-1'};
const provenance = {binding: 'cad', reference};
const registration = 'plugin:cad:tools';
const components: PluginComponent[] = [
  {kind: 'skill', description: 'Check drawings', name: 'cad:check', raw_name: 'check', selected: true, provenance},
  {kind: 'mcp', id: registration, raw_server: 'tools', transport: 'streamable_http', runs_on: 'server', preparation: 'unavailable', preparation_diagnostic: 'Install missing-command on the Execution Client.', selection: { exposure: 'disabled', selection: ['inspect'] }, selection_mode: 'disabled', tool_count: 1, provenance},
  {kind: 'tool', id: registration, raw_tool: 'measure', exposed_name: 'cad__tools__measure', selected: false, provenance},
];

async function openPanel(t: TestContext, connected = true, mode: 'all' | 'exact' = 'exact') {
  const h = await harness();
  let document = 'doc-1';
  let holdList = false;
  const entry: PluginInventoryEntry = {binding: 'cad', installation: reference, metadata: {name: 'cad', version: '1.2'}, installation_revision: 'installation', refresh_revision: 'refresh', relationship: 'owned', shadowed_scopes: [], desired_enabled: true, skill_count: 1, mcp_count: 1, diagnostics: []};
  function inventory(request: PluginList): MethodResult {
    const { section, target } = request;
    const data: PluginInventoryItem[] = !section ? [{kind: 'entry', item: entry}] : section === 'references' ? [{kind: 'reference', item: reference}] : components.filter(item => section === 'skills' ? item.kind === 'skill' : section === 'mcp' && item.kind !== 'skill').map(item => ({kind: 'component', item}));
    return {type: 'plugins', page: { target, revision: 'cut', authority: target.kind === 'workspace' ? 'client' : 'server', document_revision: document, directory_revision: 'directory', diagnostics: [], data, skill_selection_mode: mode, session: target.kind === 'session' ? {session_id: target.session_id, settings_revision: 7, desired_application: {input_revision:'settings', attempt:'1'}} : null }};
  }
  h.transport.scriptedReply = request => {
    if (request.method === 'plugin/list' && !holdList) return inventory(request.params);
    if (request.method === 'session/summary') return {type: 'session_summary', summary: summaryFor({id: h.session.sessionId, cwd:'/work/project', active_node:'node_35971be6-e9bb-724a-8955-82fe0e42e048', updated_at:'2026-01-01T00:00:00Z', ownership_generation:'1'})};
  };
  let focus: Component | undefined;
  let route!: (data: string) => { consume?: boolean } | undefined;
  t.mock.method(TUI.prototype, 'start', () => {});
  t.mock.method(TUI.prototype, 'stop', () => {});
  t.mock.method(TUI.prototype, 'requestRender', () => {});
  t.mock.method(TUI.prototype, 'setFocus', (item: Component) => { focus = item; });
  t.mock.method(TUI.prototype, 'addInputListener', (listener: typeof route) => { route = listener; return () => {}; });
  t.mock.method(h.host, 'shutdown', async () => undefined);
  t.mock.method(h.host, 'readSession', async () => sessionView());
  const app = new RustxTuiApp({host: h.host, session: connected ? h.session : undefined, sessionSettings: {cwd: '/work/project'}, resumePage: {sessions: []}});
  const running = app.run();
  t.after(async () => { await app.quit(); await running; h.client.close(); });
  function key(data: string) { if (!route(data)?.consume) focus?.handleInput?.(data); }
  function text(value: string) { for (const ch of value) key(ch); }
  function screen() { assert.ok(focus instanceof PopupFrame); focus.setViewportHeight(45); return focus.render(140).map(plainText).join('\n'); }
  await turn();
  if (!connected) key('\x1b');
  key(connected ? '\x10' : '/'); text('plugins'); key('\r'); await turn();
  assert.match(screen(), /Plugins · Global/);
  function choose(label: string) { text(label); assert.match(screen(), new RegExp(label, 'i')); key('\r'); }
  async function details() { key('\r'); await turn(); assert.match(screen(), /cad:check/); }
  async function action(label: string) { key('\r'); choose(label); await turn(); }
  return {...h, key, text, screen, choose, details, action, entry, hold: (value: boolean) => {holdList = value;}, document: (value: string) => {document = value;}, inventory};
}

test('pre-Session Global inventory supports Server import and marks both missing contexts', async t => {
  const h = await openPanel(t, false);
  assert.match(h.screen(), /Workspace \(unavailable\).*Session \(unavailable\)/);
  h.key('\x01'); assert.match(h.screen(), /Client unavailable/); h.key('\r');
  h.text('demo'); h.key('\r'); h.text('/incoming/demo'); h.key('\r');
  const write = await h.transport.nextPending('configuration/sourceWrite');
  assert.deepEqual(write.params, {target:{kind:'user'}, expected_revision:'directory', mutation:{kind:'plugin_directory',operation:{kind:'import',binding:'demo',source:{kind:'server',directory:'/incoming/demo'}}}});
  h.transport.respond(write.id, {type:'sources_written', revision:'new', configuration_revision:'1', diagnostics: [
    {boundary:{kind:'package_path'},code:'invalid',severity:'warning',relative_location:'assets/broken',message:'Skipped a broken link'},
  ]}); await turn();
  assert.match(h.screen(), /assets\/broken/);
  h.key('\t'); await turn(); assert.match(h.screen(), /Choose a Session first/);
});

test('shows the MCP preparation diagnostic in plugin details', async t => {
  const h = await openPanel(t);
  await h.details();
  assert.match(h.screen(), /Install missing-command on the Execution Client/);
});

test('list refresh, version check and force reload use distinct operations and receive fresh inventory', async t => {
  const h = await openPanel(t);
  h.key('\x12'); await turn(); assert.deepEqual(h.transport.log.matching('plugin/list').map(r => r.method === 'plugin/list' && r.params.target), [{kind:'user'}, {kind:'user'}]);
  assert.equal(h.transport.log.count('plugin/refresh'), 0);
  await h.details();
  for (const force of [false,true]) {
    await h.action(force ? 'Force reload' : 'Check version');
    const refresh = await h.transport.nextPending('plugin/refresh');
    assert.deepEqual(refresh.params, {target:{kind:'user'}, binding:'cad', expected_revision:'refresh', force});
    h.transport.respond(refresh.id, {type:'plugin_refreshed',result:{revision:'next-refresh',changed:force}}); await turn();
    assert.match(h.screen(), force ? /Refresh saved/ : /unchanged/);
  }
});

test('Workspace member edits and package actions use the listed document CAS. Conflicts reread without replay', async t => {
  const h = await openPanel(t);
  h.key('\t'); await turn(); await h.details();
  const target = {kind:'workspace', directory:'/work/project'};
  const address = {target, execution_session: h.session.sessionId};
  for (const [index, [label, mutation]] of ([
    ['Clear Skill', {unit:'plugin_skill_selected',name:'cad:check',selected:false}],
    ['Select tool measure', {unit:'source_tools',id:registration,authored:{ exposure:'disabled',selection:['inspect','measure'] }}],
    ['Root Agent Code Mode', {unit:'source_tools',id:registration,authored:{ exposure:'code_mode',selection:['inspect'] }}],
    ['Disable in Workspace', {unit:'plugin_package',binding:'cad',authored:{enabled:true,root:{enabled:false,code_mode:false}}}],
    ['Enable in Workspace', {unit:'plugin_package',binding:'cad',authored:{enabled:true,root:{enabled:true,code_mode:false}}}],
  ] as const).entries()) {
    await h.action(label); const write = await h.transport.nextPending('configuration/sourceWrite');
    assert.deepEqual(write.params, {...address, expected_revision:index ? 'doc-2' : 'doc-1', mutation:{kind:'config',mutation}});
    if (index === 0) {
      h.document('doc-2'); h.transport.respondError(write.id,{code:-32000,message:'Document changed',data:{kind:'source_conflict',scope:'workspace',expected:'doc-1',actual:'doc-2'}});
    } else h.transport.respond(write.id,{type:'sources_written',revision:'doc-2',configuration_revision:'2'});
    await turn(); assert.equal(h.transport.log.count('configuration/sourceWrite'),index+1);
  }
  h.key('\x1b'); await turn(); h.key('\x01'); h.choose('Client workspace'); await turn();
  h.text('demo'); h.key('\r'); h.text('incoming/demo'); h.key('\r');
  const write = await h.transport.nextPending('configuration/sourceWrite');
  assert.deepEqual(write.params, {...address,expected_revision:'directory',mutation:{kind:'plugin_directory',operation:{kind:'import',binding:'demo',source:{kind:'client',workspace:'/work/project',execution_session:h.session.sessionId,relative_directory:'incoming/demo'}}}});
});

test('Workspace enable follows the User installation without pinning it', async t => {
  const h = await openPanel(t);
  delete h.entry.installation;
  h.entry.desired_enabled = false;
  h.key('\t'); await turn(); await h.details();
  await h.action('Enable in Workspace');
  const write = await h.transport.nextPending('configuration/sourceWrite');
  const mutation = {
    kind:'config', mutation:{unit:'plugin_package',binding:'cad',authored:{enabled:true,root:{enabled:true,code_mode:false},reference:{scope:'user',binding:'cad'}}},
  };
  assert.equal(write.method, 'configuration/sourceWrite');
  assert.deepEqual(write.params.mutation, mutation);
});

test('Session bind, disable and restore send one choice under the Session settings revision', async t => {
  const h = await openPanel(t);
  h.key('\t'); h.key('\t'); await turn(); await h.details();
  const pin = {source:reference.source,name:reference.name,release:reference.release};
  for (const [label, value] of [['Bind in Session',{kind:'bind',reference:pin}],['Disable in Session',{kind:'disabled'}],['Restore inheritance',null]] as const) {
    await h.action(label); const write = await h.transport.nextPending('session/inputsWrite');
    assert.deepEqual(write.params, {session_id:h.session.sessionId, expected_revision:7, plugin_edit:{binding:'cad',value}});
    h.entry.local_override = value; h.transport.respond(write.id,{type:'session_inputs_written',revision:8}); await turn();
  }
  assert.equal(h.transport.log.count('configuration/sourceWrite'),0);
});

test('remove defaults to Cancel and submits the directory and installation fences once on confirmation', async t => {
  const h = await openPanel(t); await h.details(); await h.action('Remove installation');
  assert.match(h.screen(), /❯ Cancel/); h.key('\r'); assert.equal(h.transport.log.count('configuration/sourceWrite'),0);
  h.choose('Remove installation'); h.key('\t'); h.key('\r'); h.key('\r');
  const write = await h.transport.nextPending('configuration/sourceWrite');
  assert.deepEqual(write.params, {target:{kind:'user'},expected_revision:'directory',mutation:{kind:'plugin_directory',operation:{kind:'remove',binding:'cad',expected_installation:'installation'}}});
  assert.equal(h.transport.log.count('configuration/sourceWrite'),1);
});

test('Session application follows observed configuration changes from pending to applied', async t => {
  const h = await openPanel(t);
  h.entry.application = {state:'pending', applied_to_session:false};
  h.key('\t'); h.key('\t'); await turn();
  const application = {scope:h.session.sessionId, sources:[{kind:'user' as const}], version:'2', desired:{input_revision:'settings',attempt:'1'}, units:{capabilities:{status:'ready' as const}}};
  h.transport.notify({jsonrpc:'2.0', method:'configuration/changed', params:{application:applicationReceipt(application)}});
  await turn();
  assert.match(h.screen(), /application pending/);
  assert.match(h.screen(), /config applies after current work/);
  h.entry.application = {state:'applied', applied_to_session:true, adopted_ref:reference};
  h.transport.notify({jsonrpc:'2.0', method:'configuration/changed', params:{application:applicationReceipt({...application, version:'3', units:{capabilities:{status:'applied'}}})}});
  await turn();
  assert.match(h.screen(), /application applied/);
  assert.doesNotMatch(h.screen(), /config applies after current work/);
});

test('a delayed inventory cannot replace the current scope', async t => {
  const h = await openPanel(t); h.hold(true); h.key('\x12');
  const old = await h.transport.nextPending('plugin/list'); assert.equal(old.method,'plugin/list');
  h.hold(false); h.key('\t'); await turn();
  h.transport.respond(old.id, h.inventory({target:{kind:'user'},limit:32})); await turn();
  assert.match(h.screen(), /Plugins · Workspace/); assert.match(h.screen(), /client · \/work\/project/);
});

test('Workspace disable keeps inherited resource exclusions and source', async t => {
  const h = await openPanel(t);
  delete h.entry.installation;
  h.entry.effective_ref = reference;
  h.entry.relationship = 'inherited';
  h.entry.disabled_resources = ['hook:check'];
  h.key('\t'); await turn(); await h.details();
  await h.action('Disable in Workspace');
  const write = await h.transport.nextPending('configuration/sourceWrite');
  assert.equal(write.method, 'configuration/sourceWrite');
  assert.deepEqual(write.params.mutation, {
    kind: 'config', mutation: { unit: 'plugin_package', binding: 'cad',
      authored: { root: { enabled: false, code_mode: false } } },
  });
});

for (const mode of ['all', 'exact'] as const) {
  test(`TUI can lift a Web skill exclusion in ${mode} mode`, async t => {
    const h = await openPanel(t, true, mode);
    h.entry.effective_ref = reference;
    h.entry.authored = { enabled: true, disabled_resources: ['skill:check', 'hook:lint'] };
    await h.details();
    assert.match(h.screen(), /cad:check.*disabled in package/);
    await h.action('Enable skill');
    const write = await h.transport.nextPending('configuration/sourceWrite');
    assert.equal(write.method, 'configuration/sourceWrite');
    assert.deepEqual(write.params.mutation, { kind: 'config', mutation: {
      unit: 'plugin_package', binding: 'cad', authored: { enabled: true, disabled_resources: ['hook:lint'] },
    } });
  });
}

test('an inherited MCP switch preserves the Workspace call mode without claiming the package', async t => {
  const h = await openPanel(t);
  h.entry.relationship = 'inherited';
  h.entry.authored = { root: { enabled: true, code_mode: true } };
  h.entry.effective_ref = reference;
  h.key('\t'); await turn(); await h.details();
  await h.action('Disable mcp');
  const write = await h.transport.nextPending('configuration/sourceWrite');
  assert.equal(write.method, 'configuration/sourceWrite');
  assert.deepEqual(write.params.mutation, { kind: 'config', mutation: {
    unit: 'plugin_package', binding: 'cad', authored: { root: { enabled: true, code_mode: true }, disabled_resources: ['mcp:tools'] },
  } });
});
