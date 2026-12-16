import { Badge } from '../../components/ui/badge';

export function ExitCodeBadge({ label }: { label: string }) {
  return <Badge variant="secondary" className="ml-2">
    <span className="size-1 rounded-full bg-destructive-foreground" aria-hidden="true" />
    {label}
  </Badge>;
}
