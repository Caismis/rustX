export const title = 'MCP connection, catalog, and retirement';

export const colors = {
  connection: 'blue',
  catalog: 'purple',
  retirement: 'teal',
  failure: 'orange',
};

export function state({scenario, state: s}) {
  if (scenario === 'catalog') {
    return s.listing
      ? `List tools on transport ${s.captured.generation}, epoch ${s.captured.epoch}`
      : `Catalog on transport ${s.generation}, epoch ${s.epoch}`;
  }
  const failure = s.failure ? ' with settlement failure' : '';
  return `${scenario} ${s.phase}${failure}`;
}

export function group({scenario, state: s}) {
  return s.failure ? 'failure' : scenario;
}

export function step(action) {
  return action.replace(/([a-z])([A-Z])/g, '$1 $2');
}
