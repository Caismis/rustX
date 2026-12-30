import {expect,it} from 'vitest';
import {Server,snapshot} from './fixture';

const message={id:'original-inbound-4',source:'human' as const,content:[{type:'text' as const,text:'Queued during the Goal round'}]};
it('a late enqueue cannot replace a newer pending head with the original message',async()=>{
 const server = new Server();
 await server.attached('A');
 const row={sequence:'4',revision:'2',deferred:true,message:{...message,content:[{type:'text' as const,text:'newer native body'}]}};
 try {
  server.cursor = 70n;
  server.durableUpdate('A',{...snapshot(),inbound:{pending:[row]}});
  server.cursor = 1n;
  server.durableUpdate('A',{...snapshot(),inbound:{pending:[{sequence:'4',revision:'0',message}]}});
  expect(server.client.getSnapshot().views.A.snapshot?.inbound.pending).toEqual([row]);
  expect(server.client.getSnapshot().views.A.cursor).toBe('71');
 } finally { server.client.disconnect(); }
});

it('a current view retires a followup independently of the passive pending head', async () => {
 const server = new Server();
 await server.attached('A');
 try {
  const row = { sequence: '45', revision: '1', message: { ...message, kind: 'queued_message' as const } };
  const passive = { sequence: '1', revision: '0', message: { ...message, id: 'passive', source: 'runtime' as const, kind: 'inject' as const } };
  server.durableUpdate('A', {...snapshot(), inbound:{ pending: [passive], followups: [row], followup_total: '47' }});
  const received = server.client.getSnapshot().views.A.snapshot!;
  expect(received.inbound.followups).toEqual([row]);
  expect(received.inbound.followup_total).toBe('47');
  server.durableUpdate('A', {...snapshot(), inbound:{ pending: [passive] }});
  const adopted = server.client.getSnapshot().views.A.snapshot!;
  expect(adopted.inbound.followups).toBeUndefined();
  expect(adopted.inbound.followup_total).toBeUndefined();
  expect(adopted.inbound.pending).toEqual([passive]);
 } finally { server.client.disconnect(); }
});
