/* Copyright (c) 2026 DeepSeek. MIT. Task loader adapted from ui-primitives StateDot; see PROVENANCE.md. */
import { CircleAlert, CircleCheck, CircleMinus, CircleSlash, CircleX } from 'lucide-react';
import type { StateDotState } from '../../presentation/primitives/StateDot';
import { backgroundJobsCss } from './backgroundJobsCss';

function syncSpinner(element: SVGSVGElement | null): void {
  if (!element) return;
  const pin = () => { for (const animation of element.getAnimations?.({ subtree: true }) ?? []) animation.startTime = 0; };
  pin();
  element.addEventListener('animationstart', pin);
}

export function JobStateDot({ state, cancelled, size = 14, className = '' }: { state: StateDotState; cancelled?: boolean; size?: number; className?: string }) {
  if (state !== 'ongoing') {
    const Icon = cancelled ? CircleSlash : { done: CircleCheck, error: CircleX, warning: CircleAlert, idle: CircleMinus }[state];
    return <Icon aria-hidden="true" data-state={state} size={size} strokeWidth={1.6} className={`${backgroundJobsCss.marker} ${className}`}/>;
  }
  return <svg ref={syncSpinner} className={`${backgroundJobsCss.spinner} ${className}`} data-state="ongoing" width={size} height={size} viewBox="0 0 24 24" aria-hidden="true">
    <g className={backgroundJobsCss.spinnerMotion}>
      <circle className={backgroundJobsCss.spinnerTrack} cx="12" cy="12" r="9.5"/>
      <circle className={backgroundJobsCss.spinnerArc} cx="12" cy="12" r="9.5"/>
    </g>
  </svg>;
}
