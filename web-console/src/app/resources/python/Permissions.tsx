import type { ResourcePermissionSet } from '../../../../../protocol/app-server/v104';
import { ResourcePermissionFields } from '../../settings/forms/ResourcePermissionFields';

// Only replace the exact block this form writes. Arbitrary TOML stays intact in the file editor.
export function permissionBlock(text: string) {
  if (!text.trim()) return { value: null, rest: '' };
  const block =
    /^\[permissions\]\nplan = "(allow|deny|ask|default)"\nautomatic = "(allow|deny|ask|default)"\nfull_access = "(allow|deny|ask|default)"(?:\n|$)/.exec(
      text,
    );
  if (!block) return;
  const rest = text.slice(block[0].length);
  if (rest.trim() && !rest.trimStart().startsWith('[tools.')) return;
  const [, plan, automatic, full_access] = block;
  return { value: { plan, automatic, full_access } as ResourcePermissionSet, rest };
}

export function Permissions({ text, change }: { text: string; change: (value: string) => void }) {
  const block = permissionBlock(text);
  return (
    block && (
      <ResourcePermissionFields
        rows
        value={block.value}
        change={next => {
          if (next)
            change(
              `[permissions]\nplan = "${next.plan}"\nautomatic = "${next.automatic}"\nfull_access = "${next.full_access}"\n${block.rest}`,
            );
        }}
      />
    )
  );
}
