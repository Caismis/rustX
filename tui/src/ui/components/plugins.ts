import { packageActivation } from '../../../../protocol/app-server/plugin-activation.ts';
import { fuzzyMatch, Input, matchesKey, truncateToWidth } from '@earendil-works/pi-tui';
import { readToolCatalog } from '../../../../protocol/app-server/tool-catalog.ts';
import type { ConfigMutation, PluginComponent, PluginDirectorySource, PluginListTarget, PluginRef, SessionPluginOverride, SourceMutation, SourcePolicyDocument } from '../../../../protocol/app-server/v101.ts';
import type { AppServerClient } from '../../app-server/client.ts';
import { readPluginInventory, type PluginInventory } from '../../app-server/plugins.ts';
import type { AppServerSession } from '../../app-server/session.ts';
import { compactDiagnostic } from '../../diagnostic-text.ts';
import { diagnosticLabel, pluginDetail, pluginRow, referenceLabel } from '../../presentation/plugins.ts';
import { sanitizeField } from '../../sanitize.ts';
import { role } from '../theme.ts';
import { ConfirmationView } from './confirmation.ts';
import { InspectionView } from './inspection-view.ts';
import { windowAroundSelected, type PopupContent } from './popup-frame.ts';
import { configurationSegment } from './status.ts';

type Scope = PluginListTarget['kind'];
const scopes = ['user', 'workspace', 'session'] as const;
const labels = { user: 'Global', workspace: 'Workspace', session: 'Session' };
type Choice = { label: string; choose: () => void };
type Registration = Extract<PluginComponent, { kind: 'mcp' }>;
type Screen = 'list' | 'detail' | 'actions' | 'catalog' | 'machine' | 'binding' | 'path' | 'confirm';

interface Options {
  client: AppServerClient;
  session?: AppServerSession;
  current: () => boolean;
  render: () => void;
  close: () => void;
  feedback: (level: 'info' | 'error', text: string) => void;
}

export class PluginPanel implements PopupContent {
  readonly #options: Options;
  readonly #input = new Input();
  #screen: Screen = 'list';
  #scope: Scope = 'user';
  #binding?: string;
  #workspace?: string;
  #inventory?: PluginInventory;
  #inspection?: InspectionView;
  #confirmation?: ConfirmationView;
  #catalog: Choice[] = [];
  #selected = 0;
  #height = 10;
  #epoch = 0;
  #writing = false;
  #message = '';
  #draft = { machine: 'server' as 'server' | 'client', binding: '', path: '' };

  constructor(options: Options) { this.#options = options; }
  get focused() { return this.#input.focused; }
  set focused(value: boolean) { this.#input.focused = value; }
  setBodyHeight(height: number) { this.#height = height; }
  invalidate() { this.#inspection?.invalidate(); }
  popupTitle() { return `Plugins · ${labels[this.#scope]}${this.#binding ? ` · ${sanitizeField(this.#binding)}` : ''}`; }
  popupFooter(): string[] {
    switch (this.#screen) {
      case 'list': return ['Tab scope · ↑↓ choose · type to search · Enter inspect', 'Ctrl+R refresh list' + (this.#canImport() ? ' · Ctrl+A add directory' : '') + ' · Esc close'];
      case 'detail': return ['↑↓/PgUp/PgDn scroll · Enter actions · Ctrl+R refresh · Tab scope · Esc back'];
      case 'confirm': return this.#confirmation!.popupFooter();
      case 'binding': return ['Enter set binding · Esc back'];
      case 'path': return ['Enter import into ' + labels[this.#scope] + ' · Esc edit binding'];
      default: return ['↑↓ choose · type to search · Enter select · Esc back'];
    }
  }

  start() {
    const off = this.#options.client.onNotification(notice => {
      if (notice.method === 'configuration/changed' && this.#scope === 'session' &&
          notice.params.application.scope === this.#options.session?.sessionId && !this.#writing) void this.#load();
    });
    void this.#load();
    return () => { this.#epoch++; off(); };
  }

  #current(epoch: number) {
    return epoch === this.#epoch && this.#options.current() && !this.#options.client.closed;
  }
  async #getWorkspace() {
    if (this.#workspace) return this.#workspace;
    const { summary } = await this.#options.client.call('session/summary', { session_id: this.#options.session!.sessionId }, 'session_summary');
    return summary.cwd;
  }
  #show(screen: Screen, value = '') {
    this.#screen = screen;
    this.#selected = 0;
    this.#input.setValue(value);
    this.#options.render();
  }
  async #load(message = '', restorePath = false) {
    const epoch = ++this.#epoch;
    this.#inventory = undefined;
    this.#inspection = undefined;
    this.#message = 'Loading inventory…';
    this.#show(this.#binding ? 'detail' : 'list');
    const { session, client } = this.#options;
    try {
      let target: PluginListTarget = { kind: 'user' };
      if (this.#scope !== 'user') {
        if (!session) throw new Error(`Current ${labels[this.#scope]} unavailable. Choose a Session first.`);
        if (this.#scope === 'session') target = { kind: 'session', session_id: session.sessionId };
        else {
          const directory = await this.#getWorkspace();
          if (!this.#current(epoch)) return;
          this.#workspace = directory;
          target = { kind: 'workspace', directory, execution_session: session.sessionId };
        }
      }
      const inventory = await readPluginInventory(client, target, this.#binding, () => this.#current(epoch));
      if (!this.#current(epoch)) return;
      this.#inventory = inventory;
      this.#message = message;
      if (inventory.entry) {
        this.#inspection = new InspectionView({ title: inventory.entry.binding, body: pluginDetail(inventory, inventory.entry) });
      } else {
        this.#binding = undefined;
        this.#show(restorePath && this.#canImport() ? 'path' : 'list', restorePath ? this.#draft.path : '');
      }
    } catch (error) {
      if (this.#current(epoch)) this.#message = [message, compactDiagnostic(error)].filter(Boolean).join(' · ');
    } finally { if (this.#current(epoch)) this.#options.render(); }
  }

  #live() { const auth = this.#inventory?.page.authority; return auth === 'server' || auth === 'client'; }
  #canImport() { return this.#live() && this.#scope !== 'session' && !!this.#inventory?.page.directory_revision; }

  async #mutate(operation: () => Promise<string>, importDraft = false) {
    if (this.#writing || !this.#live()) return;
    const epoch = ++this.#epoch;
    this.#writing = true;
    this.#message = 'Waiting for receipt…';
    this.#options.render();
    let message: string;
    let failed = false;
    try { message = await operation(); }
    catch (error) { failed = true; message = compactDiagnostic(error); }
    this.#writing = false;
    if (!this.#current(epoch)) return;
    this.#options.feedback(failed ? 'error' : 'info', message);
    if (importDraft && !failed) this.#draft = { machine: 'server', binding: '', path: '' };
    await this.#load(message, importDraft && failed);
  }

  #sourceWrite(mutation: SourceMutation, revision: string, message: string, importDraft = false) {
    const target = this.#inventory!.page.target;
    if (target.kind === 'session') return;
    void this.#mutate(async () => {
      const address = target.kind === 'workspace' ? {target: {kind: target.kind, directory: target.directory}, execution_session: target.execution_session} : {target};
      const { diagnostics } = await this.#options.client.call('configuration/sourceWrite', { ...address, expected_revision: revision, mutation }, 'sources_written');
      return [message, ...(diagnostics ?? []).map(diagnosticLabel)].join('  ');
    }, importDraft);
  }
  #config(mutation: ConfigMutation) {
    const revision = this.#inventory?.page.document_revision;
    if (revision) this.#sourceWrite({ kind: 'config', mutation }, revision, `Saved in ${labels[this.#scope]}.`);
  }
  #sessionEdit(value: SessionPluginOverride | null) {
    const { page, entry } = this.#inventory!;
    if (!entry || !page.session || page.target.kind !== 'session' || page.target.session_id !== page.session.session_id) return;
    const { session_id, settings_revision } = page.session;
    void this.#mutate(async () => {
      await this.#options.client.call('session/inputsWrite', { session_id, expected_revision: settings_revision, plugin_edit: { binding: entry.binding, value } }, 'session_inputs_written');
      return 'Session choice saved.';
    });
  }
  #bind(ref: PluginRef) {
    const { source, name, release } = ref;
    if (this.#scope === 'session') return this.#sessionEdit({ kind: 'bind', reference: { source, name, release } });
    const entry = this.#inventory!.entry!;
    const { scope, binding } = source;
    this.#config({ unit: 'plugin_package', binding: entry.binding, authored: { ...entry.authored, enabled: true,
      ...(entry.authored?.disabled_resources && { disabled_resources: entry.authored.disabled_resources.filter(key => key !== 'package') }),
      reference: { scope, binding, ...(release.kind === 'version' && { version: release.version }) } } });
  }
  #actions(): Choice[] {
    const inventory = this.#inventory;
    if (!inventory?.entry || !this.#live()) return [];
    const { entry, page } = inventory;
    const scope = labels[this.#scope];
    const choices: Choice[] = [];
    const add = (label: string, choose: () => void) => choices.push({ label, choose });
    if (this.#scope === 'session' ? page.session?.session_id === this.#options.session?.sessionId : page.document_revision) {
      const inherited = this.#scope === 'workspace' && entry.effective_ref?.source.scope === 'user'
        ? { scope: entry.effective_ref.source.scope, binding: entry.effective_ref.source.binding } : undefined;
      if (this.#scope !== 'session') {
        const user = this.#scope === 'workspace' && inventory.references.find(ref => ref.source.scope === 'user');
        const reference = entry.authored?.reference ?? inherited ?? (!entry.installation && user
          ? { scope: user.source.scope, binding: user.source.binding } : undefined);
        if (entry.installation || reference || entry.authored?.disabled_resources?.includes('package')) add(`Enable in ${scope}`, () => this.#config({ unit: 'plugin_package', binding: entry.binding,
          authored: packageActivation(entry, true, reference) }));
      }
      for (const ref of inventory.references) add(`Bind in ${scope} · ${referenceLabel(ref)}`, () => this.#bind(ref));
      add(`Disable in ${scope}`, () => this.#scope === 'session' ? this.#sessionEdit({kind: 'disabled'}) : this.#config({unit: 'plugin_package', binding: entry.binding, authored: packageActivation(entry, false, entry.authored?.reference ?? inherited)}));
      if (entry.local_override || entry.authored) add(`Restore inheritance in ${scope}`, () => this.#scope === 'session' ? this.#sessionEdit(null) : this.#config({unit: 'plugin_package', binding: entry.binding, authored: null}));
    }
    if (entry.refresh_revision) for (const force of [false, true]) add(`${force ? 'Force reload' : 'Check version'} in ${scope}`, () => {
      void this.#mutate(async () => {
        const { result } = await this.#options.client.call('plugin/refresh', {target: page.target, binding: entry.binding, expected_revision: entry.refresh_revision!, force}, 'plugin_refreshed');
        return result.changed ? 'Refresh saved.' : 'Version checked · unchanged.';
      });
    });
    if (this.#scope !== 'session' && page.document_revision) choices.push(...this.#componentActions(inventory));
    if (this.#canImport() && entry.installation_revision) add(`Remove installation from ${scope}`, () => {
      this.#confirmation = new ConfirmationView({ title: 'Remove installation', subject: `${scope} · ${entry.binding}`, warning: 'Remove the package directory? Saved bindings may become unavailable.', confirmLabel: 'Remove installation',
        onCancel: () => this.#show('actions'), onConfirm: () => this.#sourceWrite({kind: 'plugin_directory', operation: {kind: 'remove', binding: entry.binding, expected_installation: entry.installation_revision!}}, page.directory_revision!, 'Installation removed.') });
      this.#show('confirm');
    });
    return choices;
  }
  #componentActions(inventory: PluginInventory): Choice[] {
    const choices: Choice[] = [];
    const addSwitch = (kind: string, name: string) => {
      const entry = inventory.entry;
      if (!entry?.desired_enabled || !entry.effective_ref) return;
      const key = `${kind}:${name}`;
      const inherited = this.#scope === 'workspace' && entry.relationship === 'inherited';
      const disabled = new Set(inherited ? entry.authored?.disabled_resources : entry.authored?.disabled_resources ?? entry.disabled_resources);
      if (inherited && entry.disabled_resources?.includes(key) && !disabled.has(key)) return;
      const enable = disabled.delete(key);
      if (!enable) disabled.add(key);
      const source = entry.effective_ref.source;
      const reference = entry.authored?.reference ?? (source.scope === 'user' && this.#scope === 'workspace'
        ? { scope: source.scope, binding: source.binding } : undefined);
      const disabled_resources = [...disabled].sort();
      const authored = inherited ? (disabled.size || entry.authored?.root ? { ...entry.authored, disabled_resources } : null)
        : { ...entry.authored, enabled: true, ...(reference && { reference }), disabled_resources };
      choices.push({ label: `${enable ? 'Enable' : 'Disable'} ${kind} · ${name} in package`, choose: () => this.#config({
        unit: 'plugin_package', binding: entry.binding,
        authored,
      }) });
    };
    for (const item of inventory.components) {
      if (item.kind === 'skill') {
        addSwitch('skill', item.raw_name);
        const mode = inventory.page.skill_selection_mode;
        if (mode && item.selected != null && (!item.selected || mode === 'exact')) choices.push({ label: `${item.selected ? 'Clear' : 'Select'} Skill ${item.name}`, choose: () => this.#config({unit: 'plugin_skill_selected', name: item.name, selected: !item.selected}) });
      } else if (item.kind === 'mcp') {
        addSwitch('mcp', item.raw_server);
        const policy = item.selection;
        if (item.selection_mode != null) {
          const selection = policy?.selection ?? 'all';
          for (const [exposure, label] of [['direct', 'Direct'], ['code_mode', 'Code Mode'], ['disabled', 'Disabled']] as const) {
            if (exposure !== policy?.exposure) choices.push({ label: `Root Agent ${label} · ${item.id}`, choose: () => this.#config({
              unit: 'source_tools', id: item.id, authored: { ...policy, exposure, selection },
            }) });
          }
          if (selection !== 'all') choices.push({ label: `All tools · ${item.id}`, choose: () => this.#config({
            unit: 'source_tools', id: item.id, authored: { ...policy, exposure: policy?.exposure ?? 'disabled', selection: 'all' },
          }) });
          if (policy) choices.push({ label: `${this.#scope === 'workspace' ? 'Use Global' : 'Remove'} Root Agent policy · ${item.id}`,
            choose: () => this.#config({ unit: 'source_tools', id: item.id, authored: null }) });
        }
        if (item.probe_revision && (item.runs_on !== 'execution_client' || this.#options.session)) choices.push({label: `Browse tool catalog · ${item.id}`, choose: () => { void this.#browse(item); }});
      } else if (item.kind === 'resource') {
        if (!item.disabled_by_package) addSwitch(item.resource, item.name);
      } else {
        const server = inventory.components.find((component): component is Registration => component.kind === 'mcp' && component.id === item.id);
        if (server?.selection_mode != null) choices.push(this.#toolChoice(server, item.raw_tool));
      }
    }
    return choices;
  }
  #toolChoice(server: Registration, name: string): Choice {
    const policy = server.selection;
    const selection = policy?.selection;
    const exact: readonly string[] = Array.isArray(selection) ? selection : [];
    const selected = exact.includes(name);
    const [first, ...rest] = selected ? exact.filter(item => item !== name) : [...exact, name];
    const retained = new Set(first ? [first, ...rest] : [name]);
    const overrides = Object.entries(policy?.tool_exposure ?? {}).filter(([key]) => retained.has(key));
    const authored: SourcePolicyDocument = first ? { exposure: policy?.exposure ?? 'disabled', selection: [first, ...rest] }
      : { exposure: 'disabled', selection: [name] };
    if (overrides.length) authored.tool_exposure = Object.fromEntries(overrides);
    return { label: `${selection === 'all' ? 'Keep only' : selected ? 'Clear' : 'Select'} tool ${name} · ${server.id}`,
      choose: () => this.#config({ unit: 'source_tools', id: server.id, authored }) };
  }
  async #browse(server: Registration, refresh = false) {
    const target = this.#inventory!.page.target;
    const owner = server.provenance.reference.source.scope;
    if (target.kind === 'session' || !server.probe_revision) return;
    const epoch = ++this.#epoch;
    const current = () => this.#current(epoch);
    this.#catalog = [];
    this.#message = 'Reading tool catalog…';
    this.#show('catalog');
    const reload = { label: 'Refresh tool catalog', choose: () => { void this.#browse(server, true); } };
    try {
      const { sources: [source] } = await readToolCatalog({ toolCatalog: async (source, cursor, expected_scope, _signal, refresh) => {
        const response = await this.#options.client.call('tools/catalog', {
          target, execution_session: this.#options.session?.sessionId, source, cursor, expected_scope, refresh,
        }, 'workflow_tool_catalog');
        return response.catalog;
      } }, server.id, owner, { owns: current, refresh });
      if (!current()) return;
      if (!source) throw new Error('Missing source in tool catalog');
      this.#message = `Catalog · ${source.state}`;
      this.#catalog = [reload, ...(source.state === 'listed' && server.selection_mode != null
        ? source.tools.map(tool => this.#toolChoice(server, tool.name)) : [])];
    } catch (error) {
      if (!current()) return;
      this.#message = compactDiagnostic(error);
      this.#catalog = [reload];
    }
    if (current()) this.#options.render();
  }

  async #machine(machine: 'server' | 'client') {
    const epoch = ++this.#epoch;
    if (machine === 'client') {
      try {
        const directory = await this.#getWorkspace();
        if (!this.#current(epoch)) return;
        this.#workspace = directory;
      } catch (error) { if (this.#current(epoch)) await this.#load(compactDiagnostic(error)); return; }
    }
    this.#draft.machine = machine;
    this.#show('binding', this.#draft.binding);
  }
  #import() {
    if (!this.#canImport()) return;
    const { machine, path, binding } = this.#draft;
    const source: PluginDirectorySource = machine === 'server' ? {kind: 'server', directory: path} : {
      kind: 'client', workspace: this.#workspace!, execution_session: this.#options.session!.sessionId, relative_directory: path,
    };
    this.#sourceWrite({kind: 'plugin_directory', operation: {kind: 'import', binding, source}}, this.#inventory!.page.directory_revision!, 'Directory imported. Choose a binding to enable it.', true);
  }
  #choices(): Choice[] {
    if (this.#screen === 'actions') return this.#actions();
    if (this.#screen === 'catalog') return this.#catalog;
    if (this.#screen === 'machine') return (this.#options.session ? ['server', 'client'] as const : ['server'] as const).map(machine => ({ label: `From ${machine === 'server' ? 'Server' : 'Client workspace'}`, choose: () => { void this.#machine(machine); } }));
    return this.#inventory?.entries.map(entry => ({label: pluginRow(entry), choose: () => { this.#binding = entry.binding; void this.#load(); }})) ?? [];
  }
  #filtered() {
    const query = this.#input.getValue();
    return this.#choices().filter(choice => !query || fuzzyMatch(query, choice.label).matches);
  }
  handleInput(data: string) {
    if (!this.#options.current() || this.#options.client.closed || this.#writing) return;
    if (this.#screen === 'confirm') { this.#confirmation!.handleInput(data); return; }
    if (matchesKey(data, 'escape')) {
      this.#epoch++;
      if (this.#screen === 'list') this.#options.close();
      else if (this.#screen === 'detail') { this.#binding = undefined; void this.#load(); }
      else if (this.#screen === 'path') { this.#draft.path = this.#input.getValue(); this.#show('binding', this.#draft.binding); }
      else if (this.#screen === 'binding') { this.#draft.binding = this.#input.getValue(); this.#show('machine'); }
      else if (this.#screen === 'catalog') this.#show('actions');
      else this.#show(this.#binding ? 'detail' : 'list');
      return;
    }
    if (this.#screen === 'list' || this.#screen === 'detail') {
      if (matchesKey(data, 'tab')) {
        this.#scope = scopes[(scopes.indexOf(this.#scope) + 1) % scopes.length]!;
        this.#binding = undefined;
        this.#draft = {machine: 'server', binding: '', path: ''};
        void this.#load(); return;
      }
      if (matchesKey(data, 'ctrl+r')) { void this.#load(); return; }
    }
    if (this.#screen === 'detail') {
      if (matchesKey(data, 'enter') && this.#actions().length) this.#show('actions');
      else this.#inspection?.handleInput(data);
      return;
    }
    if (this.#screen === 'list' && matchesKey(data, 'ctrl+a') && this.#canImport()) { this.#show('machine'); return; }
    if (this.#screen === 'binding' || this.#screen === 'path') {
      if (matchesKey(data, 'enter')) {
        const value = this.#input.getValue();
        if (!value.trim()) return;
        if (this.#screen === 'binding') { this.#draft.binding = value; this.#show('path', this.#draft.path); }
        else { this.#draft.path = value; this.#import(); }
      } else this.#input.handleInput(data);
      return;
    }
    const choices = this.#filtered();
    if (matchesKey(data, 'enter')) choices[this.#selected]?.choose();
    else if (matchesKey(data, 'up')) this.#selected = Math.max(0, this.#selected - 1);
    else if (matchesKey(data, 'down')) this.#selected = Math.min(this.#selected + 1, Math.max(0, choices.length - 1));
    else { this.#input.handleInput(data); this.#selected = 0; }
  }
  render(width: number): string[] {
    if (this.#screen === 'confirm') { this.#confirmation!.setBodyHeight(this.#height); return this.#confirmation!.render(width); }
    const { page } = this.#inventory ?? {};
    const header = [scopes.map(scope => `${scope === this.#scope ? '▸' : ''}${labels[scope]}${scope !== 'user' && !this.#options.session ? ' (unavailable)' : ''}`).join('  ')];
    if (page) {
      const target = page.target;
      header.push(`${page.authority === 'last_observed' ? 'Last observed (stale)' : page.authority}${target.kind === 'workspace' ? ` · ${target.directory}` : target.kind === 'session' ? ` · ${target.session_id}` : ''}`);
      const app = this.#options.session?.application;
      const desired = page.session?.desired_application;
      if (app && page.session?.session_id === app.scope && desired && desired.attempt === app.desired.attempt && desired.input_revision === app.desired.input_revision) {
        const segment = configurationSegment(app);
        if (segment) header.push(segment.text);
      }
      if (this.#screen === 'list') header.push(...page.diagnostics.map(diagnosticLabel));
    }
    if (this.#message) header.push(sanitizeField(this.#message));
    let body: string[];
    if (this.#screen === 'detail') {
      this.#inspection?.setBodyHeight(Math.max(1, this.#height - header.length));
      body = this.#inspection?.render(width) ?? [];
    } else if (this.#screen === 'binding' || this.#screen === 'path') {
      header.push(`Import from ${this.#draft.machine} into ${labels[this.#scope]}`);
      header.push(this.#screen === 'binding' ? 'Binding name' : `${this.#draft.binding} · ${this.#draft.machine === 'client' ? `Directory relative to ${this.#workspace}` : 'Server directory path'}`);
      body = this.#input.render(width);
    } else {
      if (this.#screen === 'machine') header.push(`Source machine for import into ${labels[this.#scope]}${this.#options.session ? '' : ' · Client unavailable'}`);
      header.push(`Search ${this.#input.render(Math.max(1, width - 7))[0] ?? ''}`);
      const choices = this.#filtered();
      const {start, end} = windowAroundSelected(choices.length, this.#selected, Math.max(1, this.#height - header.length), () => 1);
      body = choices.slice(start, end).map((choice, index) => `${index + start === this.#selected ? '❯' : ' '} ${sanitizeField(choice.label)}`);
      if (!body.length && page) body.push(role.meta('No matching entries.'));
    }
    return [...header.slice(0, Math.max(0, this.#height - Math.min(body.length, 1))), ...body].slice(0, this.#height).map(line => truncateToWidth(line, width, '…'));
  }
}
