import assert from 'node:assert/strict';
import {createRequire} from 'node:module';
import {stripVTControlCharacters as plain} from 'node:util';
const root = process.cwd();
const load = path => import(`${root}/${path}.ts`);
function finish(observed, fault) {
  console.log(JSON.stringify({observed, fault, elapsedMs: Math.round(process.uptime()*1000)}));
  process.exit(fault ? 1 : 0);
}
if (process.argv[2] === 'uncertain') {
  const {configurationSegment} = await load('src/ui/components/status');
  function display(status) {
    const units = {execution_policy:{status:'applied'}, instructions:{status:'ready'}, capabilities:{status, diagnostic:'write interrupted'}};
    const segment = configurationSegment({scope:'s', sources:[{kind:'user'}], version:'4', desired:{input_revision:'3',attempt:'2'}, units});
    return [plain(segment.text),plain(segment.compact)];
  }
  const control = display('failed'), warning = display('uncertain');
  assert.match(control[0], /previous kept/);
  const fault = /previous kept/.test(warning[0]);
  if (!fault) {
    assert.match(warning[0], /not recorded|uncertain/);
    assert.match(warning[1], /uncertain/);
  }
  finish({control,warning}, fault ? 'false-retention' : null);
}
const {AppServerClient} = await load('src/app-server/client');
const {AppServerHost} = await load('src/app-server/host');
const {RustxTuiApp} = await load('src/ui/app');
const {parseArguments} = await load('src/cli');
const {FakeTransport, followAttachment, tick, resolveThreadMetadata} = await load('test/support/app-server-peer');
const {SERVER_CAPABILITIES} = await load('test/support/app-server-harness');
const {snapshot, sessionView, checkpoint} = await load('test/support/fixtures');
const {Editor,TUI} = await import(createRequire(root+'/package.json').resolve('@earendil-works/pi-tui'));
const view = sessionView();
const modern = !!resolveThreadMetadata;
const method = modern ? 'thread/resume' : 'session/attach';
async function connect() {
  const transport = new FakeTransport();
  const ready = AppServerClient.initialize({transport});
  transport.respond((await transport.nextPending('initialize')).id, {type:'initialized',authority_id:'local',protocol_version:modern?106:57,capabilities:SERVER_CAPABILITIES});
  return {transport,host:new AppServerHost({client:await ready,ownership:'external'})};
}
async function reply(peer, name, result) {
  const request = await peer.nextPending(name);
  peer.respond(request.id,result);
}
async function attach(peer, epoch) {
  const target = {session_id:view.id, conversation_id:view.active_conversation_id,attachment_id:`local-${epoch}`,runtime_incarnation:String(epoch)};
  await reply(peer,method,{type:'attached',target,configuration_revision:'0',attachment_kind:modern?'writable':'controller',observation_source:'live'});
  await followAttachment(peer,target,snapshot(),'0');
}
const first = await connect(), replacement = await connect();
const peer = replacement.transport;
const pending = first.host.attach(view.id,view.active_node);
await tick();
if (!first.transport.log.count(method)) await resolveThreadMetadata(first.transport,view);
await attach(first.transport,1);
const session = await pending;
let editor, key, popup;
for (const [proto,name,observe] of [
  [Editor.prototype,'setAutocompleteProvider',function(){editor=this}],
  [TUI.prototype,'addInputListener',listener=>key=listener],
  [TUI.prototype,'showOverlay',frame=>popup=frame.content],
]) {
  const original = proto[name];
  proto[name] = function(...args) { observe.apply(this,args); return original.apply(this,args) };
}
const app = new RustxTuiApp({host:first.host,session,reconnect:async()=>replacement.host,sessionSettings:parseArguments(['--binary','rustx']).sessionSettings});
void app.run();
await reply(first.transport,'session/read',{type:'session',session:view});
const receipt = {type:'upload',session_id:view.id,batch_id:'parcel',name:'note.txt',token:'receipt-757'};
const uploaded = Promise.withResolvers();
session.upload = async (name,bytes) => {
  assert.equal(name,receipt.name);
  assert.equal(bytes.toString(),'parcel\n');
  uploaded.resolve();
  return [receipt];
};
key('\x10');
popup.handleInput(`attach ${process.argv[3]}`);
popup.handleInput('\r');
await uploaded.promise;
await tick();
first.transport.fail('socket_error');
await peer.nextPending(method);
assert.equal(editor.disableSubmit,false);
const send = () => editor.handleInput('\r');
editor.handleInput('invoice 73');
send();
await reply(peer,'session/submissionIntent',{type:'submission_intent_accepted'});
editor.handleInput('check totals');
assert.equal(peer.log.count('turn/start'),0);
await attach(peer,2);
if (!modern) await reply(peer,'session/read',{type:'session',session:view});
await reply(peer,'session/checkpoint',{type:'checkpoint',checkpoint:checkpoint(snapshot(),'0')});
await reply(peer,'session/subscribe',{type:'subscribed',after_cursor:'0'});
if (modern) await reply(peer,'session/read',{type:'session',session:view});
const one = await peer.nextPending('turn/start');
peer.respond(one.id,{type:modern?'turn_input_accepted':'inbound_accepted',...(modern?{turnId:'local-turn',disposition:'started'}:{}),message_id:'m1',inbound_sequence:'1'});
await tick();
assert.equal(editor.getExpandedText(),'check totals');
send();
const two = await peer.nextPending('turn/start');
const messages = [one,two].map(r=>r.params.content);
const a = {type:'text',text:'invoice 73'}, b = {type:'text',text:'check totals'};
assert.equal(peer.log.count('turn/start'),2);
const reused = messages[1].some(block=>block.token===receipt.token);
assert.deepEqual(messages,reused?[[a],[receipt,b]]:[[receipt,a],[b]]);
finish(messages,reused?'receipt-on-next-send':null);
