// One standalone public-protocol smoke example. Requires Node.js LTS.
import { readFile } from 'node:fs/promises';

const [endpoint, tokenFile, sessionId] = process.argv.slice(2);
if (!endpoint || !tokenFile) throw Error('Usage: node examples/app-server/connect.mjs ws://127.0.0.1:8787/ /absolute/token-file [session-id]');
const token = (await readFile(tokenFile, 'utf8')).replace(/\n$/, '');
const protocolVersion = 102;
const socket = new WebSocket(endpoint, [`rustx.app-server.v${protocolVersion}`, `rustx-token.${Buffer.from(token).toString('base64url')}`]);
const timeout = setTimeout(() => { socket.close(); process.exitCode = 1; }, 10_000);
await new Promise((resolve, reject) => { socket.onopen = resolve; socket.onerror = () => reject(Error('WebSocket admission failed')); });
const pending = new Map();
socket.onmessage = event => {
  const reply = JSON.parse(event.data);
  if (reply.method || !pending.has(reply.id)) return;
  const { resolve, reject } = pending.get(reply.id); pending.delete(reply.id);
  if (reply.error) reject(Error(reply.error.message)); else resolve(reply.result);
};
let nextId = 0;
const call = (method, params) => new Promise((resolve, reject) => {
  const id = ++nextId; pending.set(id, { resolve, reject });
  socket.send(JSON.stringify({ jsonrpc:'2.0', id, method, params }));
});
try {
  await call('initialize', { protocol_version:protocolVersion, client:{name:'standalone-example',version:'1'}, presentation:{images:false,questionnaires:false,reviews:false} });
  console.log(JSON.stringify(await call('server/info', {}), null, 2));
  if (sessionId) {
    const { nodes } = await call('session/tree', { session_id: sessionId, offset: 0, limit: 16 });
    console.log(JSON.stringify(nodes.map(({ id, parent, origin }) => ({ id, parent, origin: origin.type }))));
    const { page } = await call('session/traceHistory', { session_id: sessionId, limit: 16 });
    const source = page.read_cut.source_cut?.read;
    if (source) {
      const cut = { conversation_id: source.conversation_id, through: source.through };
      const { page: history } = await call('session/historyPage', { session_id: sessionId, cut, domain: 'messages', offset: 0, limit: 1 });
      console.log(JSON.stringify({ cut, messages: history.total }));
    }
    for (const record of page.records) {
      if (record.context) console.log(JSON.stringify({ id: record.id, context: record.context }));
      if (record.configuration?.domains.includes('instructions')) {
        console.log(JSON.stringify({ id: record.id, instructions: record.configuration_instructions }));
      }
    }
  }
} finally { clearTimeout(timeout); socket.close(); }
