import data from '../fixtures.json' with { type: 'json' };
import type { ClientSuccess, HostToolResponse, HostUploadEnvelope, InteractionResponse, Notification, Request, Response, ServerMessage } from '../v104.ts';

export type Fixture = Request | HostUploadEnvelope | Response | Notification | ServerMessage
  | (ClientSuccess & { result: InteractionResponse | (HostToolResponse & { type?: never }) });

export const fixtures = data as Fixture[];
