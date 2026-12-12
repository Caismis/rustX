import type { PluginProvenance } from '../../../../../protocol/app-server/v90';
import { useTranslation } from '../../../locale/react';
import { Button } from '../../../presentation/primitives/Button';
import type { PluginFocus } from '../types';

export function PluginProvenanceLink({ provenance, open }: { provenance: PluginProvenance; open?: (focus: PluginFocus) => void }) {
  const tx = useTranslation();
  const source = provenance.reference.source;
  return <div className="min-w-0 wrap-anywhere flex flex-wrap items-center gap-x-2 gap-y-1">
    <span>{tx('resources:plugins.package-definition')}</span>
    {open ? <Button size="sm" variant="outline" className="max-w-full h-auto min-h-7 whitespace-normal" onClick={() => open({
      scope: source.scope, binding: source.binding, source,
    })}>{tx('resources:plugins.manage', { p0: provenance.binding })}</Button> : <span>{provenance.binding}</span>}
  </div>;
}
