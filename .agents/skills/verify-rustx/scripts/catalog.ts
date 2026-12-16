type Catalog = { authorityId?: string; workspaces?: { displayName: string }[] };

export function hasFixtureWorkspaces(catalog: Catalog): boolean {
  const names = catalog.workspaces?.map(workspace => workspace.displayName);
  return Boolean(catalog.authorityId?.trim() && names?.includes('Workspace A') && names.includes('Workspace B'));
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
