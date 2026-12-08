import type { ReactNode } from 'react';
import { Badge as CossBadge } from '@/components/ui/badge';

export function Badge({ children, tone }: { children: ReactNode; tone?: 'error' | 'success' }) {
  const variant = tone === 'error' ? 'error' : tone === 'success' ? 'success' : 'outline';
  return (
    <CossBadge variant={variant} size="sm" data-tone={tone}>
      {children}
    </CossBadge>
  );
}
