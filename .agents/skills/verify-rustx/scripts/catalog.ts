export type Catalog = { authorityId: string; endpoint: string; workspaces: { id: string; displayName: string }[] };

export function hasFixtureWorkspaces(catalog: Catalog, expected: Catalog): boolean {
  if (!expected.endpoint || catalog.endpoint !== expected.endpoint) return false;
  if (!expected.authorityId?.trim() || catalog.authorityId !== expected.authorityId) return false;
  if (expected.workspaces.length !== 2 || catalog.workspaces?.length !== 2) return false;
  const [a, b] = ['Workspace A', 'Workspace B'].map(name =>
    expected.workspaces.find(row => row.displayName === name)?.id);
  return Boolean(a?.trim() && b?.trim() && a !== b &&
    expected.workspaces.every(({ id, displayName }) =>
      catalog.workspaces.some(row => row.id === id && row.displayName === displayName)));
}

export async function readCatalog(webUrl: string): Promise<Catalog> {
  const response = await fetch(`${webUrl}/product-host/list`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: '{}',
  });
  if (!response.ok) throw new Error(`product-host/list returned ${response.status}`);
  return await response.json() as Catalog;
}
