import { readFile } from 'node:fs/promises';

/**
 * The shells beside an agent, as its coding agent reads them: which there are, and what one shows (what the person ran
 * in it and what came out), from the engine's own routes (`listTerminals`, `readTerminal`). Any runtime's driver offers
 * these to its coding agent as tools of its own; nothing here is a runtime's.
 *
 * The engine's access reaches a runtime's process in `MURMELLO_ENGINE_FILE`, `MURMELLO_ENGINE_TOKEN` and
 * `MURMELLO_AGENT` (`engineFrom`), and is taken out of the environment the coding agent itself runs with: the coding
 * agent is given only these tools. The token reaches this agent alone (it reads it, and sends as it: `peers.ts`) and is kept by the engine across its restarts; the
 * engine's address is read from the file it writes as it starts (`engine.json`) at each call, so the tools follow it
 * to a new port.
 */

export type EngineAccess = { file: string; token: string; agent: string };

const names = ['MURMELLO_ENGINE_FILE', 'MURMELLO_ENGINE_TOKEN', 'MURMELLO_AGENT'] as const;

/** The engine's access a runtime's process was started with, taken out of `environment`; null when it has none. */
export function engineFrom(environment: Record<string, string>): EngineAccess | null {
  const [file, token, agent] = names.map((name) => environment[name]);
  for (const name of names) delete environment[name];
  return file && token && agent ? { file, token, agent } : null;
}

/** The variables a runtime's process is started with to reach the engine. */
export function engineVariables(access: EngineAccess): Record<string, string> {
  return { MURMELLO_ENGINE_FILE: access.file, MURMELLO_ENGINE_TOKEN: access.token, MURMELLO_AGENT: access.agent };
}

/** Where the engine listens now, as it last wrote it; only ever a loopback address. Null when it can't be read. */
export async function engineUrl(access: EngineAccess): Promise<string | null> {
  const said = (await readFile(access.file, 'utf8')
    .then(JSON.parse)
    .catch(() => null)) as { url?: unknown } | null;
  return typeof said?.url === 'string' && said.url.startsWith('http://127.0.0.1:') ? said.url : null;
}

async function get(access: EngineAccess, path: string): Promise<unknown> {
  const url = await engineUrl(access);
  if (!url) throw new Error('the engine isn’t running');
  const response = await fetch(`${url}/v1/agents/${access.agent}${path}`, {
    headers: { Authorization: `Bearer ${access.token}` },
    signal: AbortSignal.timeout(10_000),
  });
  const body = (await response.json().catch(() => null)) as { error?: string } | null;
  if (!response.ok) throw new Error(body?.error ?? `the engine answered ${response.status}`);
  return body;
}

type Shell = { name: string; folder: string; startedAt: string; status: { state: string; msg?: string } | null };

/** The shells beside the agent, said as a short text for the coding agent. */
export async function listShells(access: EngineAccess): Promise<string> {
  const { terminals } = (await get(access, '/terminals')) as { terminals: Shell[] };
  if (!terminals.length) return 'The person has no shells open beside you.';
  return terminals
    .map((shell) => {
      const said = shell.status
        ? ` — its program says: ${shell.status.state}${shell.status.msg ? ` (${shell.status.msg})` : ''}`
        : '';
      return `${shell.name}: in ${shell.folder}, opened ${shell.startedAt}${said}`;
    })
    .join('\n');
}

/** A shell's last lines as plain text: what the person ran and what came out. */
export async function readShell(access: EngineAccess, name: string, lines: number): Promise<string> {
  const query = new URLSearchParams({ lines: String(lines) });
  const output = (await get(access, `/terminals/${encodeURIComponent(name)}/output?${query}`)) as {
    text: string;
    truncated: boolean;
  };
  const text = output.text.trimEnd();
  return `${output.truncated ? `(earlier lines left out)\n` : ''}${text || '(nothing shown yet)'}`;
}

export const shellToolText = {
  list: 'Lists the shells the person has open beside you (a terminal panel next to this conversation), each by its name, its folder, and what its program says it is doing. Use it before reading one.',
  read: 'Reads what one of the shells beside you shows, as plain text: the commands the person ran there and what they printed, its last lines (older ones left out past `lines`). Use it when the person refers to something they ran or saw in their terminal.',
};
