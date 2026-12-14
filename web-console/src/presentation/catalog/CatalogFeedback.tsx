import type { ReactNode } from 'react';
import { AlertCircleIcon, InfoIcon, TriangleAlertIcon } from 'lucide-react';
import { Alert, AlertDescription } from '@/components/ui/alert';

const icons = { error: AlertCircleIcon, warning: TriangleAlertIcon, info: InfoIcon };

/** Persistent catalog feedback. Errors announce as alerts; other states announce politely. */
export function CatalogAlert({ tone = 'error', children, action }: { tone?: keyof typeof icons; children: ReactNode; action?: ReactNode }) {
  const Icon = icons[tone];
  return <Alert variant={tone} role={tone === 'error' ? 'alert' : 'status'} className="mb-4">
    <Icon aria-hidden="true" />
    <AlertDescription className="wrap-anywhere">{children}</AlertDescription>
    {action && <div data-slot="alert-action" className="self-center">{action}</div>}
  </Alert>;
}
