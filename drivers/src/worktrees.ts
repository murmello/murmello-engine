import { type EngineAccess, engineUrl } from './shells.js';

/**
 * The worktree an agent works in, kept true in the engine when its coding agent moves its session by itself. A coding
 * agent with worktree tools of its own (Claude Code's) can make a worktree and step into it mid-conversation, or step
 * out again. Its driver says so here, and the engine takes that worktree up as the agent's, or lets it go, so every app
 * shows where the agent works and can bring its branch up to date or land it. The driver also says which folder the
 * session is in when the coding agent changes it, which an app shows beside the agent, and what the session is titled,
 * which names the agent. The token is the agent's own (`shells.ts`).
 */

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

/** The worktree the engine has for the agent now; null when it works in its folder. */
export async function ownWorktree(access: EngineAccess): Promise<{ branch: string; adopted: boolean } | null> {
  const said = await call(access, 'GET', '');
  const worktree = (said?.agent as { worktree?: { branch?: unknown; adopted?: unknown } | null } | undefined)?.worktree;
  return worktree ? { branch: String(worktree.branch ?? ''), adopted: worktree.adopted === true } : null;
}

/**
 * The session moved into the worktree at `path`: the engine takes it up as where the agent works. `check`: asked
 * before the session moves, and nothing is recorded. Refused with the engine's own word: `worktree_exists` (the engine
 * made the agent a worktree, which it keeps), `worktree_taken` (another agent works there), `worktree_elsewhere` (its
 * repository is neither in the agent's folder nor around it), `not_a_worktree`.
 */
export async function adoptWorktree(access: EngineAccess, path: string, check = false): Promise<void> {
  await call(access, 'POST', '/worktree', { path, ...(check ? { check: true } : {}) });
}

/** The session's working folder is `path` now: the engine shows it on the agent while it isn't where the agent works. */
export async function reportDirectory(access: EngineAccess, path: string): Promise<void> {
  await call(access, 'PUT', '/directory', { path });
}

/**
 * The session's title, as its coding agent has it: the engine names the agent by it, unless the person named the
 * agent. Answered with the person's own name for it when they gave one, null otherwise.
 */
export async function reportTitle(access: EngineAccess, title: string): Promise<string | null> {
  const said = await call(access, 'PUT', '/title', { title });
  const agent = said?.agent as { name?: unknown; named?: unknown } | undefined;
  return agent?.named === true && typeof agent.name === 'string' ? agent.name : null;
}

/** The session is in the agent's folder: the engine lets go of a worktree it had taken up. */
export async function leaveWorktree(access: EngineAccess): Promise<void> {
  await call(access, 'DELETE', '/worktree').catch((error: unknown) => {
    // A worktree the engine made with the agent stays the agent's: there is nothing to let go.
    if (!(error instanceof Error) || error.message !== 'worktree_not_adopted') throw error;
  });
}
