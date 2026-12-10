import { readFile } from 'node:fs/promises';

/**
 * The shells beside an agent, as its coding agent reads them: which there are, what one shows (what the person ran
 * in it and what came out), and the commands run in one, each with its own output and exit code, from the engine's own
 * routes (`listTerminals`, `readTerminal`, `readTerminalCommands`). Any runtime's driver offers these to its coding
 * agent as tools of its own; nothing here is a runtime's.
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

type ShellCommand = {
  line: string | null;
  output: string;
  truncated: boolean;
  exit: number | null;
  startedAt: string;
  endedAt: string | null;
};

/** How long a command ran, in the unit that reads best; nothing when its times can't be read. */
function took(from: string, to: string): string {
  const ms = Date.parse(to) - Date.parse(from);
  if (!Number.isFinite(ms) || ms < 0) return '';
  if (ms < 1000) return `, took ${ms} ms`;
  if (ms < 60_000) return `, took ${(ms / 1000).toFixed(1)} s`;
  return `, took ${Math.floor(ms / 60_000)} min ${Math.round((ms % 60_000) / 1000)} s`;
}

/**
 * A shell's last commands, each on its own: its line, how it ended and when, then what it printed. A shell that
 * doesn't mark its commands has none, and the coding agent is sent to what the shell shows instead.
 */
export async function readShellCommands(
  access: EngineAccess,
  name: string,
  count: number,
  lines: number,
): Promise<string> {
  const query = new URLSearchParams({ last: String(count), lines: String(lines) });
  const said = (await get(access, `/terminals/${encodeURIComponent(name)}/commands?${query}`)) as {
    marked: boolean;
    commands: ShellCommand[];
  };
  if (!said.marked) {
    return 'This shell doesn’t mark where its commands start and end (it isn’t zsh or bash, or it was opened before shells did), so its commands can’t be read one by one. Read what it shows with read_shell; a shell the person opens now marks them.';
  }
  if (!said.commands.length) return 'Nothing has been run in this shell yet.';
  return said.commands
    .map((command) => {
      const ended =
        command.endedAt === null
          ? 'still running'
          : `${command.exit === null ? 'ended, its exit code not said' : `exit ${command.exit}`}${took(command.startedAt, command.endedAt)}`;
      const output = command.output.trimEnd();
      return [
        `$ ${command.line ?? '(its line wasn’t said)'}`,
        `[${ended}; started ${command.startedAt}]`,
        `${command.truncated ? '(earlier lines left out)\n' : ''}${output || '(it printed nothing)'}`,
      ].join('\n');
    })
    .join('\n\n');
}

export const shellToolText = {
  list: 'Lists the shells the person has open beside you (a terminal panel next to this conversation), each by its name, its folder, and what its program says it is doing. Use it before reading one.',
  read: 'Reads what one of the shells beside you shows, as plain text: the commands the person ran there and what they printed, its last lines (older ones left out past `lines`). Use it when the person refers to something they saw in their terminal, or to a program still on its screen; for a command they ran and the error it gave, read_shell_commands is exact.',
  commands:
    'Reads the last commands the person ran in one of the shells beside you, each on its own: its line, its exit code, how long it took, and what it printed (the last `lines` of each, with no prompt or other command around it). One still running is the last, with what it has printed so far. Use it when the person refers to a command they ran or an error they got.',
};
