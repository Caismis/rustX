import type { ReactNode } from 'react';
import { settingsContentCss } from './settingsContentCss';

export function Badge({ children, tone }: { children: ReactNode; tone?: 'error' | 'success' }) {
  return <span className={settingsContentCss.badge} data-tone={tone}>{children}</span>;
}
