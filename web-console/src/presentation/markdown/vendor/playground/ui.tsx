import { useContext, type ComponentType } from 'react';
import { createGenerativeUI, standardUI } from '@copilotkit/react-core/v2/generative-ui';
import { ownEntries } from './a2ui/catalog/entries';
import { CATALOG_ID } from './a2ui/catalog/ids';
import { chartRenderers } from './a2ui/catalog/renderers/charts';
import { contentRenderers } from './a2ui/catalog/renderers/content';
import { dataRenderers } from './a2ui/catalog/renderers/data';
import { domainRenderers } from './a2ui/catalog/renderers/domain';
import { feedbackRenderers } from './a2ui/catalog/renderers/feedback';
import { inputRenderers } from './a2ui/catalog/renderers/inputs';
import { layoutRenderers } from './a2ui/catalog/renderers/layout';
import { mapRenderers } from './a2ui/catalog/renderers/maps';
import { httpsUrl } from './a2ui/catalog/renderers/format';
import type { ComponentName } from './a2ui/catalog/definitions';
import { cossOwn, cossStandard } from './design-systems/coss';
import type { StandardProps } from './design-systems/shared';
import { PlaygroundActionsBlockedContext } from '../../playground-actions';
import './surface.css';

const renderers = {
  ...chartRenderers, ...contentRenderers, ...dataRenderers, ...domainRenderers,
  ...feedbackRenderers, ...inputRenderers, ...layoutRenderers, ...mapRenderers, ...cossOwn,
};

type Renderer = ComponentType<{ props: Record<string, unknown> }>;
function own(name: ComponentName) {
  const Render = renderers[name] as unknown as Renderer;
  function Node({ onAction, ...props }: Record<string, unknown>) {
    const actionsBlocked = useContext(PlaygroundActionsBlockedContext);
    const bound = typeof onAction === 'function';
    const action = bound ? () => { void onAction({}); } : undefined;
    return <div data-a2-type={name} style={{ display: 'contents' }}><Render props={{ ...props, action, actionBlocked: bound && actionsBlocked }}/></div>;
  }
  return Node;
}

/**
 * What a standard control becomes when its press would ask the session for an
 * event: the handler goes away and the control reads as unavailable. Links and
 * copies stay in the browser, so they keep their handler; a link component
 * falls back to its `href` instead of a dead press.
 */
function unavailable(name: string, props: StandardProps): StandardProps {
  switch (name) {
    case 'Button':
    case 'Pressable': {
      // A sanitized https link and a copy stay in the browser.
      if (httpsUrl(props.href) !== undefined) return props;
      if (name === 'Button' && typeof props.copy === 'string' && props.copy !== '') return props;
      // A submit button exists to send its form's event, so it waits with it.
      const sends = typeof props.onClick === 'function' || (name === 'Button' && props.submit === true);
      // An href the surface cannot open is not a link either, so it reads unavailable too.
      return sends || 'href' in props ? { ...props, onClick: undefined, disabled: true } : props;
    }
    case 'LinkCard':
      return typeof props.onClick === 'function' ? { ...props, onClick: undefined } : props;
    case 'EntityCard': {
      // The root press and href-less actions are session events; link actions stay.
      const actions = Array.isArray(props.actions)
        ? props.actions.filter(action => action && typeof action === 'object' && httpsUrl((action as { href?: unknown }).href) !== undefined)
        : props.actions;
      return { ...props, onClick: undefined, onAction: undefined, actions };
    }
    case 'List':
      return typeof props.action === 'function' ? { ...props, action: undefined } : props;
    case 'Form':
      return typeof props.onSubmit === 'function' ? { ...props, onSubmit: undefined } : props;
    case 'ListItem':
      return typeof props.action === 'function' ? { ...props, action: undefined, disabled: true } : props;
    case 'FollowUp':
      // A pill only ever sends its message; without a session it has no press.
      return { ...props, onFollowUp: undefined, items: [] };
    case 'Image': {
      // The overlay keeps an https link; a bare event overlay has no press left.
      const overlay = props.actionOverlay && typeof props.actionOverlay === 'object'
        ? props.actionOverlay as { href?: unknown } : undefined;
      return overlay && overlay.href == null
        ? { ...props, actionOverlay: undefined, onOverlayClick: undefined } : props;
    }
    case 'CarouselMediaItem':
      // Without its event the slide falls back to its lightbox.
      return typeof props.onClick === 'function' ? { ...props, onClick: undefined } : props;
    default:
      return props;
  }
}

function standard(name: string, Base: ComponentType<StandardProps>) {
  const Render = cossStandard[name] ?? Base;
  const csp = `<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; form-action 'none'; base-uri 'none'">`;
  return (props: StandardProps) => {
    const actionsBlocked = useContext(PlaygroundActionsBlockedContext);
    // The standard HtmlView owns an opaque, scriptless sandbox. Restrict
    // its subresources as well, while leaving inline HTML and SVG available.
    const safe = name === 'HtmlView' && typeof props.html === 'string'
      ? { ...props, html: csp + props.html }
      : 'href' in props ? { ...props, href: httpsUrl(props.href) } : props;
    const actions = name === 'EntityCard' && Array.isArray(safe.actions)
      ? { actions: safe.actions.map(action => action && typeof action === 'object'
          ? { ...action, href: httpsUrl(action.href) } : action) }
      : {};
    const linked = { ...safe, ...actions };
    const target = actionsBlocked ? unavailable(name, linked) : linked;
    return <span data-a2-type={name} style={{ display: 'contents' }}><Render {...target}/></span>;
  };
}

export const playgroundUI = createGenerativeUI({
  id: CATALOG_ID,
  extends: [standardUI],
  overrides: Object.fromEntries([...standardUI.components].map(([name, entry]) => [
    name, { component: standard(name, entry.component as ComponentType<StandardProps>) },
  ])) as never,
  components: ownEntries(own) as never,
});
