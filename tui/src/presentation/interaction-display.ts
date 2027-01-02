import {interactionBody} from '../../../protocol/app-server/interaction.ts';
import type { ViewInteractionHeader } from '../../../protocol/app-server/v110.ts';
import type { RoutedInteraction } from '../protocol/app-server.ts';
/** A missing native body is a deferred display row, never an empty request. */
export type DisplayInteraction = RoutedInteraction | ViewInteractionHeader;
export function displayInteraction(header: ViewInteractionHeader): DisplayInteraction {
  return interactionBody(header) ?? header;
}
export function hasInteractionBody(value: DisplayInteraction): value is RoutedInteraction {
  return 'request' in value;
}
export function interactionKind(value: DisplayInteraction) {
  return hasInteractionBody(value) ? value.request.kind.type : value.kind;
}
