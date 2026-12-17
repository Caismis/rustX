import { BundledIcon } from '../../../presentation/primitives/BundledIcon';
import { IconAgentPresetOutline16 } from '../../../presentation/primitives/icons';

export function AgentIcon({ icon, size = 16, className }: { icon?: string | null; size?: number; className?: string }) {
  const fallback = <IconAgentPresetOutline16 size={size} />;
  return icon ? <BundledIcon className={className} name={icon} size={size} fallback={fallback} /> : fallback;
}
