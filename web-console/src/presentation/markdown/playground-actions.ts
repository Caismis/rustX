import { createContext } from 'react';

/**
 * Whether playground actions cannot reach the session: true while the message
 * streams and in read-only transcripts with no event sender. Local state
 * changes and links stay available. Controls that send a session event,
 * including form submissions, disable or drop their session handler.
 */
export const PlaygroundActionsBlockedContext = createContext(false);
