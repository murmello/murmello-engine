import { randomUUID } from 'node:crypto';
import { resolve } from 'node:path';
import { contractName, contractVersion, engineFit } from '@murmello/contract';
import {
  type Agent,
  DiscoveryError,
  discover,
  EngineClient,
  EngineError,
  type Runtime,
  type SentMessage,
} from '@murmello/contract/client';

export class Failure extends Error {
  override readonly name = 'Failure';
  readonly exit: 1 | 2 | 3;
  readonly code: string;
  readonly details: Record<string, unknown>;
  constructor(exit: 1 | 2 | 3, code: string, message: string, details: Record<string, unknown> = {}) {
    super(message);
    this.exit = exit;
    this.code = code;
    this.details = details;
  }
}

export const usage = (message: string) => new Failure(2, 'usage', message);

export function failure(error: unknown): Failure {
  if (error instanceof Failure) return error;
  if (error instanceof DiscoveryError) {
    const why =
      error.code === 'no_engine_file' ? 'No engine is running here' : 'The engine its file names is not answering';
    return new Failure(3, error.code, `${why} (${error.file})`);
  }
  if (error instanceof EngineError) {
    if (error.status === 0) return new Failure(3, error.code, 'The engine is not answering');
    return new Failure(1, error.code, `The engine refused: ${error.code} (${error.status})`, { status: error.status });
  }
  throw error;
}

export async function connect(): Promise<EngineClient> {
  const url = process.env.MURMELLO_ENGINE_URL;
  const token = process.env.MURMELLO_ENGINE_TOKEN;
  if ((url || token) && !(url && token))
    throw usage('MURMELLO_ENGINE_URL and MURMELLO_ENGINE_TOKEN are set together, or neither');
  const client = url && token ? new EngineClient({ url, token }) : await discover();
  const { contract } = await client.describe();
  const fit = engineFit(contract);
  if (fit === 'fits') return client;
  const speaks = contract ? `contract ${contractName(contract)}` : 'no contract it states';
  const needs = `contract ${contractName(contractVersion)}`;
  throw new Failure(
    1,
    fit,
    fit === 'engine_too_old'
      ? `The engine is older than this murmello needs: it speaks ${speaks}, and this needs ${needs}. Update it with murmello engine update.`
      : `The engine is newer than this murmello understands: it speaks ${speaks}, and this speaks ${needs}. Use the murmello installed with that engine.`,
  );
}

const fullId = /^agt-[0-9a-f]{12}$/;

export async function findAgent(client: EngineClient, named: string): Promise<Agent> {
  if (!named) throw usage('Name an agent: its id, or its name');
  if (fullId.test(named)) return client.agent(named);
  const agents = await client.agents();
  const byName = agents.filter((agent) => agent.name === named);
  const matches = byName.length
    ? byName
    : agents.filter(
        (agent) => agent.id.startsWith(named) || agent.id.startsWith(`agt-${named}`) || agent.name.startsWith(named),
      );
  const [only] = matches;
  if (only && matches.length === 1) return only;
  if (!matches.length) throw new Failure(1, 'agent_not_found', `No agent is named ${named}`);
  const width = Math.max(...matches.map((agent) => agent.name.length));
  const list = matches.map((agent) => `  ${agent.id}  ${agent.name.padEnd(width)}  ${agent.state}`).join('\n');
  throw new Failure(2, 'agent_ambiguous', `${matches.length} agents match ${named}:\n${list}`, {
    matches: matches.map(({ id, name, state }) => ({ id, name, state })),
  });
}

const parts = (version: string) => (version.match(/\d+(\.\d+)*/)?.[0] ?? '').split('.').map(Number);

export function usable(runtime: Runtime): boolean {
  if (runtime.surface === 'terminal') return true;
  if (!runtime.installed) return false;
  const installed = parts(runtime.installed);
  return runtime.drives.some((first) => {
    const from = parts(first);
    if (from[0] !== installed[0]) return false;
    for (let at = 0; at < Math.max(from.length, installed.length); at += 1) {
      const a = installed[at] ?? 0,
        b = from[at] ?? 0;
      if (a !== b) return a > b;
    }
    return true;
  });
}

const PLAIN_WORDS = /^[\w@%+=:,./ -]+$/;
const SETS_A_VARIABLE = /^\w+=/;

export function commandWords(line: string): string[] {
  const typed = line.trim();
  return PLAIN_WORDS.test(typed) && !SETS_A_VARIABLE.test(typed) ? typed.split(/ +/) : ['sh', '-c', typed];
}

export function commandLine(command: readonly string[]): string {
  const [program, flag, line] = command;
  if (command.length === 3 && program === 'sh' && flag === '-c' && line !== undefined) return line;
  return command.map((word) => (/\s/.test(word) ? `"${word}"` : word)).join(' ');
}

export type AgentToMake = {
  folder: string;
  command?: string[] | undefined;
  runtime?: string | undefined;
  name?: string | undefined;
  worktree?: boolean | undefined;
  sandbox?: boolean | undefined;
  mode?: string | undefined;
  model?: string | undefined;
  message?: string | undefined;
};

export async function makeAgent(
  client: EngineClient,
  wanted: AgentToMake,
): Promise<{ agent: Agent; message?: SentMessage }> {
  const folder = wanted.folder.startsWith('~/') ? wanted.folder : resolve(wanted.folder);
  if (wanted.command) return makeProgram(client, { ...wanted, folder, command: wanted.command });
  let runtime = wanted.runtime;
  if (!runtime) {
    const first = (await client.runtimes()).find((each) => each.surface === 'conversation' && usable(each));
    if (!first)
      throw new Failure(1, 'runtime_missing', 'No coding agent the engine drives is installed and usable here');
    runtime = first.type;
  }
  const agent = await client.createAgent({
    runtime,
    folder,
    ...(wanted.name ? { name: wanted.name } : {}),
    ...(wanted.worktree ? { worktree: {} } : {}),
    ...(wanted.sandbox ? { sandbox: true } : {}),
    ...(wanted.mode ? { mode: wanted.mode } : {}),
    ...(wanted.model ? { model: { model: wanted.model } } : {}),
  });
  if (wanted.message === undefined) return { agent };
  return { agent, message: await firstMessage(client, agent, { text: wanted.message, id: randomUUID() }) };
}

async function firstMessage(
  client: EngineClient,
  agent: Agent,
  message: Parameters<EngineClient['sendMessage']>[1],
): Promise<SentMessage> {
  try {
    return await client.sendMessage(agent.id, message);
  } catch (error) {
    const refused = failure(error);
    throw new Failure(
      refused.exit,
      refused.code,
      `Made ${agent.id}, but its first message failed: ${refused.message}`,
      {
        ...refused.details,
        agent: agent.id,
      },
    );
  }
}

async function makeProgram(
  client: EngineClient,
  wanted: AgentToMake & { command: string[] },
): Promise<{ agent: Agent; message?: SentMessage }> {
  const terminal = (await client.runtimes()).find((each) => each.surface === 'terminal');
  if (!terminal) throw new Failure(1, 'runtime_missing', 'This engine runs no agent in a terminal');
  const made = await client.createAgent({
    runtime: terminal.type,
    folder: wanted.folder,
    command: wanted.command,
    ...(wanted.name ? { name: wanted.name } : {}),
    ...(wanted.worktree ? { worktree: {} } : {}),
  });
  const agent = await client.startAgent(made.id);
  if (wanted.message === undefined) return { agent };
  const message = await firstMessage(client, agent, { text: wanted.message, id: randomUUID(), when: 'idle' });
  return { agent, message };
}
