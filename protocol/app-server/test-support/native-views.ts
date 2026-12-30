import display from './display-capture.json' with {type:'json'};
import canonical from './canonical-capture.json' with {type:'json'};
import type { ContentRef, Notification, RuntimeClientCheckpoint } from '../v108.ts';

type Frame = Extract<Notification,{method:'session/view'}>;
type Checkpoint = {result:{checkpoint:RuntimeClientCheckpoint}};
type Capture = {initial:Checkpoint;expected:Checkpoint};

export const streamCapture = display as unknown as Capture & {
  views:Frame[];
  expired_live_reference: {cursor:string;reference:ContentRef};
};

const commits = canonical.cases as unknown as (Capture & {name:string;view:Frame})[];
export const nativeViews = [
  {name:'live output and settlement',...streamCapture},
  ...commits.map(({name,initial,expected,view})=>({name,initial,expected,views:[view]})),
];
