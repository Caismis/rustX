import {expect,it} from 'vitest';
import {nativeViews,streamCapture} from '../../protocol/app-server/test-support/native-views';
import {observationCheckpoint} from '../../protocol/app-server/projection';
import {Server} from './fixture';

for (const {name,initial,expected,views} of nativeViews) {
  it('installs the independently captured native view for '+name,async()=>{
    for (const frames of [views,views.slice(-1)]) {
      const server=new Server();
      try {
        const start=initial.result.checkpoint;
        server.snapshots.set('A',start.snapshot);
        server.cursor=BigInt(start.cursor);
        await server.attached('A');
        const target=server.target('A');
        const reads=server.socket.requests.filter(r=>r.method==='session/checkpoint').length;
        for (const {params:{view}} of frames) server.socket.view(target,view);
        const current=server.client.getSnapshot().views.A!;
        expect(current.observationState).toBe('following');
        expect(current.cursor).toBe(expected.result.checkpoint.cursor);
        expect(observationCheckpoint(current.snapshot!)).toStrictEqual(expected.result.checkpoint);
        expect(server.socket.requests.filter(r=>r.method==='session/checkpoint')).toHaveLength(reads);
      } finally {
        server.client.disconnect();
      }
    }
  });
}

it('retires a live prefix after its committed handoff without using it as a replay base',()=>{
  const {cursor,reference}=streamCapture.expired_live_reference;
  const live=streamCapture.views.find(row=>row.params.view.cursor===cursor)!.params.view;
  expect(live.content.map(binding=>binding.content_ref)).toContainEqual(reference);
  const settled=streamCapture.expected.result.checkpoint;
  expect(settled.content.map(binding=>binding.content_ref)).not.toContainEqual(reference);
  expect(settled.snapshot.attempt?.phase.type).toBe('settled');
  expect(settled.snapshot.transcript.entries?.length).toBeGreaterThan(live.snapshot.transcript.entries?.length??0);
});
