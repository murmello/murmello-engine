import { randomUUID } from 'node:crypto';
import type { ParseArgsOptionsConfig } from 'node:util';
import { agentStates, remoteLevels } from '@murmello/contract';
import {
  type Agent,
  EngineError,
  type MessageWhen,
  type RemoteLevel,
  type SentMessage,
} from '@murmello/contract/client';
import { connect, Failure, findAgent, makeAgent, usable, usage } from './engine.ts';
import { serve } from './mcp.ts';
import { ago, conversationText, doing, pairs, table, tilde, waitsFor } from './text.ts';
import { type Until, untils, waitFor } from './wait.ts';

/**
 * The commands. Each answers one JSON document (what `--json` prints) and the same as plain text; or nothing, for one
 * that serves until stopped (`mcp`).
 */

export type Values = Record<string, string | boolean | (string | boolean)[] | undefined>;
export type Input = { positionals: string[]; values: Values };
/** `note` goes to stderr, with the text alone, so the text on stdout stays what a script reads. */
export type Answer = { json: unknown; text: string; note?: string; exit?: 0 | 1 };

export type Command = {
  /** How it is called, after `murmello `. */
  usage: string;
  summary: string;
  /** Each option's line in its help. */
  help?: string[];
  options?: ParseArgsOptionsConfig;
  run(input: Input): Promise<Answer | null>;
};

const text = (values: Values, name: string): string | undefined => {
  const value = values[name];
  return typeof value === 'string' ? value : undefined;
};

/** A whole number from `min` to `max`, or a usage failure naming the option. */
function whole(value: string | undefined, option: string, min: number, max: number): number | undefined {
  if (value === undefined) return undefined;
  const number = Number(value);
  if (!/^\d+$/.test(value) || number < min || number > max)
    throw usage(`--${option} is a whole number from ${min} to ${max}`);
  return number;
}

/** The positional at `at`, or a usage failure saying what it is. */
function positional(input: Input, at: number, what: string): string {
  const value = input.positionals[at];
  if (value === undefined) throw usage(`Missing ${what}`);
  return value;
}

function noMore(input: Input, count: number) {
  const extra = input.positionals[count];
  if (extra !== undefined) throw usage(`Unexpected ${extra}`);
}

const whens = ['now', 'idle'] as const;

function when(values: Values): MessageWhen | undefined {
  const value = text(values, 'when');
  if (value === undefined) return undefined;
  if (!(whens as readonly string[]).includes(value)) throw usage('--when is now or idle');
  return value as MessageWhen;
}

async function stdin(): Promise<string> {
  const chunks: Buffer[] = [];
  for await (const chunk of process.stdin) chunks.push(chunk as Buffer);
  return Buffer.concat(chunks).toString('utf8');
}

const delivered: Record<SentMessage['delivery'], string> = {
  turn: 'It started a turn.',
  handed: 'It went to the running turn.',
  held: 'It is held until the agent can take it.',
  duplicate: 'It had been delivered already.',
};

/** What an agent waiting for the person waits on: an approval, a question, or a shell by its name. */
const waitingOn = (agent: Agent | null) => {
  const what = agent?.waiting?.what ?? agent?.waitingTerminals[0]?.session;
  return what ? `: ${what}` : '';
};

/** What a level lets the person's other computers do on this one, as `remote` says it. */
const levelWords: Record<RemoteLevel, string> = {
  off: 'your other computers can’t reach this one’s agents',
  view: 'your other computers can read this one’s agents',
  control: 'your other computers can read, message and work with this one’s agents',
  full: 'your other computers can also make, start and end agents here',
};

const named = (agent: Pick<Agent, 'id' | 'name'>) => `${agent.id} (${agent.name})`;

export const commands: Record<string, Command> = {
  status: {
    usage: 'status',
    summary: "The engine's version and address, who this caller is, and how many agents are in each state",
    async run(input) {
      noMore(input, 0);
      const client = await connect();
      const engine = await client.describe();
      let agents: Agent[] | null = null;
      try {
        agents = await client.agents();
      } catch (error) {
        // A caller without `read`, or bound to one agent, can't list them.
        if (!(error instanceof EngineError && error.status === 403)) throw error;
      }
      const counts: Partial<Record<Agent['state'], number>> = {};
      for (const agent of agents ?? []) counts[agent.state] = (counts[agent.state] ?? 0) + 1;
      const inStates = agentStates.flatMap((state) => (counts[state] ? [`${counts[state]} ${state}`] : []));
      const { caller } = engine;
      return {
        json: { engine: { version: engine.version, url: client.url }, caller, agents: agents ? counts : null },
        text: pairs([
          ['engine', `${engine.version} at ${client.url}`],
          ['caller', `${caller.name}: ${caller.scopes.join(', ')}${caller.agent ? `, for ${caller.agent} alone` : ''}`],
          ['agents', agents ? inStates.join(', ') || 'none' : 'not listed for this caller'],
        ]),
      };
    },
  },

  ls: {
    usage: 'ls',
    summary: 'The agents: id, name, runtime, state, what each is doing or waits for, and its folder',
    async run(input) {
      noMore(input, 0);
      const agents = await (await connect()).agents();
      const rows = agents.map((agent) => [
        agent.id,
        agent.name,
        agent.runtime.type,
        agent.state,
        doing(agent),
        tilde(agent.worktree?.path ?? agent.folder),
      ]);
      return {
        json: { agents },
        text: agents.length ? table(['ID', 'NAME', 'RUNTIME', 'STATE', 'DOING', 'FOLDER'], rows) : 'No agents.',
      };
    },
  },

  runtimes: {
    usage: 'runtimes',
    summary: 'The coding agents the engine drives: whether each is installed and usable, and its modes',
    async run(input) {
      noMore(input, 0);
      const runtimes = await (await connect()).runtimes();
      const rows = runtimes.map((runtime) => [
        runtime.type,
        runtime.name,
        runtime.installed ?? '-',
        usable(runtime) ? 'yes' : 'no',
        runtime.modes.map((mode) => (mode.id === runtime.defaultMode ? `${mode.id}*` : mode.id)).join(', '),
      ]);
      return {
        json: { runtimes: runtimes.map((runtime) => ({ ...runtime, usable: usable(runtime) })) },
        text: table(['ID', 'NAME', 'INSTALLED', 'USABLE', 'MODES (* first)'], rows),
      };
    },
  },

  new: {
    usage:
      'new <folder> [--runtime <id>] [--name <name>] [--worktree] [--sandbox] [--mode <id>] [--model <id>] [--message <text>]',
    summary: 'Makes an agent in a folder, and prints its id; with --message, sends its first message, which starts it',
    help: [
      '--runtime <id>    the coding agent it runs (see `murmello runtimes`); the first usable one when left out',
      '--name <name>     its name; the engine picks one when left out',
      '--worktree        works in a worktree of its own, on a branch of its own, rather than in the folder',
      '--sandbox         its shell commands are confined to its folder and the hosts your settings allow',
      '--mode <id>       its first permission mode',
      '--model <id>      its first model',
      '--message <text>  its first message: it starts working on it',
    ],
    options: {
      runtime: { type: 'string' },
      name: { type: 'string' },
      worktree: { type: 'boolean' },
      sandbox: { type: 'boolean' },
      mode: { type: 'string' },
      model: { type: 'string' },
      message: { type: 'string' },
    },
    async run(input) {
      const folder = positional(input, 0, 'the folder it works in');
      noMore(input, 1);
      const { values } = input;
      const made = await makeAgent(await connect(), {
        folder,
        runtime: text(values, 'runtime'),
        name: text(values, 'name'),
        worktree: values.worktree === true,
        sandbox: values.sandbox === true,
        mode: text(values, 'mode'),
        model: text(values, 'model'),
        message: text(values, 'message'),
      });
      return { json: made, text: made.agent.id };
    },
  },

  send: {
    usage: 'send <agent> <text…> [--when now|idle]',
    summary: 'Sends an agent a message (the text from stdin when it is -), and says how it was delivered',
    help: [
      '--when now   hands it to a running turn where it can (the default)',
      '--when idle  waits for the agent to be idle',
      'A message the agent can’t take at once is held and delivered later.',
    ],
    options: { when: { type: 'string' } },
    async run(input) {
      const ref = positional(input, 0, 'the agent');
      const words = input.positionals.slice(1);
      if (!words.length) throw usage('Missing the message');
      const message = words.length === 1 && words[0] === '-' ? await stdin() : words.join(' ');
      if (!message.trim()) throw usage('The message is empty');
      const delivery = when(input.values);
      const client = await connect();
      const agent = await findAgent(client, ref);
      const sent = await client.sendMessage(agent.id, {
        text: message,
        id: randomUUID(),
        ...(delivery ? { when: delivery } : {}),
      });
      return { json: { agent: agent.id, ...sent }, text: `${delivered[sent.delivery]} (${sent.delivery})` };
    },
  },

  read: {
    usage: 'read <agent> [-n <count>] [--since <n>]',
    summary: "The conversation's latest entries as text: who said what, a line per tool call, approvals and notices",
    help: [
      '-n, --count <count>  how many of the log’s events to read, 30 by default (a tool’s updates are events too)',
      '--since <n>          the events after event n, the oldest first, rather than the latest',
    ],
    options: { count: { type: 'string', short: 'n' }, since: { type: 'string' } },
    async run(input) {
      const ref = positional(input, 0, 'the agent');
      noMore(input, 1);
      const limit = whole(text(input.values, 'count'), 'count', 1, 1000) ?? 30;
      const since = whole(text(input.values, 'since'), 'since', 0, Number.MAX_SAFE_INTEGER);
      const client = await connect();
      const agent = await findAgent(client, ref);
      const page = await client.conversationEvents(agent.id, { limit, ...(since === undefined ? {} : { since }) });
      return { json: { agent: agent.id, ...page }, text: conversationText(page.events) };
    },
  },

  wait: {
    usage: 'wait <agent> [--until idle|waiting|ended] [--timeout <seconds>]',
    summary: 'Returns when the agent is idle (or waiting for the person, or ended); at once when it already is',
    help: [
      '--until idle     between turns (the default)',
      '--until waiting  waiting for the person: an approval, a question, or a shell',
      '--until ended    ended',
      '--timeout <s>    gives up after this many seconds, and exits 1',
      'Exits 1 when it can’t get there: it ended or failed first, or was removed.',
    ],
    options: { until: { type: 'string' }, timeout: { type: 'string' } },
    async run(input) {
      const ref = positional(input, 0, 'the agent');
      noMore(input, 1);
      const until = (text(input.values, 'until') ?? 'idle') as Until;
      if (!untils.includes(until)) throw usage('--until is idle, waiting or ended');
      const seconds = whole(text(input.values, 'timeout'), 'timeout', 1, 2_000_000);
      const client = await connect();
      const agent = await findAgent(client, ref);
      const waited = await waitFor(client, agent.id, until, seconds === undefined ? {} : { timeoutMs: seconds * 1000 });
      const now = waited.agent;
      const said = {
        reached: until === 'waiting' ? `It waits for the person${waitingOn(now)}.` : `It is ${until}.`,
        ended: `It ended before it was ${until}.`,
        failed: `It failed${now?.reason ? ` (${now.reason})` : ''} before it was ${until}.`,
        removed: 'It was removed.',
        timeout: `After ${seconds}s it is still ${now?.state ?? 'unknown'}.`,
        cancelled: 'Stopped waiting.',
      }[waited.why];
      return {
        json: { agent: agent.id, until, why: waited.why, state: now?.state ?? null, record: now },
        text: `${named(agent)}: ${said}`,
        exit: waited.why === 'reached' ? 0 : 1,
      };
    },
  },

  inbox: {
    usage: 'inbox',
    summary: 'What waits for the person: approvals, questions, and shells that need them',
    async run(input) {
      noMore(input, 0);
      const items = await (await connect()).inbox();
      const rows = items.map((item) => [named(item.agent), item.what, ago(item.since), waitsFor(item)]);
      return {
        json: { items },
        text: items.length ? table(['AGENT', 'WHAT', 'WAITING', 'FOR'], rows) : 'Nothing waits for you.',
      };
    },
  },

  end: {
    usage: 'end <agent>',
    summary: 'Ends an agent: its processes stop; its folder and conversation stay',
    async run(input) {
      const ref = positional(input, 0, 'the agent');
      noMore(input, 1);
      const client = await connect();
      const agent = await client.endAgent((await findAgent(client, ref)).id);
      return { json: { agent }, text: `Ended ${named(agent)}.` };
    },
  },

  rm: {
    usage: 'rm <agent>',
    summary: 'Deletes an ended agent and its conversation for good; its folder stays',
    async run(input) {
      const ref = positional(input, 0, 'the agent');
      noMore(input, 1);
      const client = await connect();
      const agent = await findAgent(client, ref);
      await client.purgeAgent(agent.id);
      return { json: { removed: agent.id }, text: `Removed ${named(agent)}.` };
    },
  },

  update: {
    usage: 'update [--runtime <id>] [--auto on|off]',
    summary:
      'Looks for a newer release of a coding agent the engine holds a copy of, and takes it if it passes its check',
    help: [
      '--runtime <id>   the coding agent; the first one the engine holds a copy of when left out',
      '--auto on|off    whether the engine looks on its own every few hours, without looking now',
    ],
    options: { runtime: { type: 'string' }, auto: { type: 'string' } },
    async run(input) {
      noMore(input, 0);
      const client = await connect();
      const named = text(input.values, 'runtime');
      const found = (await client.runtimes()).find((each) => (named ? each.type === named : each.update !== null));
      if (!found?.update)
        throw new Failure(1, 'updates_unavailable', 'The engine holds no copy of that coding agent to update');
      const auto = text(input.values, 'auto');
      if (auto !== undefined) {
        if (auto !== 'on' && auto !== 'off') throw usage('--auto takes on or off');
        const runtime = await client.setRuntimeUpdate(found.type, auto === 'on');
        return { json: { runtime }, text: `${runtime.name}: looking for releases on its own is ${auto}.` };
      }
      let runtime = await client.lookForRuntimeUpdate(found.type);
      // Fetching a release and checking it takes minutes; the engine says when it is through.
      while (runtime.update?.checking) {
        await new Promise((resolve) => setTimeout(resolve, 2_000));
        runtime = (await client.runtimes()).find((each) => each.type === found.type) ?? runtime;
      }
      const problem = runtime.update?.problem;
      if (problem) throw new Failure(1, 'update_failed', `Newer releases couldn’t be looked for: ${problem}`);
      const held = runtime.update?.held;
      const outcome =
        runtime.installed !== found.installed
          ? `${runtime.name} is now ${runtime.installed}.`
          : held
            ? `${runtime.name} stays at ${runtime.installed}: ${held.version} is held. ${held.reason}`
            : `${runtime.name} ${runtime.installed} is the newest release.`;
      return { json: { runtime }, text: outcome };
    },
  },

  remote: {
    usage: 'remote [off|view|control|full]',
    summary: 'What your other computers may do on this one through the app: shown, or set',
    help: [
      'off      nothing: they only see that this computer is off to them',
      'view     read its agents, their conversations, files and changes; no terminals or previews',
      'control  also message, steer, stop and answer them, change their files and git, use their terminals and previews',
      'full     also make, start, fork and end agents',
    ],
    async run(input) {
      const asked = input.positionals[0];
      noMore(input, asked === undefined ? 0 : 1);
      if (asked !== undefined && !(remoteLevels as readonly string[]).includes(asked))
        throw usage(`${asked} is not a level: ${remoteLevels.join(', ')}`);
      const client = await connect();
      const level = asked ? await client.setRemoteAccess(asked as RemoteLevel) : await client.remoteAccess();
      return { json: { level }, text: `${level}: ${levelWords[level]}` };
    },
  },

  mcp: {
    usage: 'mcp',
    summary: 'Serves the engine to an MCP client on stdio: its agents, their conversations, and the inbox',
    async run(input) {
      noMore(input, 0);
      await serve();
      return null;
    },
  },
};
