import type { AgentContextDocument } from '../../../../../protocol/app-server/v109';
import { useTranslation } from '../../../locale/react';
import { Toggle } from '../primitives/aria';
import { TextField } from '../forms/controls';
type Context = AgentContextDocument;
export function ContextFields({ value, change }: { value: Context; change: (next: Context) => void }) {
  const tx = useTranslation();
  return <>
    <Toggle label={tx('settings:native-extensions.time-contributor')} checked={value.time?.enabled ?? false}
      onChange={enabled => change({ ...value, time: { ...value.time, enabled } })} />
    <TextField label={tx('settings:native-extensions.time-zone-iana')} value={value.time?.timezone ?? ''}
      change={timezone => change({ ...value, time: { ...value.time, timezone: timezone || null } })} />
  </>;
}
