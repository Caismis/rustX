import { expect, vi } from 'vitest';
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createActor } from 'xstate';
import { useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import type { AppServerClient } from '../src/client/app-server';
import { ConnectionController } from '../src/connection/controller';
import type { SourceMutation, SourceSettings } from '../../protocol/app-server/v101';
import { mutationOutcome, settingsTargetMachine, type SettingsTargetContext } from '../src/app/settings/machines/settings-target';
import type { ConfigurationPort, WriteOutcome } from '../src/app/settings/machines/port';
import { SettingsActorContext } from '../src/app/settings/machines/react';
import { SourceContext } from '../src/app/settings/source-context';
import { settingsTargetKey, userSettingsTarget, workspaceSettingsTarget, type SettingsTarget } from '../src/app/settings/projection';
import { settingsNavigationMachine, type SettingsNavigationActor, type SettingsPage } from '../src/app/settings/machines/navigation';
import { Settings, type SettingsProps } from '../src/app/settings/Settings';
import { PageTransactionProvider, PageTransactionFooter } from '../src/app/settings/forms/bridge';
import { NavigationGuardProvider } from '../src/app/settings/forms/guard';
import {ResourceSurface} from '../src/app/resources/ResourceSurface';
import type {ResourceModule} from '../src/app/resources/types';
import {WorkspaceAuthority} from '../src/workspaces/authority';
import {WorkspaceAssociations} from '../src/workspaces/associations';
import { cfg3Source } from './cfg3-data';
import { configurationSystem, type SettingsTargetActor } from '../src/app/settings/machines/system';

export function sameRevision(source: SourceSettings, revision: string): SourceSettings {
  const next = structuredClone(source);
  next.user.revision = revision;
  if (next.workspace) next.workspace.revision = revision;
  next.user_mcp.revision = revision;
  if (next.workspace_mcp) next.workspace_mcp.revision = revision;
  next.agents = next.agents.map(entry => ({ ...entry, source: { ...entry.source, revision } }));
  next.absent_resource_revision = revision;
  return next;
}

export function settingsAuthority(source: SourceSettings = cfg3Source(), options: {
  write?: (expected: string, mutation: SourceMutation) => Promise<WriteOutcome>;
  reread?: () => Promise<SourceSettings>;
} = {}) {
  let reads = 0;
  const writes = vi.fn<(mutation: SourceMutation, expected: string) => void>();
  const port: ConfigurationPort = {
    ownsReread: false,
    publication: () => undefined,
    read: () => reads++ && options.reread ? options.reread() : Promise.resolve(structuredClone(source)),
    write: (expected, mutation) => {
      writes(mutation, expected);
      return options.write ? options.write(expected, mutation) : Promise.reject(new Error('native refused this fixture write'));
    },
    reconcile: async () => {},
  };
  const actor = createActor(settingsTargetMachine, {
    input: {
      target: source.target.kind === 'user' ? userSettingsTarget : workspaceSettingsTarget('A', 'A'),
      port, connection: 'connected', generation: 1, publication: undefined,
    },
  });
  actor.start();
  actor.send({ type: 'ATTACH' });
  return { actor, writes, context: () => actor.getSnapshot().context as SettingsTargetContext };
}

export function InSettings({ actor, source, children }: { actor: ReturnType<typeof settingsAuthority>['actor']; source?: SourceSettings; children: ReactNode }) {
  return <SettingsActorContext value={actor}><SourceContext value={source}>{children}</SourceContext></SettingsActorContext>;
}

export async function renderEditor(node: ReactNode, options: {
  source?: SourceSettings; context?: SourceSettings;
  write?: (expected: string, mutation: SourceMutation) => Promise<WriteOutcome>;
  reread?: () => Promise<SourceSettings>;
} = {}) {
  const authority = settingsAuthority(options.source ?? options.context ?? cfg3Source(), { write: options.write, reread: options.reread });
  const view = render(<InSettings actor={authority.actor} source={options.context}><NavigationGuardProvider><PageTransactionProvider>{node}<PageTransactionFooter /></PageTransactionProvider></NavigationGuardProvider></InSettings>);
  await waitFor(() => expect(authority.context().observation).toBeTruthy());
  const advanced = screen.queryByRole('dialog', { name: /^Model / });
  if (advanced) fireEvent.click(within(advanced).getByRole('button', { name: 'Advanced configuration' }));
  await waitFor(() => expect(document.querySelector('[data-json-editor-loading]')).toBeNull());
  const rerender = (next: ReactNode) => view.rerender(<InSettings actor={authority.actor} source={options.context}><NavigationGuardProvider><PageTransactionProvider>{next}<PageTransactionFooter /></PageTransactionProvider></NavigationGuardProvider></InSettings>);
  return { ...authority, view, rerender };
}

export function openSettingsNavigation(target: SettingsTarget, page?: SettingsPage): SettingsNavigationActor {
  const navigation = createActor(settingsNavigationMachine, { input: { lookup: async () => ({ kind: 'retired' }) } });
  navigation.start();
  navigation.send({ type: 'OPEN', target });
  if (page) navigation.send({ type: 'SELECT', page });
  return navigation;
}

let resourceNavigation: ((module:ResourceModule|undefined)=>void)|undefined;
let resourceModule:ResourceModule|undefined;
let contractAuthority: (() => SettingsTargetActor) | undefined;

export function SettingsSurface({ target, initialPage, navigation, connection, ...props }: Omit<SettingsProps, 'navigation' | 'connection'> & {
  client: AppServerClient; target: SettingsTarget; initialPage?: SettingsPage;
  navigation?: SettingsNavigationActor; connection?: ConnectionController;
}) {
  const [actor] = useState(() => navigation ?? openSettingsNavigation(target, initialPage));
  const [controller] = useState(() => connection ?? new ConnectionController(props.client));
  const [module,setModule]=useState<ResourceModule>();
  const [workspaceAuthority]=useState(()=>new WorkspaceAuthority(props.host!));
  const [associations]=useState(()=>new WorkspaceAssociations(props.client,workspaceAuthority));
  useLayoutEffect(()=>{resourceNavigation=setModule;resourceModule=module;return()=>{resourceNavigation=undefined;resourceModule=undefined;};},[module]);
  useLayoutEffect(() => {
    const authority = () => configurationSystem(props.client).settingsTarget(target, () => props.host);
    contractAuthority = authority;
    return () => { if (contractAuthority === authority) contractAuthority = undefined; };
  }, [props.client, props.host, target]);
  const opened = useRef(settingsTargetKey(target));
  useLayoutEffect(() => {
    if (opened.current === settingsTargetKey(target)) return;
    opened.current = settingsTargetKey(target);
    actor.send({ type: 'OPEN', target });
  }, [actor, target]);
  return <NavigationGuardProvider><div hidden={!!module}><Settings {...props} visible={props.visible!==false&&!module} navigation={actor} connection={controller}/></div>
    {(['subagents','mcp','skills'] as const).map(kind=><ResourceSurface key={kind} module={kind} visible={module===kind} client={props.client} host={props.host!} authority={workspaceAuthority} associations={associations} initialWorkspace={target.kind==='workspace'?target.id:undefined}/>)}</NavigationGuardProvider>;
}

export async function openSettingsPage(name: string) {
  await act(async()=>resourceNavigation?.(undefined));
  fireEvent.click(screen.getByRole('tab', { name }));
  await screen.findByRole('tab', { name, selected: true });
  if (name === 'Models') {
    for (const title of ['Default model for new Sessions']) {
      const trigger = screen.queryByRole('button', { name: title, expanded: false });
      if (trigger) fireEvent.click(trigger);
    }
  }
}

export function showSettings() { act(()=>resourceNavigation?.(undefined)); }
export async function newSubagent(name: string) {
 fireEvent.click(screen.getByRole('button', { name: 'New subagent' }));
 const form = await screen.findByRole('form', { name: 'New subagent' });
 fireEvent.change(within(form).getByLabelText('Name'), { target: { value: name } });
}

export async function openResourceModule(module:ResourceModule, lifecycle: 'ready' | 'failed' = 'ready') {
 await act(async()=>resourceNavigation?.(module));
 await waitFor(()=>expect(document.querySelector(`[data-resource-module="${module}"][data-lifecycle="${lifecycle}"]`)).toBeTruthy());
}

export async function openResourceRow(name: string) {
  const card = screen.queryByRole('listitem', { name });
  if (resourceModule === 'mcp' && card) {
    fireEvent.click(within(card).getByRole('button', { name: `Actions for ${name}` }));
    fireEvent.click(await screen.findByRole('menuitem', { name: 'Edit info' }));
    return;
  }
  const provider = screen.queryByRole('button', { name: `${name} →` });
  // Resource rows expose their opening gesture as the row's first button;
  // the row container itself is presentational so nested actions stay valid ARIA.
  fireEvent.click(card ? within(card).getAllByRole('button')[0] : provider ?? await screen.findByRole('row', { name }));
  const modelDialog = screen.queryByRole('dialog', { name: /^Model / });
  if (modelDialog) fireEvent.click(within(modelDialog).getByRole('button', { name: 'Advanced configuration', expanded: false }));
}

export function selectMcpDetailTab(name: 'Connection' | 'Permissions') {
  fireEvent.click(screen.getByRole('tab', { name }));
}

export async function settingsReady() {
  await waitFor(() => expect(document.querySelector('[data-lifecycle=ready]')).toBeTruthy());
}

export function currentSettingsPage(): string {
  return screen.getByRole('tab', { selected: true }).textContent ?? '';
}

export function settingsActor() {
  if (!contractAuthority) throw new Error('No Settings surface mounted');
  return contractAuthority();
}
export function settingsContext() {
  if (!contractAuthority) throw new Error('No Settings surface mounted');
  return contractAuthority().getSnapshot().context;
}
export function settingsOutcome() {
  if (!contractAuthority) throw new Error('No Settings surface mounted');
  return mutationOutcome(contractAuthority().getSnapshot());
}
export async function waitForSettingsSave() {
  await waitFor(() => expect(settingsOutcome().kind).toBe('saved'));
}
export function observedRevision(expected?: string) {
  const { observation, target } = settingsContext();
  const revision = target.kind === 'user' ? observation?.user.revision : observation?.workspace?.revision;
  return revision !== undefined && (expected === undefined || revision === expected) ? revision : null;
}
export async function waitForSettingsRevision(expected?: string) {
  await waitFor(() => expect(observedRevision(expected)).toBeTruthy());
}

export async function providerAction(name: string, scope: { getByRole: typeof screen.getByRole } = screen) {
  fireEvent.click(scope.getByRole('button', { name: 'Provider actions' }));
  fireEvent.click(await screen.findByRole('menuitem', { name }));
}

export async function chooseOption(label: string, option: string, scope: { getByRole: typeof screen.getByRole } = screen) {
  fireEvent.click(scope.getByRole('combobox', { name: (accessible: string) => accessible.endsWith(label) }));
  const item = await screen.findByRole('option', { name: option });
  fireEvent.pointerDown(item);
  fireEvent.click(item);
}

export async function confirmAction(label: string, scope: { getByRole: typeof screen.getByRole } = screen) {
  fireEvent.click(scope.getByRole('button', { name: label }));
  fireEvent.click(within(await confirmation(label)).getByRole('button', { name: label }));
}

export function confirmation(label: string) {
  return screen.findByRole(label.startsWith('Use global default') ? 'dialog' : 'alertdialog', { name: /\?$/ });
}

export async function cancelAction(label: string) {
  fireEvent.click(screen.getByRole('button', { name: label }));
  const dialog = await confirmation(label);
  fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));
  await waitFor(() => expect(dialog.isConnected).toBe(false));
}

export function enableWorkspaceCustomization() {
  const toggle = screen.getByRole('switch', { name: 'Follow global settings' });
  if (toggle.getAttribute('aria-checked') === 'true') fireEvent.click(toggle);
}

export function followGlobalSettings() {
  const toggle = screen.getByRole('switch', { name: 'Follow global settings' });
  if (toggle.getAttribute('aria-checked') === 'false') fireEvent.click(toggle);
}
