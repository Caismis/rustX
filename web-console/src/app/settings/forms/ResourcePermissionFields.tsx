import type { ResourcePermissionSet } from '../../../../../protocol/app-server/v104';
import { useTranslation } from '../../../locale/react';
import { Choice } from '../primitives/aria';

const VALUES = ['default', 'allow', 'ask', 'deny'] as const;
type PermissionValue = (typeof VALUES)[number];

const BLANK: ResourcePermissionSet = { plan: 'default', automatic: 'default', full_access: 'default' };

/** Complete three-mode resource permission object (Issue #544). */
export function ResourcePermissionFields({
  rows = false,
  value,
  change,
}: {
  rows?: boolean;
  value: ResourcePermissionSet | null | undefined;
  change: (value: ResourcePermissionSet | null) => void;
}) {
  const tx = useTranslation();
  const current = value ?? BLANK;
  const options = VALUES.map(v => [v, tx(`settings:permission.${v}`)] as const);
  const set = (mode: keyof ResourcePermissionSet, next: PermissionValue) => {
    const updated = { ...current, [mode]: next };
    const allDefault = updated.plan === 'default' && updated.automatic === 'default' && updated.full_access === 'default';
    change(allDefault && value == null ? null : updated);
  };
  return <>
    {(['plan', 'automatic', 'full_access'] as const).map(mode => {
      const label = tx(mode === 'full_access' ? 'settings:permission.full-access' : `settings:permission.${mode}`);
      return <Choice<PermissionValue> key={mode} label={label} rowLabel={rows ? label : undefined}
        value={current[mode]} onChange={next => set(mode, next)} options={options} />;
    })}
  </>;
}

export { BLANK as blankResourcePermissions };
