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

/**
 * Reaching the engine, and naming its agents. The engine is the one `engine.json` names (`discover`), unless
 * `MURMELLO_ENGINE_URL` and `MURMELLO_ENGINE_TOKEN` name another address or token: an engine reached through a
 * forwarded port with its `remote.json`, say.
 */

/** Why a command stops short, and its exit code: 1 the engine refused or it didn't happen, 2 the command was wrong, 3 no
 *  engine was found. `code` is the engine's code for a refusal, or one of the tool's own. */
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

/** A refusal, or an engine not found, as a `Failure`; anything else is thrown on. */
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

/**
 * A client of the engine, checked to answer and to speak a contract this tool can use: an engine too old or too new
 * for it is refused in words, before any command is tried on it.
 */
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

/**
 * The agent `named` names: its id; else the one agent with that name; else the one whose id (with or without `agt-`) or
 * name starts with it. A full id is taken as it is, unlisted, so a caller bound to one agent (which can't list the
 * others) still names it.
 */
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

/** The parts of a version (`2.1.3 (Claude Code)` is 2, 1, 3), for comparing. */
const parts = (version: string) => (version.match(/\d+(\.\d+)*/)?.[0] ?? '').split('.').map(Number);

/**
 * Whether the installed release is one the runtime's driver speaks: of a major it drives, and no older than its first.
 * The engine's own terminal runtime has no driver and no release to check.
 */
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

/** A new agent as `murmello new` and `create_agent` take it. */
export type AgentToMake = {
  folder: string;
  runtime?: string | undefined;
  name?: string | undefined;
  worktree?: boolean | undefined;
  sandbox?: boolean | undefined;
  mode?: string | undefined;
  model?: string | undefined;
  message?: string | undefined;
};

/**
 * Makes an agent and, given a message, sends it as its first (which starts it). Without a runtime named, the first usable
 * one the engine lists is taken. A folder is a full path (or one from `~/`); a relative one
 * is read from this process's folder. When the message is refused the agent stays made, and the failure says its id.
 */
export async function makeAgent(
  client: EngineClient,
  wanted: AgentToMake,
): Promise<{ agent: Agent; message?: SentMessage }> {
  const folder = wanted.folder.startsWith('~/') ? wanted.folder : resolve(wanted.folder);
  let runtime = wanted.runtime;
  if (!runtime) {
    // A terminal agent needs a command, which this doesn't take: a coding agent with a conversation is what is made.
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
  try {
    return { agent, message: await client.sendMessage(agent.id, { text: wanted.message, id: randomUUID() }) };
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
