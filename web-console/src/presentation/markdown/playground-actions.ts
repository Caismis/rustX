import { createContext } from 'react';

/**
 * Whether playground actions cannot reach the session: true while the message
 * streams and in read-only transcripts with no event sender. Local state
 * changes, links and form submissions stay available; event-bearing controls
 * disable or drop their session handler.
 */
export const PlaygroundActionsBlockedContext = createContext(false);
