import { createContext } from 'react';

/**
 * Whether playground actions cannot reach the session: true while the message
 * streams and in read-only transcripts with no event sender. Local state
 * changes and links stay available; event-bearing Pressables disable.
 */
export const PlaygroundActionsBlockedContext = createContext(false);
