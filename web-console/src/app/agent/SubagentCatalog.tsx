/* Copyright (c) 2026 DeepSeek. MIT. Catalog tree and hover/focus behavior adapted from ui-subagent/SubagentHeaderLineage; see PROVENANCE.md. */
import { useEffect, useRef, useState, type ReactNode, type KeyboardEvent } from 'react';
import type { RuntimeClientAgent } from '../../../../protocol/app-server/v91';
import type { WorkflowChild } from '../../bindings/workflow-children';
import { useTranslation } from '../../locale/react';
import { StateDot } from '../../presentation/primitives/StateDot';
import { Tooltip } from '../../presentation/primitives/Tooltip';
import { IconChevronDownOutline14, IconChevronRightOutline14 } from '../../presentation/primitives/icons';
import { useSubagents } from './subagent-context';
import { agentDot, agentRunning, agentStatus, agentDuration } from './subagent-state';
import { formatDuration, formatTokens } from './token-format';
import { workflowDot, workflowStatus } from './workflow-state';
import { subagentCatalogCss } from './subagentCatalogCss';
import { Button } from '@/components/ui/button';
import type { useAgentCatalog } from './useAgentCatalog';
import { Popover, PopoverPopup } from '@/components/ui/popover';

function SwitcherIcon() {
  return <svg width="16" height="16" viewBox="0 0 20 20" fill="none" aria-hidden="true">
    <path d="M5.99951 12.7L8.95546 14.9478C9.40011 15.2859 9.62244 15.455 9.87526 15.488C9.95774 15.4988 10.0413 15.4988 10.1238 15.488C10.3766 15.455 10.5989 15.2859 11.0436 14.9478L13.9995 12.7" stroke="currentColor" strokeWidth="1.5"/>
    <path d="M13.9995 7.7417L11.0436 5.49387C10.5989 5.15574 10.3766 4.98668 10.1238 4.95362C10.0413 4.94283 9.95775 4.94283 9.87527 4.95362C9.62245 4.98668 9.40012 5.15574 8.95547 5.49387L5.99952 7.7417" stroke="currentColor" strokeWidth="1.5"/>
  </svg>;
}
/** Durable Agent roots and finite Workflow references share navigation, never controls. */
export function SubagentMenu({ catalog, agents, workflowChildren = [], limited, selected, label, openChild, openTitle }: { catalog?: ReturnType<typeof useAgentCatalog>; agents: RuntimeClientAgent[]; workflowChildren?: readonly WorkflowChild[]; limited?: boolean; selected?: string; label: string; openChild: (id: string) => void; openTitle?: () => void }) {
  const tx = useTranslation(), scope = useSubagents()!;
  const inventory = (catalog?.agents ?? scope.agents).filter(agent => !scope.oneShot?.has(agent.agent_id));
  const [open, setOpen] = useState(false), [expanded, setExpanded] = useState<ReadonlySet<string>>(new Set()), [now, setNow] = useState(Date.now);
  const trigger = useRef<HTMLButtonElement>(null), menu = useRef<HTMLDivElement>(null), pinned = useRef(false);
  const hoverOpen = useRef<ReturnType<typeof setTimeout> | undefined>(undefined), hoverClose = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const cancelOpen = () => { clearTimeout(hoverOpen.current); hoverOpen.current = undefined; };
  const cancelClose = () => { clearTimeout(hoverClose.current); hoverClose.current = undefined; };
  const close = (restore = false) => { cancelOpen(); cancelClose(); pinned.current = false; setOpen(false); setExpanded(new Set()); if (restore) trigger.current?.focus({ preventScroll: true }); };
  const scheduleOpen = () => { cancelOpen(); cancelClose(); if (!open) hoverOpen.current = setTimeout(() => setOpen(true), 150); };
  const scheduleClose = () => { cancelOpen(); cancelClose(); if (!pinned.current) hoverClose.current = setTimeout(() => close(), 120); };
  const items = () => [...(menu.current?.querySelectorAll<HTMLElement>('[role=treeitem]:not([aria-disabled="true"])') ?? [])];
  const focusAt = (index: number) => { const rows = items(); if (rows.length) rows[(index + rows.length) % rows.length].focus({ preventScroll: true }); };
  useEffect(() => () => { cancelOpen(); cancelClose(); }, []);
  useEffect(() => {
    if (!open || !pinned.current) return undefined;
    const frame = requestAnimationFrame(() => focusAt(0));
    return () => cancelAnimationFrame(frame);
  }, [open]);
  const changePage = async (offset: number) => {
    setExpanded(new Set());
    await catalog?.load(offset);
    if (pinned.current) requestAnimationFrame(() => focusAt(0));
  };
  useEffect(() => {
    if (!open || !inventory.some(agentRunning)) return;
    setNow(Date.now()); const clock = setInterval(() => setNow(Date.now()), 1000); return () => clearInterval(clock);
  }, [open, scope.agents]);
  const navigate = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.nativeEvent.isComposing || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    const index = items().indexOf(document.activeElement as HTMLElement);
    if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); close(true); }
    else if (event.key === 'Home') { event.preventDefault(); focusAt(0); }
    else if (event.key === 'End') { event.preventDefault(); focusAt(items().length - 1); }
    else if (event.key === 'ArrowDown') { event.preventDefault(); focusAt(index + 1); }
    else if (event.key === 'ArrowUp') { event.preventDefault(); focusAt(index < 0 ? items().length - 1 : index - 1); }
  };
  const toggle = (id: string) => setExpanded(previous => {
    const next = new Set(previous);
    if (!next.has(id)) next.add(id);
    else {
      const collapse = (parent: string) => { next.delete(parent); inventory.filter(agent => agent.parent_agent_id === parent && next.has(agent.agent_id)).forEach(agent => collapse(agent.agent_id)); };
      collapse(id);
    }
    return next;
  });
  const rows = (entries: RuntimeClientAgent[], level = 1, lineage: ReadonlySet<string> = new Set()): ReactNode => entries.map(agent => {
    if (lineage.has(agent.agent_id)) return null;
    const children = inventory.filter(child => child.parent_agent_id === agent.agent_id && !lineage.has(child.agent_id));
    const branch = children.length > 0, isExpanded = expanded.has(agent.agent_id), current = agent.agent_id === selected;
    const metrics = scope.metrics[agent.agent_id], usage = metrics?.statistics.reported_usage;
    const duration = metrics && formatDuration(Math.floor(agentDuration(metrics, now) / 1000) * 1000, tx);
    const select = () => { openChild(agent.agent_id); close(); };
    return <div key={agent.agent_id} className={subagentCatalogCss.node}>
      <div role="treeitem" tabIndex={0} aria-level={level} aria-current={current || undefined} aria-expanded={branch ? isExpanded : undefined} aria-label={`${agent.title} ${agentStatus(agent, tx)}`} className={subagentCatalogCss.row} data-agent-id={agent.agent_id} data-agent-state={agent.state} onClick={select}
        onKeyDown={event => { if (event.nativeEvent.isComposing) return; if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); event.stopPropagation(); select(); } else if (branch && (event.key === 'ArrowRight' && !isExpanded || event.key === 'ArrowLeft' && isExpanded)) { event.preventDefault(); event.stopPropagation(); toggle(agent.agent_id); } }}>
        {branch ? <button type="button" tabIndex={-1} className={`${subagentCatalogCss.disclosure} ${isExpanded ? subagentCatalogCss.disclosureOpen : ''}`} aria-label={tx(isExpanded ? 'common:subagents.collapse-branch' : 'common:subagents.expand-branch', { name: agent.title })} onClick={event => { event.stopPropagation(); toggle(agent.agent_id); }}><span aria-hidden="true"><IconChevronRightOutline14/></span></button> : entries.some(entry => inventory.some(child => child.parent_agent_id === entry.agent_id)) && <span className={subagentCatalogCss.disclosureSpace}/>}
        <div className={subagentCatalogCss.clickarea}>
          <span className={subagentCatalogCss.rowActivitySlot}><StateDot state={agentDot(agent)} size={7}/></span>
          <span className={subagentCatalogCss.content}><span className={`${subagentCatalogCss.labelCls} ${current ? subagentCatalogCss.currentLabel : ''}`}>{agent.title}</span><span className={subagentCatalogCss.summary}>{agent.agent} · {agentStatus(agent, tx)}</span></span>
          {metrics && <span className={subagentCatalogCss.metrics}>{usage?.total_tokens != null && <span className={subagentCatalogCss.metricToken}>{tx('agent:usage.count', { count: formatTokens(usage.total_tokens, tx) })}</span>}<span className={subagentCatalogCss.metricDuration} title={duration}>{duration}</span></span>}
          {!current && scope.openAside && <Tooltip label={tx('common:subagents.open-aside', { name: agent.title })} side="bottom" delayMs={500}><button type="button" className={subagentCatalogCss.sidebarButton} aria-label={tx('common:subagents.open-aside', { name: agent.title })} onKeyDown={event => event.stopPropagation()} onClick={event => { event.stopPropagation(); scope.openAside?.(agent.agent_id); close(); }}><span aria-hidden="true"><IconChevronRightOutline14/></span></button></Tooltip>}
        </div>
      </div>
      {branch && isExpanded && <div role="group" className={subagentCatalogCss.children}>{rows(children, level + 1, new Set([...lineage, agent.agent_id]))}</div>}
    </div>;
  });
  return <Popover open={open} onOpenChange={(next, details) => { if (!next) close(details.reason === 'escape-key'); }}><div className={`${subagentCatalogCss.root} ${selected ? subagentCatalogCss.switcherRoot : ''}`} onMouseEnter={scheduleOpen} onMouseLeave={scheduleClose}>
    <button ref={element => { trigger.current = element; }} id={selected && !openTitle ? 'session-title' : undefined} type="button" className={selected ? `${subagentCatalogCss.switcherTrigger} ${openTitle ? subagentCatalogCss.ancestorSwitcherTrigger : ''}` : subagentCatalogCss.trigger} aria-label={openTitle ? label : tx('common:subagents.list')} aria-haspopup="tree" aria-expanded={open}
      onClick={() => { cancelOpen(); cancelClose(); if (openTitle) { close(); openTitle(); } else { pinned.current = true; setOpen(true); } }}
      onKeyDown={event => { if (event.key === 'ArrowDown') { event.preventDefault(); event.stopPropagation(); cancelOpen(); cancelClose(); pinned.current = true; setOpen(true); if (open) focusAt(0); } }}>
      {!selected && (agents.some(agentRunning) || workflowChildren.some(child => child.instance.state.type !== 'settled')) && <span className={subagentCatalogCss.activitySlot}><StateDot state="ongoing"/></span>}<span className={selected ? subagentCatalogCss.switcherTitle : subagentCatalogCss.count}>{label}</span>{selected ? <SwitcherIcon/> : <span aria-hidden="true"><IconChevronDownOutline14 className={open ? subagentCatalogCss.triggerOpen : undefined}/></span>}
    </button>
    {open && <PopoverPopup ref={menu} className={subagentCatalogCss.menu} anchor={trigger} positionMethod="fixed" side="bottom" align="start" sideOffset={5} collisionPadding={16}
      initialFocus={false} finalFocus={() => false} onMouseEnter={cancelClose} onMouseLeave={scheduleClose} onKeyDownCapture={navigate}><div key={catalog?.offset} className={subagentCatalogCss.menuBody} role="tree" aria-label={tx('common:subagents.list')}>{rows(agents)}
      {workflowChildren.map(child => <WorkflowChildRow key={JSON.stringify([child.agentId, child.activationId])} child={child} selected={selected === child.agentId} close={close}/>)}
    </div>{catalog && <div className={subagentCatalogCss.notice}>
      <p role="status">{catalog.status === 'loading' ? tx('common:activity.loading') : tx('common:subagents.range', { start: catalog.offset + Number(!!catalog.agents.length), end: catalog.offset + catalog.agents.length, total: catalog.total })}</p>
      {catalog.status === 'failed' && <p role="alert">{tx('common:subagents.page-failed')}</p>}
      {catalog.offset > 0 && <Button size="sm" variant="ghost" disabled={catalog.status === 'loading'} onClick={() => changePage(Math.max(0, catalog.offset - 32))}>{tx('common:subagents.previous')}</Button>}
      {catalog.next != null && <Button size="sm" variant="ghost" disabled={catalog.status === 'loading'} onClick={() => changePage(catalog.next!)}>{tx('common:activity.next-page')}</Button>}
    </div>}{limited && <p role="status" className={subagentCatalogCss.notice}>{tx(scope.workflows?.loading ? 'common:activity.loading' : 'common:subagents.workflow-records-limited')}</p>}
    {scope.workflows?.error && <p role="alert" className={subagentCatalogCss.notice}>{scope.workflows.error}</p>}</PopoverPopup>}
  </div></Popover>;
}

/** Inspection resolves one exact native child only when selected. */
function WorkflowChildRow({ child, selected, close }: { child: WorkflowChild; selected: boolean; close: () => void }) {
  const scope = useSubagents()!, tx = useTranslation();
  const [pending, setPending] = useState(false), [error, setError] = useState(false);
  const state = child.instance.state, status = workflowStatus(state, tx);
  const select = () => {
    if (pending || !scope.openWorkflow) return;
    setPending(true); setError(false);
    void scope.openWorkflow(child.agentId, child.activationId, child.title).then(close)
      .catch(() => setError(true)).finally(() => setPending(false));
  };
  return <div className={subagentCatalogCss.node}>
    <div role="treeitem" tabIndex={0} aria-level={1} aria-current={selected || undefined} aria-label={`${child.title} ${status}`}
      aria-disabled={pending || !scope.openWorkflow || undefined} aria-busy={pending || undefined}
      className={subagentCatalogCss.row} data-workflow-child-id={child.agentId} onClick={select}
      onKeyDown={event => { if (!event.nativeEvent.isComposing && (event.key === 'Enter' || event.key === ' ')) { event.preventDefault(); event.stopPropagation(); select(); } }}>
      <div className={subagentCatalogCss.clickarea}>
        <span className={subagentCatalogCss.rowActivitySlot}><StateDot state={workflowDot(state)} size={7}/></span>
        <span className={subagentCatalogCss.content}>
          <span className={`${subagentCatalogCss.labelCls} ${selected ? subagentCatalogCss.currentLabel : ''}`}>{child.title}</span>
          <span className={subagentCatalogCss.summary}>{tx('common:subagents.workflow-source', { name: child.workflowId })}</span>
          <span className={subagentCatalogCss.summary}>{pending ? tx('common:activity.loading') : status}
            {child.instance.block.definition.blocks.length > 0 && ` · ${child.instance.block.definition.blocks.join(' / ')}`}
            {child.instance.block.invocations.length > 1 && ` · ${child.instance.block.invocations.slice(1).join('.')}`}
            {child.instance.visit != null && child.instance.visit > 1 && ` · ${child.instance.visit}`}
          </span>
        </span>
        {!selected && scope.openWorkflowAside && <Tooltip label={tx('common:subagents.open-aside', { name: child.title })} side="bottom" delayMs={500}>
          <button type="button" className={subagentCatalogCss.sidebarButton} aria-label={tx('common:subagents.open-aside', { name: child.title })} disabled={pending}
            onKeyDown={event => event.stopPropagation()} onClick={event => { event.stopPropagation(); scope.openWorkflowAside?.(child); close(); }}>
            <span aria-hidden="true"><IconChevronRightOutline14/></span>
          </button>
        </Tooltip>}
      </div>
    </div>
    {error && <p role="alert" className={subagentCatalogCss.notice}>{tx('common:subagents.workflow-open-failed')}</p>}
  </div>;
}
