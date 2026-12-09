const MAX_LINE = 512;
const LISTENING = /^rustx app-server listening ws:\/\/127\.0\.0\.1:(\d+)\r?$/;
const ADDRESS_IN_USE = /^rustx app-server address in use ws:\/\/127\.0\.0\.1:(\d+)\r?$/;

function port(line: string, pattern: RegExp): number | undefined {
  if (line.length > MAX_LINE) return undefined;
  const match = pattern.exec(line);
  if (!match) return undefined;
  const port = Number(match[1]);
  return Number.isInteger(port) && port > 0 && port <= 65535 ? port : undefined;
}

/** Native process startup announcement, not an App Server protocol message. */
export function appServerEndpoint(line: string): string | undefined {
  const bound = port(line, LISTENING);
  return bound === undefined ? undefined : `ws://127.0.0.1:${bound}`;
}

/** Native bind conflict diagnostic, not an App Server protocol message. */
export function appServerAddressInUse(line: string): number | undefined {
  return port(line, ADDRESS_IN_USE);
}
