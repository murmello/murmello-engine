import { type EngineAccess, engineUrl } from './shells.js';

async function call(access: EngineAccess, method: 'GET' | 'POST' | 'PUT' | 'DELETE', path: string, body?: unknown) {
  const url = await engineUrl(access);
  if (!url) throw new Error('the engine isn’t running');
  const response = await fetch(`${url}/v1/agents/${access.agent}${path}`, {
    method,
    headers: {
      Authorization: `Bearer ${access.token}`,
      ...(body === undefined ? {} : { 'Content-Type': 'application/json' }),
    },
    ...(body === undefined ? {} : { body: JSON.stringify(body) }),
    signal: AbortSignal.timeout(15_000),
  });
  const said = (await response.json().catch(() => null)) as { error?: string; agent?: unknown } | null;
  if (!response.ok) throw new Error(said?.error ?? `the engine answered ${response.status}`);
  return said;
}

export async function ownWorktree(access: EngineAccess): Promise<{ branch: string; adopted: boolean } | null> {
  const said = await call(access, 'GET', '');
  const worktree = (said?.agent as { worktree?: { branch?: unknown; adopted?: unknown } | null } | undefined)?.worktree;
  return worktree ? { branch: String(worktree.branch ?? ''), adopted: worktree.adopted === true } : null;
}

export async function adoptWorktree(access: EngineAccess, path: string, check = false): Promise<void> {
  await call(access, 'POST', '/worktree', { path, ...(check ? { check: true } : {}) });
}

export async function reportDirectory(access: EngineAccess, path: string): Promise<void> {
  await call(access, 'PUT', '/directory', { path });
}

export async function reportTitle(access: EngineAccess, title: string): Promise<string | null> {
  const said = await call(access, 'PUT', '/title', { title });
  const agent = said?.agent as { name?: unknown; named?: unknown } | undefined;
  return agent?.named === true && typeof agent.name === 'string' ? agent.name : null;
}

export async function leaveWorktree(access: EngineAccess): Promise<void> {
  await call(access, 'DELETE', '/worktree').catch((error: unknown) => {
    if (!(error instanceof Error) || error.message !== 'worktree_not_adopted') throw error;
  });
}
