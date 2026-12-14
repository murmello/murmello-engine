import { execFile } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { readFileSync, realpathSync } from 'node:fs';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { promisify } from 'node:util';
import type * as claudeSdk from '@anthropic-ai/claude-agent-sdk';
import { z } from 'zod';
import { listPeers, peerToolText, sendMessage } from '../../peers.js';
import { engineFrom, listShells, readShell, readShellCommands, shellToolText } from '../../shells.js';
import { type GivenServer, givenServers } from '../../tool-servers.js';
import { widgetBytes, widgetGuide, widgetToolText } from '../../widgets.js';
import { listAgents, readAgent, sendToAgent, startAgent, stopAgent, workspaceToolText } from '../../workspace.js';
import { adoptWorktree, leaveWorktree, ownWorktree, reportDirectory, reportTitle } from '../../worktrees.js';
import { load } from './copy.js';
import {
  billedByToken,
  type ClaudeSdk,
  type FromClaude,
  type SdkQuery,
  type SdkUserMessage,
  type ToClaude,
} from './wire.js';

class Input implements AsyncIterable<SdkUserMessage> {
  private waiting: SdkUserMessage[] = [];
  private wake: (() => void) | null = null;
  private ended = false;
  push(message: SdkUserMessage) {
    this.waiting.push(message);
    this.wake?.();
  }
  end() {
    this.ended = true;
    this.wake?.();
  }
  async *[Symbol.asyncIterator]() {
    for (;;) {
      while (this.waiting.length) yield this.waiting.shift()!;
      if (this.ended) return;
      await new Promise<void>((resolve) => {
        this.wake = resolve;
      });
      this.wake = null;
    }
  }
}

export const sandboxVariable = 'MURMELLO_SANDBOX_HIDDEN';
export const libraryVariable = 'MURMELLO_CLAUDE_LIBRARY';
export const plainVariable = 'MURMELLO_CLAUDE_PLAIN';
export const workspaceVariable = 'MURMELLO_WORKSPACE_AGENT';

async function gitFolder(cwd: string): Promise<string | null> {
  try {
    const { stdout } = await promisify(execFile)(
      'git',
      ['-C', cwd, 'rev-parse', '--path-format=absolute', '--git-common-dir'],
      { timeout: 5_000 },
    );
    const folder = stdout.trim();
    return folder.startsWith('/') && !`${folder}/`.startsWith(`${cwd}/`) ? folder : null;
  } catch {
    return null;
  }
}

async function confinement(cwd: string, hidden: string[]): Promise<Record<string, unknown>> {
  const git = await gitFolder(cwd);
  return {
    sandbox: {
      enabled: true,
      failIfUnavailable: true,
      allowUnsandboxedCommands: false,
      filesystem: {
        denyRead: hidden,
        denyWrite: [...hidden, ...(git ? [join(git, 'hooks'), join(git, 'config')] : [])],
        ...(git ? { allowWrite: [git] } : {}),
      },
    },
    settings: { permissions: { deny: hidden.flatMap((path) => [`Read(/${path}/**)`, `Edit(/${path}/**)`]) } },
  };
}

const SERVERS_WITHIN = 4_000;
const within = (work: Promise<void>, ms: number) =>
  new Promise<void>((resolve) => {
    const timer = setTimeout(resolve, ms);
    void work.finally(() => {
      clearTimeout(timer);
      resolve();
    });
  });

const TITLE_LOOKS = [2_000, 6_000, 15_000, 40_000];
const MOST_TITLE = 200;
const MOST_FIRST_WORDS = 60;

function firstWords(prompt: string): string {
  const line = prompt.trim().split('\n')[0]?.trim() ?? '';
  if (line.length <= MOST_FIRST_WORDS) return line;
  const cut = line.slice(0, MOST_FIRST_WORDS);
  const word = cut.lastIndexOf(' ');
  return `${(word > MOST_FIRST_WORDS / 2 ? cut.slice(0, word) : cut).trimEnd()}…`;
}

type Answer = {
  allow: boolean;
  always?: boolean;
  stopped?: boolean;
  input?: Record<string, unknown>;
  message?: string;
};

export class ClaudeChild {
  private input = new Input();
  private query: SdkQuery | null = null;
  private ready: SdkQuery | null = null;
  private session = '';
  private cwd = '';
  private readonly asks = new Map<string, (answer: Answer) => void>();

  constructor(
    private readonly sdk: ClaudeSdk,
    private readonly environment: Record<string, string>,
    private readonly extra: Record<string, unknown>,
    private readonly send: (message: FromClaude) => void,
    private readonly more: {
      hidden?: string[];
      settingSources?: string[];
      placed?: (at: string, from: string) => void;
      servers?: () => Promise<GivenServer[] | null>;
      titled?: (title: string) => Promise<string | null>;
    } = {},
  ) {}

  private titleSaid = '';
  private titleLooks: ReturnType<typeof setTimeout>[] = [];

  private async sayTitle(anew: boolean): Promise<boolean> {
    const { session, cwd } = this;
    const say = this.more.titled;
    if (!say || !session || !this.sdk.getSessionInfo) return true;
    const info = await this.sdk.getSessionInfo(session, { dir: cwd }).catch(() => undefined);
    if (!info || this.session !== session) return false;
    const written = info.customTitle?.trim() ?? '';
    const title = (written || firstWords(info.firstPrompt ?? '')).slice(0, MOST_TITLE);
    if (!title || (!anew && title === this.titleSaid)) return Boolean(written);
    const theirs = await say(title).catch(() => undefined);
    if (theirs === undefined) return Boolean(written);
    this.titleSaid = title;
    if (theirs && theirs !== written) {
      await this.sdk.renameSession?.(session, theirs, { dir: cwd }).catch(() => undefined);
    }
    return Boolean(written);
  }

  private lookForTitle() {
    for (const look of this.titleLooks) clearTimeout(look);
    const session = this.session;
    let found = false;
    this.titleLooks = TITLE_LOOKS.map((after) =>
      setTimeout(() => {
        if (found || this.session !== session) return;
        void this.sayTitle(false).then((written) => {
          found ||= written;
        });
      }, after),
    );
  }

  private given = '[]';
  private givenNames = new Set<string>();
  private giving: { query: SdkQuery; done: Promise<void> } | null = null;
  private line: Promise<void> = Promise.resolve();

  private takeServers(query: SdkQuery): Promise<void> {
    if (this.giving?.query === query) return this.giving.done;
    const done = this.giveServers(query)
      .catch((error) => {
        process.stderr.write(
          `claude-child: the tool servers: ${error instanceof Error ? error.message : String(error)}\n`,
        );
      })
      .finally(() => {
        if (this.giving?.done === done) this.giving = null;
      });
    this.giving = { query, done };
    return done;
  }

  private async giveServers(query: SdkQuery): Promise<void> {
    const ask = this.more.servers;
    if (!ask || typeof query.setMcpServers !== 'function') return;
    const opened = await query.initializationResult().then(
      () => true,
      () => false,
    );
    if (!opened) return;
    const servers = await ask();
    const said = JSON.stringify(servers);
    if (!servers || this.query !== query || said === this.given) return;
    const has = (await query.mcpServerStatus?.().catch(() => [])) ?? [];
    const theirs = new Set(
      has.flatMap((server) => (server.name && !this.givenNames.has(server.name) ? [server.name] : [])),
    );
    const ours = servers.filter((server) => !theirs.has(server.name));
    const set = (await query.setMcpServers({
      ...((this.extra.mcpServers as Record<string, unknown> | undefined) ?? {}),
      ...Object.fromEntries(
        ours.map((server) => [server.name, { type: 'http', url: server.url, headers: server.headers }]),
      ),
    })) as { errors?: Record<string, unknown> } | undefined;
    if (this.query !== query) return;
    this.given = said;
    this.givenNames = new Set(ours.map((server) => server.name));
    const failed = Object.keys(set?.errors ?? {});
    if (failed.length) process.stderr.write(`claude-child: the tool servers: not reached: ${failed.join(', ')}\n`);
  }

  private inOrder(work: () => Promise<void>): Promise<void> {
    const done = this.line.then(work);
    this.line = done.catch(() => undefined);
    return done;
  }

  async handle(request: ToClaude) {
    switch (request.op) {
      case 'open':
        return this.open(request.session, request.cwd, request.resume, request.at);
      case 'prompt': {
        const { input, query } = this;
        return this.inOrder(async () => {
          if (query) await within(this.takeServers(query), SERVERS_WITHIN);
          input.push({
            type: 'user',
            message: { role: 'user', content: [{ type: 'text', text: request.text }] },
            parent_tool_use_id: null,
            uuid: request.uuid,
            priority: 'next',
          });
          this.lookForTitle();
        });
      }
      case 'interrupt':
        return this.inOrder(async () => {
          const receipt = await this.query?.interrupt({ cancelQueued: true }).catch(() => undefined);
          this.send({
            type: 'done',
            rid: request.rid,
            ...(receipt?.cancelled ? { cancelled: receipt.cancelled } : {}),
          });
        });
      case 'set': {
        try {
          if (!this.query) throw new Error('no session');
          if (request.what === 'model') await this.query.setModel(request.value);
          else if (request.what === 'effort') await this.query.applyFlagSettings?.({ effortLevel: request.value });
          else if (request.what === 'fast') await this.query.applyFlagSettings?.({ fastMode: request.value === 'on' });
          else await this.query.setPermissionMode(request.value);
          this.send({ type: 'done', rid: request.rid });
        } catch (error) {
          this.send({ type: 'done', rid: request.rid, error: error instanceof Error ? error.message : String(error) });
        }
        return;
      }
      case 'answer': {
        const answer = this.asks.get(request.id);
        this.asks.delete(request.id);
        answer?.({
          allow: request.allow,
          ...(request.always ? { always: true } : {}),
          ...(request.stopped ? { stopped: true } : {}),
          ...(request.input ? { input: request.input } : {}),
          ...(request.message ? { message: request.message } : {}),
        });
        return;
      }
      case 'history': {
        const messages = (await this.sdk.getSessionMessages?.(this.session, { dir: this.cwd }).catch(() => [])) ?? [];
        this.send({ type: 'done', rid: request.rid, messages });
        return;
      }
      case 'context': {
        try {
          if (!this.query?.getContextUsage) throw new Error('no session');
          this.send({
            type: 'done',
            rid: request.rid,
            context: await this.query.getContextUsage({ detail: request.detail }),
          });
        } catch (error) {
          this.send({ type: 'done', rid: request.rid, error: error instanceof Error ? error.message : String(error) });
        }
        return;
      }
      case 'mcp':
        return this.answer(request.rid, async (query) => {
          if (typeof query.getMcpStatus === 'function') {
            const said = await query.getMcpStatus();
            if (Array.isArray(said?.mcpServers)) return { mcp: said.mcpServers };
          }
          if (typeof query.mcpServerStatus !== 'function') throw new Error('not available');
          return { mcp: await query.mcpServerStatus() };
        });
      case 'mcp-act':
        return this.answer(request.rid, async (query) => {
          if (request.act === 'reconnect') {
            if (typeof query.reconnectMcpServer !== 'function') throw new Error('not available');
            await query.reconnectMcpServer(request.server);
          } else {
            if (typeof query.toggleMcpServer !== 'function') throw new Error('not available');
            await query.toggleMcpServer(request.server, request.act === 'enable');
          }
          return {};
        });
      case 'panel':
        return this.answer(request.rid, async (query) => ({ panel: await this.panel(query, request.name) }));
      case 'aside':
        return this.answer(request.rid, async (query) => {
          if (typeof query.askSideQuestion !== 'function') throw new Error('not available');
          const said = await query.askSideQuestion(request.text);
          return { aside: typeof said?.response === 'string' ? said.response : null };
        });
      case 'task-output':
        return this.answer(request.rid, async (query) => {
          const outputs: Record<string, string> = {};
          if (typeof query.getTaskOutput === 'function')
            await Promise.all(
              request.ids.map(async (id) => {
                const said = await query.getTaskOutput!(id).catch(() => null);
                if (typeof said?.output === 'string') outputs[id] = said.output;
              }),
            );
          return { outputs };
        });
      case 'task-stop':
        return this.answer(request.rid, async (query) => {
          if (typeof query.stopTask !== 'function') throw new Error('not available');
          await query.stopTask(request.id);
          return {};
        });
      case 'withdraw':
        return this.inOrder(async () => {
          const query = this.query;
          const withdrawn =
            typeof query?.cancelAsyncMessage === 'function'
              ? await query.cancelAsyncMessage(request.uuid).catch(() => false)
              : false;
          this.send({ type: 'done', rid: request.rid, withdrawn: withdrawn === true });
        });
      case 'send-now':
        return this.inOrder(async () => {
          const query = this.query;
          try {
            if (typeof query?.sendQueuedNow === 'function') await query.sendQueuedNow(request.uuid);
            else await query?.interrupt();
            this.send({ type: 'done', rid: request.rid });
          } catch (error) {
            this.send({
              type: 'done',
              rid: request.rid,
              error: error instanceof Error ? error.message : String(error),
            });
          }
        });
      case 'rewind':
        return this.rewind(request.rid, request.uuid, request.files);
      case 'fork':
        return this.fork(request.rid, request.uuid, request.before);
      case 'close':
        this.close();
        return;
    }
  }

  private async answer(
    rid: number,
    work: (query: SdkQuery) => Promise<Omit<Extract<FromClaude, { type: 'done' }>, 'type' | 'rid'>>,
  ) {
    try {
      if (!this.query) throw new Error('no session');
      this.send({ type: 'done', rid, ...(await work(this.query)) });
    } catch (error) {
      this.send({ type: 'done', rid, error: error instanceof Error ? error.message : String(error) });
    }
  }

  private async panel(query: SdkQuery, name: string): Promise<unknown> {
    const missing = () => {
      throw new Error('not available');
    };
    switch (name) {
      case 'usage': {
        const usage = query.usage_EXPERIMENTAL_MAY_CHANGE_DO_NOT_RELY_ON_THIS_API_YET;
        return typeof usage === 'function' ? usage.call(query, { skipBehaviors: true }) : missing();
      }
      case 'status':
        return typeof query.getStatus === 'function' ? query.getStatus() : missing();
      case 'memory':
        return typeof query.getMemoryDialog === 'function' ? query.getMemoryDialog() : missing();
      case 'hooks':
        return typeof query.getHooksListing === 'function' ? query.getHooksListing() : missing();
      case 'skills':
        return typeof query.getSkillsDialog === 'function' ? query.getSkillsDialog() : missing();
      case 'permissions':
        return typeof query.listPermissionRules === 'function' ? query.listPermissionRules() : missing();
      case 'plugins':
        return typeof query.reloadPlugins === 'function'
          ? query.reloadPlugins({ holdOnCacheImpact: true, refuseIfBusy: true })
          : missing();
      case 'sandbox':
        return typeof query.getSandboxDialog === 'function' ? query.getSandboxDialog() : missing();
      case 'output-styles': {
        const ready = await query.initializationResult();
        return { current: ready.output_style, styles: ready.available_output_styles };
      }
      default:
        return missing();
    }
  }

  private async stored(session: string) {
    if (!this.sdk.getSessionMessages) throw new Error('This Claude Code can’t read its sessions.');
    return this.sdk.getSessionMessages(session, { dir: this.cwd });
  }

  private async rewind(rid: number, uuid: string, files: boolean) {
    try {
      const messages = await this.stored(this.session);
      const index = messages.findIndex((message) => message.uuid === uuid);
      if (index < 0 || messages[index]!.type !== 'user') throw new Error('That message isn’t in the session.');
      const at = index > 0 ? (messages[index - 1]!.uuid ?? null) : null;
      if (index > 0 && !at) throw new Error('The session can’t be reopened before that message.');
      let restored: 'restored' | 'kept' | 'unavailable' = 'kept';
      let changed: number | undefined;
      if (files) {
        const query = this.query;
        restored = 'unavailable';
        if (query?.rewindFiles) {
          const preview = await query.rewindFiles(uuid, { dryRun: true }).catch(() => null);
          if (preview?.canRewind) {
            const done = await query.rewindFiles(uuid).catch(() => null);
            if (done?.canRewind) {
              restored = 'restored';
              changed = preview.filesChanged?.length ?? 0;
            }
          }
        }
      }
      this.send({ type: 'done', rid, at, files: restored, ...(changed !== undefined ? { changed } : {}) });
    } catch (error) {
      this.send({ type: 'done', rid, error: error instanceof Error ? error.message : String(error) });
    }
  }

  private async fork(rid: number, uuid: string, before: boolean) {
    try {
      if (!this.sdk.forkSession) throw new Error('This Claude Code can’t fork a session.');
      const messages = await this.stored(this.session);
      const index = messages.findIndex((message) => message.uuid === uuid);
      if (index < 0) throw new Error('That point isn’t in the session.');
      const cut = before ? index - 1 : index;
      if (cut < 0) {
        this.send({ type: 'done', rid, session: null, marks: {} });
        return;
      }
      const kept = messages.slice(0, cut + 1);
      const { sessionId } = await this.sdk.forkSession(this.session, {
        dir: this.cwd,
        upToMessageId: kept.at(-1)!.uuid!,
      });
      const copied = await this.stored(sessionId).catch(() => []);
      const aligned = copied.length === kept.length && copied.every((message, at) => message.type === kept[at]!.type);
      const marks: Record<string, string> = {};
      if (aligned)
        kept.forEach((message, at) => {
          const now = copied[at]!.uuid;
          if (message.uuid && now) marks[message.uuid] = now;
        });
      this.send({ type: 'done', rid, session: sessionId, marks });
    } catch (error) {
      this.send({ type: 'done', rid, error: error instanceof Error ? error.message : String(error) });
    }
  }

  private async open(session: string, cwd: string, resume: boolean, at?: string) {
    this.close();
    this.input = new Input();
    this.session = session;
    this.cwd = cwd;
    this.titleSaid = '';
    const executable = this.environment.CLAUDE_CODE_EXECUTABLE;
    const confined = this.more.hidden ? await confinement(cwd, this.more.hidden) : {};
    const query = this.sdk.query({
      prompt: this.input,
      options: {
        cwd,
        env: { CLAUDE_CODE_ENABLE_TODO_TOOLS: '1', ...this.environment },
        ...(executable ? { pathToClaudeCodeExecutable: executable } : {}),
        ...(resume ? { resume: session, ...(at ? { resumeSessionAt: at } : {}) } : { sessionId: session }),
        enableFileCheckpointing: true,
        systemPrompt: { type: 'preset', preset: 'claude_code' },
        settingSources: this.more.settingSources ?? ['user', 'project', 'local'],
        includePartialMessages: true,
        allowDangerouslySkipPermissions: true,
        canUseTool: (
          name: string,
          input: Record<string, unknown>,
          options: { signal: AbortSignal; suggestions?: unknown[]; toolUseID?: string; title?: string },
        ) => this.ask(name, input, options),
        stderr: (data: string) => process.stderr.write(data),
        ...this.extra,
        ...confined,
      },
    });
    this.query = query;
    this.given = '[]';
    this.givenNames = new Set();
    void this.read(query);
    void this.takeServers(query);
    try {
      const ready = await query.initializationResult();
      this.ready = query;
      const configDirectory =
        this.environment.CLAUDE_CONFIG_DIR ?? join(this.environment.HOME ?? '/home/agent', '.claude');
      let model: string | null = null,
        effort: string | null = null;
      try {
        const settings = JSON.parse(readFileSync(join(configDirectory, 'settings.json'), 'utf8')) as {
          model?: unknown;
          effortLevel?: unknown;
        };
        if (typeof settings.model === 'string') model = settings.model;
        if (typeof settings.effortLevel === 'string') effort = settings.effortLevel;
      } catch {}
      this.send({
        type: 'opened',
        commands: ready.commands ?? [],
        models: ready.models ?? [],
        model,
        effort,
        billed: billedByToken(ready.account),
      });
    } catch (error) {
      if (this.query === query) this.close();
      this.send({ type: 'failed', error: error instanceof Error ? error.message : String(error) });
    }
  }

  private async read(query: SdkQuery) {
    try {
      for await (const message of query) {
        if (this.query !== query) continue;
        const said = message as { type?: unknown; subtype?: unknown; cwd?: unknown };
        if (said.type === 'system' && said.subtype === 'init' && typeof said.cwd === 'string')
          this.more.placed?.(said.cwd, this.cwd);
        if (said.type === 'result') void this.sayTitle(true);
        this.send({ type: 'message', message });
      }
      if (this.query === query && this.ready === query) this.send({ type: 'ended' });
    } catch (error) {
      if (this.query === query && this.ready === query)
        this.send({ type: 'ended', error: error instanceof Error ? error.message : String(error) });
    }
  }

  private async ask(
    name: string,
    input: Record<string, unknown>,
    options: { signal: AbortSignal; suggestions?: unknown[]; toolUseID?: string; title?: string },
  ) {
    let id = options.toolUseID ?? randomUUID();
    while (this.asks.has(id)) id = randomUUID();
    const answered = new Promise<Answer>((resolve) => {
      this.asks.set(id, resolve);
      options.signal.addEventListener(
        'abort',
        () => {
          this.asks.delete(id);
          resolve({ allow: false, stopped: true });
        },
        { once: true },
      );
    });
    this.send({ type: 'ask', id, name, input, ...(options.title ? { title: options.title } : {}) });
    const answer = await answered;
    if (answer.allow)
      return {
        behavior: 'allow' as const,
        updatedInput: answer.input ?? input,
        ...(answer.always && options.suggestions ? { updatedPermissions: options.suggestions } : {}),
      };
    return {
      behavior: 'deny' as const,
      message: answer.stopped ? 'The turn was stopped.' : (answer.message ?? 'The person declined this.'),
      interrupt: answer.stopped === true,
    };
  }

  close() {
    for (const answer of this.asks.values()) answer({ allow: false, stopped: true });
    this.asks.clear();
    for (const look of this.titleLooks) clearTimeout(look);
    this.titleLooks = [];
    this.input.end();
    this.query?.close();
    this.query = null;
  }
}

async function said(work: () => Promise<string>, failed = "The shells couldn't be read") {
  try {
    return { content: [{ type: 'text' as const, text: await work() }] };
  } catch (error) {
    const why = error instanceof Error ? error.message : String(error);
    return { content: [{ type: 'text' as const, text: `${failed}: ${why}` }], isError: true };
  }
}

const readOnly = { annotations: { readOnlyHint: true } };

const agentNamed = z
  .string()
  .regex(/^agt-[0-9a-f]{12}$/)
  .describe('The agent, by its id as list_agents gives it: agt-…');

function workspaceTools(sdk: typeof claudeSdk, engine: NonNullable<ReturnType<typeof engineFrom>>) {
  const failed = "The agents couldn't be reached";
  return {
    tools: [
      sdk.tool('list_agents', workspaceToolText.list, {}, () => said(() => listAgents(engine), failed), readOnly),
      sdk.tool(
        'read_agent',
        workspaceToolText.read,
        {
          agent: agentNamed,
          entries: z
            .number()
            .int()
            .min(1)
            .max(200)
            .optional()
            .describe('How many of the latest entries of its conversation; 30 otherwise'),
        },
        ({ agent, entries }) => said(() => readAgent(engine, agent, entries ?? 30), failed),
        readOnly,
      ),
      sdk.tool(
        'send_to_agent',
        workspaceToolText.send,
        {
          agent: agentNamed,
          text: z.string().min(1).max(100_000).describe('The message, as the agent will read it'),
          wait_for_idle: z
            .boolean()
            .optional()
            .describe('Wait until the agent has finished what it is doing, rather than reach it at its next step'),
        },
        ({ agent, text, wait_for_idle }) =>
          said(() => sendToAgent(engine, agent, text, wait_for_idle === true), "The message wasn't sent"),
      ),
      sdk.tool(
        'start_agent',
        workspaceToolText.start,
        {
          folder: z
            .string()
            .min(1)
            .max(4096)
            .describe('Where it works: a full path, or one from the home folder (~/…)'),
          text: z
            .string()
            .min(1)
            .max(100_000)
            .describe('Its first message: the whole task, with what it needs to know'),
          name: z.string().min(1).max(80).optional().describe('What it is called; the folder’s name otherwise'),
          worktree: z
            .boolean()
            .optional()
            .describe('Work in a git worktree of the folder’s repository, on a branch of its own'),
          profile: z
            .string()
            .regex(/^prf-[0-9a-f]{12}$/)
            .optional()
            .describe('The profile it runs on, by its id as list_agents gives it; the person’s own otherwise'),
        },
        ({ folder, text, name, worktree, profile }) =>
          said(
            () =>
              startAgent(engine, {
                folder,
                text,
                ...(name ? { name } : {}),
                ...(worktree ? { worktree } : {}),
                ...(profile ? { profile } : {}),
              }),
            "The agent wasn't started",
          ),
      ),
      sdk.tool('stop_agent', workspaceToolText.stop, { agent: agentNamed }, ({ agent }) =>
        said(() => stopAgent(engine, agent), "The agent wasn't stopped"),
      ),
    ],
    allowed: ['mcp__murmello__list_agents', 'mcp__murmello__read_agent'],
  };
}

function peerTools(sdk: typeof claudeSdk, engine: NonNullable<ReturnType<typeof engineFrom>>) {
  return {
    tools: [
      sdk.tool(
        'list_peers',
        peerToolText.list,
        {},
        () => said(() => listPeers(engine), "The other agents couldn't be listed"),
        readOnly,
      ),
      sdk.tool(
        'send_message',
        peerToolText.send,
        {
          to: z.string().min(1).max(64).describe('The agent it goes to: its handle, as list_peers names it, or its id'),
          text: z.string().min(1).max(100_000).describe('The message, as the other agent will read it'),
          wait_for_idle: z
            .boolean()
            .optional()
            .describe(
              'Wait until the other agent has finished what it is doing, rather than reach it at its next step',
            ),
        },
        ({ to, text, wait_for_idle }) =>
          said(() => sendMessage(engine, to, text, wait_for_idle === true), "The message wasn't sent"),
      ),
    ],
    allowed: ['mcp__murmello__list_peers', 'mcp__murmello__send_message'],
  };
}

function shellTools(
  sdk: typeof claudeSdk,
  engine: NonNullable<ReturnType<typeof engineFrom>>,
  workspace: boolean,
): Record<string, unknown> {
  const others = workspace ? workspaceTools(sdk, engine) : peerTools(sdk, engine);
  const server = sdk.createSdkMcpServer({
    name: 'murmello',
    version: '1.0.0',
    tools: [
      sdk.tool('list_shells', shellToolText.list, {}, () => said(() => listShells(engine)), readOnly),
      sdk.tool(
        'read_shell',
        shellToolText.read,
        {
          name: z
            .string()
            .regex(/^shell(-[0-9]{1,3})?$/)
            .describe('The shell, as list_shells names it: shell, shell-2 …'),
          lines: z.number().int().min(1).max(2000).optional().describe('How many of its last lines; 200 otherwise'),
        },
        ({ name, lines }) => said(() => readShell(engine, name, lines ?? 200)),
        readOnly,
      ),
      sdk.tool(
        'read_shell_commands',
        shellToolText.commands,
        {
          name: z
            .string()
            .regex(/^shell(-[0-9]{1,3})?$/)
            .describe('The shell, as list_shells names it: shell, shell-2 …'),
          count: z.number().int().min(1).max(50).optional().describe('How many of its last commands; 3 otherwise'),
          lines: z
            .number()
            .int()
            .min(1)
            .max(2000)
            .optional()
            .describe('How many of the last lines of each one’s output; 200 otherwise'),
        },
        ({ name, count, lines }) => said(() => readShellCommands(engine, name, count ?? 3, lines ?? 200)),
        readOnly,
      ),
      ...others.tools,
      sdk.tool('widget_guide', widgetToolText.guide, {}, async () => said(async () => widgetGuide), readOnly),
      sdk.tool(
        'show_widget',
        widgetToolText.show,
        {
          title: z
            .string()
            .regex(/^[a-z0-9_]{1,60}$/)
            .describe('A short snake_case name for it, specific: q4_revenue_by_region, not chart'),
          widget_code: z
            .string()
            .min(1)
            .max(widgetBytes)
            .describe('The SVG (starting with <svg) or HTML fragment to draw'),
        },
        async () => said(async () => 'Shown to the person, inline in the conversation.'),
        readOnly,
      ),
    ],
  });
  return {
    mcpServers: { murmello: server },
    allowedTools: [
      'mcp__murmello__list_shells',
      'mcp__murmello__read_shell',
      'mcp__murmello__read_shell_commands',
      ...others.allowed,
      'mcp__murmello__widget_guide',
      'mcp__murmello__show_widget',
    ],
  };
}

function real(path: string) {
  try {
    return realpathSync(path);
  } catch {
    return path;
  }
}

const reportWorktree = (error: unknown) =>
  process.stderr.write(`claude-child: the worktree: ${error instanceof Error ? error.message : String(error)}\n`);

function follow(engine: NonNullable<ReturnType<typeof engineFrom>>): {
  hooks: Record<string, unknown>;
  placed: (at: string, from: string) => void;
} {
  type Input = {
    agent_id?: string;
    cwd?: unknown;
    tool_name?: string;
    tool_input?: { path?: unknown };
    tool_response?: { worktreePath?: unknown };
  };
  let last: string | null = null;
  const say = async (at: string) => {
    if (at === last) return;
    last = at;
    await reportDirectory(engine, at).catch(reportWorktree);
  };
  const settled = async (input: Input) => {
    if (!input.agent_id && typeof input.cwd === 'string') await say(input.cwd);
    return {};
  };
  const reasons: Record<string, string> = {
    worktree_taken: 'Another agent works in that worktree. Make one of your own by giving EnterWorktree a name.',
    worktree_elsewhere:
      'That worktree belongs to a repository outside this agent’s folder, where Murmello can’t keep track of it.',
  };
  const refuse = (reason: string) => ({
    hookSpecificOutput: { hookEventName: 'PreToolUse', permissionDecision: 'deny', permissionDecisionReason: reason },
  });
  const hooks = {
    PreToolUse: [
      {
        matcher: 'EnterWorktree',
        hooks: [
          async (input: Input) => {
            if (input.agent_id) return {};
            try {
              const own = await ownWorktree(engine);
              if (own && !own.adopted)
                return refuse(
                  `This agent already works in a worktree of its own, on branch ${own.branch}, which Murmello made with it. Stay in it: its work is landed from the app.`,
                );
            } catch {
              return refuse('Murmello couldn’t be reached to keep track of the worktree. Try again in a moment.');
            }
            const path = input.tool_input?.path;
            if (typeof path !== 'string') return {};
            const refused = await adoptWorktree(engine, path, true).then(
              () => null,
              (error: unknown) => (error instanceof Error ? error.message : String(error)),
            );
            return refused && reasons[refused] ? refuse(reasons[refused]) : {};
          },
        ],
      },
    ],
    PostToolUse: [
      {
        matcher: 'EnterWorktree|ExitWorktree',
        hooks: [
          async (input: Input) => {
            if (input.agent_id) return {};
            const path = input.tool_response?.worktreePath;
            if (input.tool_name === 'ExitWorktree') await leaveWorktree(engine).catch(reportWorktree);
            else if (typeof path === 'string') await adoptWorktree(engine, path).catch(reportWorktree);
            last = null;
            if (typeof input.cwd === 'string') await say(input.cwd);
            return {};
          },
        ],
      },
    ],
    PostToolBatch: [{ hooks: [settled] }],
    Stop: [{ hooks: [settled] }],
  };
  const placed = (at: string, from: string) => {
    if (at === last) return;
    void (async () => {
      if (real(at) === real(from)) await leaveWorktree(engine).catch(reportWorktree);
      else
        await adoptWorktree(engine, at).catch((error: unknown) => {
          if (!(error instanceof Error) || error.message !== 'not_a_worktree') reportWorktree(error);
        });
      last = null;
      await say(at);
    })();
  };
  return { hooks, placed };
}

export async function runChild() {
  const environment = Object.fromEntries(
    Object.entries(process.env).filter((entry): entry is [string, string] => typeof entry[1] === 'string'),
  );
  const engine = engineFrom(environment);
  const hidden = environment[sandboxVariable] ? (JSON.parse(environment[sandboxVariable]) as string[]) : null;
  delete environment[sandboxVariable];
  const sdk = await load(environment[libraryVariable]);
  delete environment[libraryVariable];
  const plain = environment[plainVariable] !== undefined;
  delete environment[plainVariable];
  const workspace = environment[workspaceVariable] !== undefined;
  delete environment[workspaceVariable];
  const following = engine ? follow(engine) : null;
  const child = new ClaudeChild(
    sdk as unknown as ClaudeSdk,
    environment,
    engine && following ? { ...shellTools(sdk, engine, workspace), hooks: following.hooks } : {},
    (message) => {
      process.stdout.write(`${JSON.stringify(message)}\n`);
    },
    {
      ...(hidden ? { hidden } : {}),
      ...(plain ? { settingSources: [] } : {}),
      ...(following ? { placed: following.placed } : {}),
      ...(engine && !plain
        ? { servers: () => givenServers(engine), titled: (title) => reportTitle(engine, title) }
        : {}),
    },
  );
  for await (const line of createInterface({ input: process.stdin })) {
    let request: ToClaude;
    try {
      request = JSON.parse(line) as ToClaude;
    } catch {
      continue;
    }
    void child
      .handle(request)
      .catch((error) =>
        process.stderr.write(`claude-child: ${error instanceof Error ? error.message : String(error)}\n`),
      );
  }
  child.close();
  process.exit(0);
}
