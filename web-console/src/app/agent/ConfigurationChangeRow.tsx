import { blockCss } from '../../presentation/agent/blockCss';
/* Copyright (c) 2026 DeepSeek. MIT. Tool-change presentation adapted from Harness ContextInjectionRow; see PROVENANCE.md. */
import { useState } from 'react';
import type { BoundedNames, ConfigurationChange } from '../../../../protocol/app-server/v106';
import { useTranslation } from '../../locale/react';
import { DisclosureRow } from '../../presentation/primitives/DisclosureRow';
import { IconBrowseOutline16 } from '../../presentation/primitives/icons';

// MCP resource access generates a single namespace. Agent Status announces
// that capability. Keep its individual helper registrations in Trace only.
const resourceHelpers = new Set(['list_mcp_resources', 'list_mcp_resource_templates', 'read_mcp_resource']);
function chatNames(list: BoundedNames): BoundedNames {
  const names = list.names.filter(name => !resourceHelpers.has(name));
  return { names, total: list.total - (list.names.length - names.length) };
}

export function hasConfigurationChangeRow(change: ConfigurationChange): boolean {
  return chatNames(change.tools.added).total > 0 || chatNames(change.tools.removed).total > 0;
}

/** One committed Session configuration change, rendered with the Tool-change
 * disclosure chrome. A single addition or removal whose name is retained is one
 * compact row with no pointless expansion; otherwise the counts show while
 * collapsed and any retained names, grouped by addition and removal, when
 * expanded. A name the native byte bound omitted is never filled in here. */
export function ConfigurationChangeRow({ change }: { change: ConfigurationChange }) {
  const tx = useTranslation();
  const [open, setOpen] = useState(false);
  const added = chatNames(change.tools.added), removed = chatNames(change.tools.removed);
  const only = added.total + removed.total === 1 ? (added.total ? added : removed).names[0] : undefined;
  const single = only !== undefined;
  const expandable = !single && added.names.length + removed.names.length > 0;
  if (!added.total && !removed.total) return null;
  const names = (list: BoundedNames) => list.total > list.names.length
    ? tx('agent:tools.more', { names: list.names.join(', '), count: list.total - list.names.length })
    : list.names.join(', ');
  const title = single
    ? tx(added.total ? 'agent:tools.added-one' : 'agent:tools.removed-one', { name: only })
    : tx('agent:tools.updated');
  const summary = single ? null
    : added.total && removed.total ? tx('agent:tools.changed-counts', { added: added.total, removed: removed.total })
      : added.total ? tx('agent:tools.added-count', { count: added.total })
        : tx('agent:tools.removed-count', { count: removed.total });
  return <div data-configuration-change data-binding-revision={change.binding_revision}>
    <DisclosureRow icon={<IconBrowseOutline16 size={14}/>} title={title} open={open && expandable} expandable={expandable} expandOnRowClick keepContentWhenOpen
      onToggle={() => setOpen(value => !value)}
      collapsedContent={summary && <><span className={blockCss.separator} aria-hidden/><span className={blockCss.summary}>{summary}</span></>}>
      <div className={`${blockCss.panel} ${blockCss.code} text-muted-foreground`}>
        <div className="wrap-anywhere">
          {added.total > 0 && <div>{tx('agent:tools.added', { names: names(added) })}</div>}
          {removed.total > 0 && <div>{tx('agent:tools.removed', { names: names(removed) })}</div>}
        </div>
      </div>
    </DisclosureRow>
  </div>;
}
