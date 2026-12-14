import { type EngineAccess, engineUrl } from './shells.js';

export interface GivenServer {
  name: string;
  url: string;
  headers: Record<string, string>;
}

const isServer = (value: unknown): value is GivenServer => {
  const server = value as Partial<GivenServer> | null;
  return (
    typeof server?.name === 'string' &&
    typeof server.url === 'string' &&
    typeof server.headers === 'object' &&
    server.headers !== null &&
    Object.values(server.headers).every((header) => typeof header === 'string')
  );
};

export async function givenServers(access: EngineAccess): Promise<GivenServer[] | null> {
  const url = await engineUrl(access);
  if (!url) return null;
  try {
    const response = await fetch(`${url}/v1/agents/${access.agent}/tool-servers`, {
      headers: { Authorization: `Bearer ${access.token}` },
      signal: AbortSignal.timeout(3_000),
    });
    if (!response.ok) return null;
    const said = (await response.json()) as { servers?: unknown } | null;
    return Array.isArray(said?.servers) ? said.servers.filter(isServer) : null;
  } catch {
    return null;
  }
}
