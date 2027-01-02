import type { ViewSnapshot } from '../../protocol/app-server/v109';
import { WorkflowRunPanel } from '../src/app/agent/WorkflowRunPanel';
import { workflowKey } from '../src/bindings/workflow-children';
export function RuntimeFacts({ snapshot }: { snapshot: Pick<ViewSnapshot, 'workflows'> }) { return <>{snapshot.workflows.runs.map(run => <WorkflowRunPanel key={workflowKey(run.id)} run={run}/>)}</>; }
