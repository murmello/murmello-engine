import { type ChildProcessWithoutNullStreams, spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { createInterface } from 'node:readline';
import { answerInChat, type QuestionAnswers } from '@murmello/contract';
import type {
  ConversationDriver,
  DriverConfig,
  DriverEvents,
  Forked,
  PromptResult,
  Rewound,
  SessionConfigOption,
  StartOptions,
} from '../../driver.js';
import { sanitizeModels } from '../../models.js';
import type {
  Approval,
  BackgroundTask,
  Command,
  ConversationEntry,
  McpAct,
  ModelsReport,
  PanelName,
  PanelSection,
  Question,
  SubagentEntry,
  ToolStatus,
  TurnUsage,
} from '../../protocol.js';
import { questionApproval, questionsAnswered } from '../../questions.js';
import { actionMatch, commandOf, toolFields, toolPaths, toolSummary } from '../../summary.js';
import { addUsage, contextParts, contextUsage, turnUsage } from '../../usage.js';
import { listedCommands } from './commands.js';
import { panelSections } from './panels.js';
import {
  exitCodeOf,
  inputPaths,
  publishedBy,
  resultPaths,
  resultText,
  startsSubagent,
  toolContent,
  toolKind,
  toolTitle,
} from './tools.js';
import type { FromClaude, SdkMessage, SdkModel, SdkStoredMessage, ToClaude } from './wire.js';

/**
 * Claude Code's conversation through its own Agent SDK, with no protocol in between: a child runs the SDK's `query()` as
 * the person (claude-child.ts) and passes the SDK's own messages through (claude-wire.ts); this driver
 * turns them into the conversation the apps read. Claude Code's queue is
 * the conversation's: a message written mid-turn is read between two tool rounds, as in its terminal (`steer`). Its
 * subagents (the Task tool) are followed by the tool call that started them and their messages' `parent_tool_use_id`.
 */

type Block = { type: string; [key: string]: unknown };
type ToolCall = {
  kind: string;
  title: string;
  status: string;
  rawInput: Record<string, unknown>;
  content: unknown[];
  locations: { path: string }[];
  rawOutput?: unknown;
};
type ToolSeen = {
  status: ToolStatus | undefined;
  summary: string;
  logged: string | undefined;
  latest: string | undefined;
  at: number;
  timer: NodeJS.Timeout | null;
  /** When it began to run, as this driver saw it live: its call, or the person's yes to it. */
  began?: number;
};
/** A message handed to Claude Code's queue mid-turn (`steer`): its own prompt, answered where it is taken up. */
type Handed = {
  uuid: string;
  text: string;
  answer: Promise<{ stopReason: string }>;
  taken: (how: 'injected' | 'idle' | 'withdrawn') => void;
  said: boolean;
  /** Taken back before the turn read it (`withdraw`). */
  withdrawn?: boolean;
};
type Pending = { resolve: (reason: string) => void; reject: (error: unknown) => void };
/** A task Claude Code runs (a shell command, a subagent), as its task messages say it; listed once in the background. */
type TaskSeen = Omit<BackgroundTask, 'output'> & { background: boolean; summary?: string };

const text = (value: unknown) => (typeof value === 'string' ? value : '');
const record = (value: unknown): Record<string, unknown> =>
  value && typeof value === 'object' ? (value as Record<string, unknown>) : {};
/** The model Claude Code names on a reply no model wrote: a command's answer, or its own words about an error. */
const synthetic = '<synthetic>';
/** A count of tokens in thousands, as a compaction is said: 31k. */
const thousands = (value: number) => (value < 1000 ? `${Math.round(value)}` : `${Math.round(value / 1000)}k`);
/** Claude Code's word for a kind of task, as the app's list names it. */
const taskKind = (type: unknown) =>
  type === 'local_bash'
    ? 'shell'
    : type === 'local_agent'
      ? 'agent'
      : text(type)
          .replace(/^local_/, '')
          .slice(0, 40) || 'task';
/** A task's state as Claude Code says it (`task_updated`, `task_notification`), as the app's list says it. */
const taskStatus = (status: unknown): BackgroundTask['status'] | null =>
  status === 'completed'
    ? 'done'
    : status === 'failed'
      ? 'failed'
      : status === 'killed' || status === 'stopped'
        ? 'stopped'
        : status === 'running' || status === 'pending'
          ? 'running'
          : null;
/** A time Claude Code said (an ISO string, or milliseconds), as an ISO string; none when it isn't one. */
const isoOf = (value: unknown) => {
  const at = typeof value === 'string' || typeof value === 'number' ? new Date(value) : null;
  return at && !Number.isNaN(at.getTime()) ? at.toISOString() : undefined;
};
/** A command as stored in a session (`<command-name>/usage</command-name>` …): as it was typed, `/usage args`. */
function storedCommand(words: string): string | null {
  const name = /<command-name>\/?([^<]+)<\/command-name>/.exec(words)?.[1]?.trim();
  if (!name) return null;
  const args = /<command-args>([\s\S]*?)<\/command-args>/.exec(words)?.[1]?.trim();
  return `/${name}${args ? ` ${args}` : ''}`;
}
const storedOutput = (words: string) =>
  /<local-command-stdout>([\s\S]*?)<\/local-command-stdout>/.exec(words)?.[1]?.trim();
const statusOf = (status: string): ToolStatus =>
  status === 'completed' ? 'done' : status === 'failed' ? 'failed' : status === 'pending' ? 'pending' : 'running';
/**
 * The engine's mode ids (`GET /v1/runtimes`, which names and describes them) as Claude Code names its permission modes:
 * only the translation lives here, so the list is said once.
 */
const claudeModes: Record<string, 'auto' | 'default' | 'acceptEdits' | 'plan' | 'bypassPermissions'> = {
  auto: 'auto',
  manual: 'default',
  'accept-edits': 'acceptEdits',
  plan: 'plan',
  bypass: 'bypassPermissions',
};
const modeId = (claude: string) => Object.keys(claudeModes).find((id) => claudeModes[id] === claude) ?? claude;
const effortNames: Record<string, string> = {
  low: 'Low',
  medium: 'Medium',
  high: 'High',
  xhigh: 'Extra high',
  max: 'Max',
};
const resumeRefused: ConversationEntry = {
  kind: 'notice',
  code: 'resume_refused',
  text: 'The earlier conversation couldn’t be reopened here, so a new one started. The earlier one is in the agent’s history in the terminal.',
};
/** A step a subagent says, at most this long. */
const stepLimit = 80;
const firstLine = (value: string, limit: number) => {
  const line =
    value
      .split('\n')
      .map((each) => each.trim())
      .find(Boolean) ?? '';
  return line.length > limit ? `${line.slice(0, limit - 1)}…` : line;
};
/** The note Claude Code leaves as a subagent's tool text when it hands the report back as a message of its own. */
const handbackNote = /^This agent['’]s report was delivered to you as a message\b/;
/**
 * What a finished subagent answered, for its row: the first line of its answer. Handed back as a message of its own
 * (`handback` in the tool's structured result), the answer is that result's `handbackReport.text`, and the tool's text is
 * only a note saying where it went: read back from the session, which keeps the text alone, that note is no answer.
 */
function subagentAnswer(output: string, raw: unknown): string {
  const report =
    raw && typeof raw === 'object'
      ? (raw as { handbackReport?: { text?: unknown } | null }).handbackReport?.text
      : undefined;
  if (typeof report === 'string') return firstLine(report, 200);
  const line = firstLine(output, 200);
  return handbackNote.test(line) ? '' : line;
}
/** The runtime is gone: what a turn waiting, a request or a session opening is answered with. */
const unavailable = 'agent_unavailable';
class Unavailable extends Error {
  constructor() {
    super(unavailable);
  }
}

export class ClaudeDriver implements ConversationDriver {
  private child: ChildProcessWithoutNullStreams | null = null;
  private current: string | null = null;
  private stderr = '';
  private rid = 0;
  private readonly requests = new Map<number, (answer: Extract<FromClaude, { type: 'done' }>) => void>();
  private opening: ((answer: Extract<FromClaude, { type: 'opened' | 'failed' }>) => void) | null = null;
  private advertised: Command[] = [];
  private offered: ModelsReport | null = null;
  private modelNow: string | null = null;
  private effortNow: string | null = null;
  private effortList: { id: string; name: string }[] = [];
  private modeNow = 'default';
  private fastNow = false;
  private buffered = { message: '', thought: '' };
  private streamed = { text: false, thinking: false };
  private lastUsage = 0;
  /** What the turn open now has spent, over each result Claude Code said for it. */
  private spent: TurnUsage | null = null;
  /**
   * The session's running cost as its last result said it (Claude Code says the total so far, not each turn's): known
   * from a new session's start, not from a reopened one's, whose first total carries turns this driver never saw.
   */
  private costSoFar: number | null = null;
  /** Its tokens are billed one by one: only then is a turn's cost said (on a subscription it isn't charged). */
  private billed = false;
  /** The model of the last reply in the conversation's own loop (a subagent's aren't), for the turn's usage. */
  private replyModel: string | null = null;
  /** Its tasks by their ids, in the order made, and the subjects of those asked for and not yet made. */
  private readonly planTasks = new Map<string, { text: string; status: 'pending' | 'in_progress' | 'completed' }>();
  private readonly creating = new Map<string, string>();
  private readonly tools = new Map<string, ToolCall & { name: string }>();
  private readonly details = new Map<string, ToolSeen>();
  private readonly detailEvery: number;
  private readonly now: () => number;
  /** Every tool call waiting on the person (several at once), by approval id. */
  private readonly asked = new Map<string, (option: string | null) => void>();
  /** The person's messages by the uuid each was sent with, until each is answered, and which is the turn's now. */
  private readonly pending = new Map<string, Pending>();
  private waiting: string[] = [];
  private turnOf: string | null = null;
  private readonly stopped = new Set<string>();
  private open = false;
  private cancelled = false;
  private handed: Handed[] = [];
  /** The uuid of the assistant message whose words are buffered now: the mark of the `message` entry they become. */
  private replyMark: string | null = null;
  /** Messages being taken back from Claude Code's queue (`withdraw`), by uuid, until it answers. */
  private readonly withdrawing = new Set<string>();
  /** The turn asked to make way (`sendNow`), and the message it makes way for, until that turn ends. */
  private yielding: string | null = null;
  private sendingNow: string | null = null;
  /** The subagents the turn has started, by the tool call that started each. */
  private readonly subagents = new Map<string, SubagentEntry>();
  /** The subagents running in the background, by the tool call that started each: the turn ends without waiting on
   *  them, and they run on, between turns too, until Claude Code says they settled (`task_notification`). */
  private readonly behind = new Set<string>();
  /** The tool call that started each of Claude Code's tasks, by the task's id, until the task settles. */
  private readonly taskCalls = new Map<string, string>();
  /** The command the running turn was typed as (`/usage`), whose answer no model writes: said as a `command` entry. */
  private commandTurn: string | null = null;
  /** The session was cleared (`/clear`): the one Claude Code goes on in is named by the next message that says one. */
  private renewing = false;
  /** The tasks Claude Code runs, by id, in the order they started, as its task messages say them (at most 100). */
  private readonly background = new Map<string, TaskSeen>();
  /** Where the conversation's entries go: the host, or a history being read back (`start`'s `history`). */
  private sink: Pick<DriverEvents, 'event' | 'delta'>;

  constructor(
    private readonly config: DriverConfig,
    private readonly on: DriverEvents,
    options: { detailEvery?: number; now?: () => number } = {},
  ) {
    this.sink = on;
    this.detailEvery = options.detailEvery ?? 2000;
    this.now = options.now ?? Date.now;
  }

  get sessionId() {
    return this.current;
  }
  get running() {
    return this.child !== null;
  }
  get pid() {
    return this.child?.pid ?? null;
  }
  get inProgress() {
    return { ...this.buffered };
  }
  /** Claude Code's queue takes a message mid-turn. */
  get steers() {
    return true;
  }
  async models() {
    return this.current ? this.offered : null;
  }
  /** What fills the session's context, as Claude Code's `/context` counts it; said through `on.context`. `summary` is
   *  quick (from the last reply's usage and estimates); `full` counts each part. A session that isn't open, or a Claude
   *  Code too old to say, says nothing. */
  async contextParts(detail: 'summary' | 'full' = 'full'): Promise<void> {
    const answer = await this.request((rid) => ({ op: 'context', rid, detail })).catch(() => null);
    const said = answer?.context;
    if (!said || answer?.error) return;
    const parts = contextParts({
      used: said.totalTokens,
      size: said.rawMaxTokens,
      parts: said.categories,
      files: said.memoryFiles,
      // An array where Claude Code lists them; else an object whose `skillFrontmatter` does.
      skills: Array.isArray(said.skills) ? said.skills : (record(said.skills).skillFrontmatter ?? []),
      tools: said.mcpTools?.filter((tool) => tool.isLoaded !== false),
    });
    if (parts) this.on.context?.(parts);
  }
  /** The session's MCP servers, as Claude Code's `/mcp` lists them; said through `on.mcp`. A session that isn't open,
   *  or a Claude Code too old to say, says nothing. */
  async mcpServers(): Promise<void> {
    const answer = await this.request((rid) => ({ op: 'mcp', rid })).catch(() => null);
    if (!answer?.mcp || answer.error) return;
    this.on.mcp?.(
      answer.mcp.flatMap((server) =>
        server.name
          ? [
              {
                name: server.name,
                status: server.status ?? 'pending',
                ...(Array.isArray(server.tools) ? { tools: server.tools.length } : {}),
                ...(server.serverInfo?.version ? { version: server.serverInfo.version } : {}),
                ...(server.error ? { error: server.error.slice(0, 500) } : {}),
                ...mcpWays(server),
              },
            ]
          : [],
      ),
    );
  }

  /** One MCP server reconnected, enabled or disabled; rejects in Claude Code's words when it can't be. */
  async mcpAct(server: string, act: McpAct): Promise<void> {
    const answer = await this.request((rid) => ({ op: 'mcp-act', rid, server, act }));
    if (answer.error) throw new Error(answer.error);
  }

  /** What one of Claude Code's dialogs shows, in sections of plain lines (`panels.ts`). */
  async panel(name: PanelName): Promise<PanelSection[]> {
    const answer = await this.request((rid) => ({ op: 'panel', rid, name }));
    if (answer.error) throw new Error(answer.error);
    return panelSections(name, answer.panel, this.billed);
  }

  /** A side question (`/btw`): Claude Code answers it from the session it holds, which it leaves as it was. */
  async aside(question: string): Promise<string | null> {
    const answer = await this.request((rid) => ({ op: 'aside', rid, text: question }));
    if (answer.error) throw new Error(answer.error);
    return answer.aside ?? null;
  }

  /**
   * The tasks run in the background of the session, the newest first, as Claude Code's task messages said them (it
   * lists none on request): a shell task with the end of its output, a subagent with the summary it ended with.
   */
  async tasks(): Promise<BackgroundTask[]> {
    const listed = [...this.background.values()].filter((task) => task.background).reverse();
    const shells = listed.filter((task) => task.kind === 'shell').map((task) => task.id);
    const outputs = shells.length
      ? ((await this.request((rid) => ({ op: 'task-output', rid, ids: shells })).catch(() => null))?.outputs ?? {})
      : {};
    return listed.map(({ background: _background, summary, ...task }) => {
      const output = outputs[task.id] ?? summary;
      return { ...task, ...(output ? { output: output.slice(-4000) } : {}) };
    });
  }

  /** Stops a background task; the list is said again as Claude Code says it stopped. */
  async stopTask(id: string): Promise<void> {
    // Claude Code takes an id it doesn't know without a word: one this session never ran is refused here.
    if (!this.background.get(id)?.background) throw new Error('No such task.');
    const answer = await this.request((rid) => ({ op: 'task-stop', rid, id }));
    if (answer.error) throw new Error(answer.error);
  }

  /** The background tasks said to the host, as they are now. */
  private sayTasks() {
    if (this.sink !== this.on || !this.on.tasks) return;
    void this.tasks()
      .then((tasks) => this.on.tasks?.(tasks))
      .catch(() => {});
  }

  /** What a task message says of a task: started, changed, ended, or the set running in the background now. */
  private taskListed(message: SdkMessage) {
    const id = text(message.task_id);
    const now = new Date(this.now()).toISOString();
    if (message.subtype === 'task_started' && id) {
      if (message.skip_transcript === true || message.ambient === true) return;
      // The set running in the background may have named it first: it keeps the time it was first seen.
      const known = this.background.get(id);
      this.background.set(id, {
        id: id.slice(0, 200),
        kind: taskKind(message.task_type),
        title: (text(message.description) || text(message.prompt) || known?.title || 'A task').slice(0, 300),
        status: 'running',
        startedAt: known?.startedAt ?? isoOf(message.written_at) ?? now,
        background: message.is_backgrounded === true || known?.background === true,
      });
      for (const old of [...this.background.keys()].slice(0, Math.max(0, this.background.size - 100)))
        this.background.delete(old);
      if (message.is_backgrounded === true) this.sayTasks();
      return;
    }
    if (message.subtype === 'task_updated' || message.subtype === 'task_notification') {
      const task = this.background.get(id);
      if (!task) return;
      const patch = message.subtype === 'task_updated' ? record(message.patch) : message;
      const status = taskStatus(patch.status);
      const was = JSON.stringify(task);
      if (patch.is_backgrounded === true) task.background = true;
      if (status) task.status = status;
      if (status && status !== 'running') task.endedAt = isoOf(patch.end_time) ?? task.endedAt ?? now;
      if (message.subtype === 'task_notification' && text(message.summary)) task.summary = text(message.summary);
      if (task.background && JSON.stringify(task) !== was) this.sayTasks();
      return;
    }
    if (message.subtype === 'background_tasks_changed' && Array.isArray(message.tasks)) {
      let changed = false;
      for (const each of message.tasks as Record<string, unknown>[]) {
        const listed = text(each?.task_id);
        if (!listed || each.ambient === true) continue;
        const task = this.background.get(listed);
        if (task && !task.background) {
          task.background = true;
          changed = true;
        } else if (!task) {
          this.background.set(listed, {
            id: listed.slice(0, 200),
            kind: taskKind(each.task_type),
            title: (text(each.description) || 'A task').slice(0, 300),
            status: 'running',
            startedAt: now,
            background: true,
          });
          changed = true;
        }
      }
      if (changed) this.sayTasks();
    }
  }

  efforts() {
    return this.effortList;
  }
  effort() {
    return this.effortNow;
  }
  /** The last of the runtime's error output, for a notice when it fails to start. */
  get lastError() {
    return this.stderr;
  }

  private launch() {
    // A new process runs none of the last one's tasks.
    this.background.clear();
    const [command, ...args] = this.config.argv;
    const child = spawn(command!, args, {
      cwd: this.config.spawnCwd ?? this.config.cwd,
      env: this.config.environment,
      stdio: ['pipe', 'pipe', 'pipe'],
    });
    this.child = child;
    child.stderr.setEncoding('utf8');
    child.stderr.on('data', (chunk: string) => {
      this.stderr = (this.stderr + chunk).slice(-4096);
      this.on.output?.(chunk);
    });
    child.stdin.on('error', () => {
      /* the child went away; `exit` says so */
    });
    createInterface({ input: child.stdout }).on('line', (line) => {
      let message: FromClaude;
      try {
        message = JSON.parse(line) as FromClaude;
      } catch {
        return;
      }
      this.receive(message);
    });
    child.on('exit', (code, signal) => {
      if (this.child !== child) return;
      this.child = null;
      this.stopBehind();
      this.gone();
      this.on.exited(code, signal);
    });
  }

  private write(request: ToClaude) {
    if (!this.child) throw new Unavailable();
    this.child.stdin.write(`${JSON.stringify(request)}\n`);
  }

  private request(make: (rid: number) => ToClaude): Promise<Extract<FromClaude, { type: 'done' }>> {
    const rid = ++this.rid;
    return new Promise((resolve, reject) => {
      this.requests.set(rid, resolve);
      try {
        this.write(make(rid));
      } catch (error) {
        this.requests.delete(rid);
        reject(error);
      }
    });
  }

  private openSession(
    session: string,
    resume: boolean,
    at?: string,
  ): Promise<Extract<FromClaude, { type: 'opened' | 'failed' }>> {
    return new Promise((resolve, reject) => {
      this.opening = resolve;
      try {
        this.write({ op: 'open', session, cwd: this.config.cwd, resume, ...(at ? { at } : {}) });
      } catch (error) {
        this.opening = null;
        reject(error);
      }
    });
  }

  async start(saved: string | null, options: StartOptions = {}) {
    this.launch();
    let resumed = false,
      history: ConversationEntry[] | undefined;
    let answer = saved ? await this.openSession(saved, true, options.at) : null;
    if (answer?.type === 'opened') {
      this.current = saved;
      this.costSoFar = null;
      resumed = true;
      if (options.replay || options.history) {
        const entries = this.readBack(
          (await this.request((rid) => ({ op: 'history', rid }))).messages ?? [],
          options.replay === true,
        );
        if (options.replay) for (const entry of entries) this.on.event(entry);
        else history = entries;
      }
    } else {
      if (saved) this.on.event(resumeRefused);
      const session = randomUUID();
      answer = await this.openSession(session, false);
      if (answer.type !== 'opened') throw new Error(answer.error);
      this.current = session;
      this.costSoFar = 0;
    }
    await this.applyOpened(answer);
    return { sessionId: this.current!, resumed, ...(history ? { history } : {}) };
  }

  /** The session is open: its commands, models and effort known, and the profile's choices applied (`setup`). */
  private async applyOpened(opened: Extract<FromClaude, { type: 'opened' }>, setup = true) {
    this.modelNow = opened.model;
    this.billed = opened.billed;
    this.advertised = listedCommands(opened.commands);
    this.on.commands(this.advertised);
    const offered = this.options(opened.models, opened.effort);
    if (setup && 'setup' in this.config) {
      const { calls, warnings } = this.config.setup.choices(offered);
      for (const call of calls) await this.choose(call.configId, call.value);
      for (const words of warnings) this.on.event({ kind: 'notice', code: 'setting_left_out', text: words });
    }
    // Best effort: what it offers is for the model picker, never a reason a session doesn't start.
    try {
      const report = opened.models.length
        ? sanitizeModels({
            models: opened.models.map((model: SdkModel) => ({
              id: model.value,
              name: model.displayName,
              description: model.description,
              ...(model.supportedEffortLevels?.length ? { efforts: model.supportedEffortLevels } : {}),
            })),
            current: this.modelNow ?? opened.models[0]!.value,
          })
        : null;
      this.offered = report;
      if (report) this.on.models?.(report);
    } catch {
      /* the picker keeps what it had */
    }
  }

  /** The model, effort and mode the session offers, as the profile's choices are made among them (`setup.choices`). */
  private options(models: SdkModel[], effort: string | null): SessionConfigOption[] {
    const options: SessionConfigOption[] = [];
    const model = models.find((each) => each.value === this.modelNow)?.value ?? models[0]?.value;
    if (model)
      options.push({
        id: 'model',
        name: 'Model',
        category: 'model',
        type: 'select',
        currentValue: model,
        options: models.map((each) => ({ value: each.value, name: each.displayName, description: each.description })),
      });
    // Every level a model of its offers; a level the model in use doesn't take is Claude Code's to clamp.
    const levels = Object.keys(effortNames).filter((level) =>
      models.some((each) => each.supportedEffortLevels?.includes(level)),
    );
    this.effortList = levels.map((level) => ({ id: level, name: effortNames[level] ?? level }));
    this.effortNow =
      effort && levels.includes(effort) ? effort : levels.includes('medium') ? 'medium' : (levels[0] ?? null);
    if (this.effortNow)
      options.push({
        id: 'effort',
        name: 'Reasoning',
        category: 'thought_level',
        type: 'select',
        currentValue: this.effortNow,
        options: this.effortList.map((each) => ({ value: each.id, name: each.name })),
      });
    options.push({
      id: 'mode',
      name: 'Mode',
      category: 'mode',
      type: 'select',
      currentValue: modeId(this.modeNow),
      options: Object.keys(claudeModes).map((id) => ({ value: id, name: id })),
    });
    return options;
  }

  private async choose(configId: string, value: string) {
    const what =
      configId === 'model'
        ? 'model'
        : configId === 'effort'
          ? 'effort'
          : configId === 'mode'
            ? 'mode'
            : configId === 'fast'
              ? 'fast'
              : null;
    if (!what) return;
    const said = what === 'mode' ? (claudeModes[value] ?? value) : value;
    const done = await this.request((rid) => ({ op: 'set', rid, what, value: said }));
    if (done.error) throw new Error(done.error);
    if (what === 'model') this.modelNow = value;
    else if (what === 'effort') this.effortNow = value;
    else if (what === 'fast') this.fastNow = value === 'on';
    else this.modeNow = claudeModes[value] ?? value;
  }

  async setModel(choice: { model?: string; effort?: string; fast?: boolean }) {
    if (!this.current) throw new Error('model_invalid');
    if (choice.effort && this.effortList.length && !this.effortList.some((each) => each.id === choice.effort))
      throw new Error('model_invalid');
    if (choice.model) await this.choose('model', choice.model);
    if (choice.effort) await this.choose('effort', choice.effort);
    if (choice.fast !== undefined) await this.choose('fast', choice.fast ? 'on' : 'off');
  }

  /** Whether it answers in fast mode: off until chosen (Claude Code's own setting is the flag's while this runs). */
  fast() {
    return this.fastNow;
  }

  /** A mode by the engine's id, said to Claude Code in its own name (`manual` is its `default`). */
  async setMode(mode: string) {
    if (!this.current) throw new Error('mode_invalid');
    await this.choose('mode', mode);
  }

  private receive(message: FromClaude) {
    switch (message.type) {
      case 'opened':
      case 'failed': {
        const opening = this.opening;
        this.opening = null;
        opening?.(message);
        return;
      }
      case 'done': {
        const answer = this.requests.get(message.rid);
        this.requests.delete(message.rid);
        answer?.(message);
        return;
      }
      case 'ask':
        this.ask(message);
        return;
      case 'ended':
        // Claude Code exited, and its session with it: the child goes too, so a turn waiting ends as when the runtime's
        // process exits, and the host starts it again as it does then. While a session opens, its answer says how it went.
        if (this.opening) return;
        if (message.error) this.stderr = `${this.stderr}${message.error}\n`.slice(-4096);
        this.child?.kill('SIGTERM');
        return;
      case 'message':
        this.handle(message.message);
        return;
    }
  }

  private flush() {
    if (this.buffered.thought) this.sink.event({ kind: 'thought', text: this.buffered.thought });
    if (this.buffered.message)
      this.sink.event({
        kind: 'message',
        text: this.buffered.message,
        ...(this.replyMark ? { mark: this.replyMark } : {}),
      });
    this.buffered = { message: '', thought: '' };
    this.replyMark = null;
  }

  private said(kind: 'message' | 'thought', words: string) {
    if (!words) return;
    this.buffered[kind] += words;
    this.sink.delta(kind, words);
  }

  private handle(message: SdkMessage) {
    const parent =
      typeof message.parent_tool_use_id === 'string' && message.parent_tool_use_id ? message.parent_tool_use_id : null;
    if (parent) {
      this.subagentSaid(parent, message);
      return;
    }
    if (
      message.type === 'command_lifecycle' &&
      typeof message.command_uuid === 'string' &&
      this.pending.has(message.command_uuid)
    ) {
      const uuid = message.command_uuid;
      if (message.state === 'started') {
        this.waiting = this.waiting.filter((each) => each !== uuid);
        // A message handed over mid-turn is read here: its line goes in now, after what came before it and before the
        // reply that answers it, which follows in the same lines.
        const handed = this.handed.find((each) => each.uuid === uuid && !each.said);
        if (handed) this.take(handed);
        // Taken up while another runs: that one is answered here, and the turn goes on under this one.
        if (this.turnOf && this.turnOf !== uuid)
          this.settle(this.turnOf, this.stopped.has(this.turnOf) ? 'cancelled' : 'end_turn');
        this.turnOf = uuid;
      } else if (message.state === 'cancelled') {
        if (this.turnOf === uuid) this.turnOf = null;
        // Taken back as asked: it was never read, and nothing waits on it.
        const handed = this.withdrawing.has(uuid) ? this.handed.find((each) => each.uuid === uuid) : undefined;
        if (handed) this.dropHanded(handed);
        else this.settle(uuid, 'cancelled');
      }
      return;
    }
    if (message.type === 'system' && message.subtype === 'init') {
      if (typeof message.model === 'string') this.modelNow ??= message.model;
      if (typeof message.permissionMode === 'string') this.modeNow = message.permissionMode;
      this.renewed(message);
      return;
    }
    if (message.type === 'conversation_reset') {
      this.reset();
      return;
    }
    if (message.type === 'system' && message.subtype === 'compact_boundary') {
      // What it summed up is said as a notice; the summary itself (the user message that follows) is the runtime's own.
      this.flush();
      const said = record(message.compact_metadata);
      const before = said.pre_tokens,
        after = said.post_tokens;
      const known = (value: unknown): value is number =>
        typeof value === 'number' && Number.isFinite(value) && value >= 0;
      this.sink.event({
        kind: 'notice',
        code: 'compacted',
        text:
          known(before) && known(after)
            ? `Compacted the conversation: ${thousands(before)} → ${thousands(after)} tokens`
            : 'Compacted the conversation',
      });
      return;
    }
    if (message.type === 'system' && message.subtype === 'commands_changed') {
      // The whole list again, after skills or plugins were reloaded or found as the session works.
      if (Array.isArray(message.commands) && this.sink === this.on) {
        this.advertised = listedCommands(message.commands);
        this.on.commands(this.advertised);
      }
      return;
    }
    if (
      message.type === 'system' &&
      (message.subtype?.startsWith('task_') || message.subtype === 'background_tasks_changed')
    ) {
      // Heard twice over: for the list of what runs in the background, and for the subagents among them, whose rows
      // in the conversation settle when Claude Code says so.
      this.taskListed(message);
      if (message.subtype?.startsWith('task_')) this.taskSaid(message);
      return;
    }
    if (message.type === 'stream_event') {
      const event = message.event as {
        type?: string;
        delta?: { type?: string; text?: string; thinking?: string };
        message?: { usage?: Record<string, number> };
      };
      if (event.type === 'message_start') {
        const usage = event.message?.usage ?? {};
        this.lastUsage =
          (usage.input_tokens ?? 0) + (usage.cache_read_input_tokens ?? 0) + (usage.cache_creation_input_tokens ?? 0);
      }
      if (event.type === 'content_block_delta' && event.delta?.type === 'text_delta' && event.delta.text) {
        this.streamed.text = true;
        this.said('message', event.delta.text);
      }
      if (event.type === 'content_block_delta' && event.delta?.type === 'thinking_delta' && event.delta.thinking) {
        this.streamed.thinking = true;
        this.said('thought', event.delta.thinking);
      }
      return;
    }
    if (message.type === 'assistant') {
      const model = (message.message as { model?: unknown })?.model;
      const blocks = ((message.message as { content?: unknown })?.content ?? []) as Block[];
      // A command's own answer (`/usage`): no model wrote it, and it is said whole as what the command said.
      if (model === synthetic && this.commandTurn) {
        this.flush();
        const words = blocks
          .filter((block) => block.type === 'text')
          .map((block) => text(block.text))
          .join('');
        if (words) this.sink.event({ kind: 'command', name: this.commandTurn, text: words });
        this.streamed = { text: false, thinking: false };
        return;
      }
      if (typeof model === 'string') this.replyModel = model;
      // The words streamed before it are this message's: the reply they become is marked with its uuid, the last one
      // when a reply spans several.
      if (typeof message.uuid === 'string' && blocks.some((block) => block.type === 'text'))
        this.replyMark = message.uuid;
      for (const block of blocks) {
        // Words the stream already said aren't said twice; a reply that came whole (no stream) is said here.
        if (block.type === 'text' && !this.streamed.text) this.said('message', text(block.text));
        if (block.type === 'thinking' && !this.streamed.thinking) this.said('thought', text(block.thinking));
        if (block.type === 'tool_use') this.toolUse(block);
      }
      this.streamed = { text: false, thinking: false };
      return;
    }
    if (message.type === 'user' && !message.isReplay) {
      const blocks = (message.message as { content?: unknown })?.content;
      if (Array.isArray(blocks))
        for (const block of blocks as Block[])
          if (block.type === 'tool_result') this.toolResult(block, message.tool_use_result);
      return;
    }
    if (message.type === 'result') {
      this.renewed(message);
      this.ended(message);
    }
  }

  /**
   * The conversation was cleared (`/clear`): what Claude Code knew of it is gone, and it goes on in a session of its
   * own making, named by the next message that says one (`renewed`). The conversation says so, and starts its cost again.
   */
  private reset() {
    this.flush();
    this.flushDetails();
    this.forgetTools();
    this.subagents.clear();
    this.planTasks.clear();
    this.creating.clear();
    this.costSoFar = 0;
    if (this.sink === this.on) this.renewing = true;
    this.sink.event({ kind: 'cleared' });
  }

  /** The session Claude Code went on in after a clear: the one the host keeps, and reopens on its next start. */
  private renewed(message: SdkMessage) {
    if (!this.renewing || typeof message.session_id !== 'string' || !message.session_id) return;
    this.renewing = false;
    this.current = message.session_id;
  }

  /** The task list as its plan, whole. */
  private sayPlan() {
    this.sink.event({ kind: 'plan', entries: [...this.planTasks.values()].map((task) => ({ ...task })) });
  }

  private toolUse(block: Block) {
    this.flush();
    const id = text(block.id),
      name = text(block.name),
      input = (block.input && typeof block.input === 'object' ? block.input : {}) as Record<string, unknown>;
    // Its task list, kept here as its calls make and change it, and said whole as its plan each time.
    if (name === 'TaskCreate' && typeof input.subject === 'string') this.creating.set(id, input.subject);
    if (name === 'TaskUpdate' && typeof input.taskId === 'string') {
      const task = this.planTasks.get(input.taskId);
      if (task) {
        if (input.status === 'deleted') this.planTasks.delete(input.taskId);
        else {
          if (input.status === 'pending' || input.status === 'in_progress' || input.status === 'completed')
            task.status = input.status;
          if (typeof input.subject === 'string' && input.subject) task.text = input.subject;
        }
        this.sayPlan();
      }
    }
    if (name === 'TodoWrite' && Array.isArray(input.todos)) {
      this.sink.event({
        kind: 'plan',
        entries: (input.todos as Record<string, unknown>[]).map((todo) => ({
          text: text(todo.content),
          status: todo.status === 'completed' ? 'completed' : todo.status === 'in_progress' ? 'in_progress' : 'pending',
        })),
      });
    }
    const { content, locations } = toolContent(name, input);
    const call = {
      name,
      kind: toolKind(name),
      title: toolTitle(name, input),
      status: 'pending',
      rawInput: input,
      content,
      locations,
    };
    this.tools.set(id, call);
    const words = toolSummary(call);
    this.forgetTool(id);
    this.details.set(id, {
      status: 'pending',
      summary: words.summary,
      logged: words.detail,
      latest: words.detail,
      at: this.now(),
      timer: null,
      // A history read back has no times of its own: what it ran for is unknown.
      ...(this.sink === this.on ? { began: this.now() } : {}),
    });
    this.sink.event({
      kind: 'tool',
      id,
      tool: call.kind,
      title: call.title,
      status: 'pending',
      summary: words.summary,
      ...(words.detail ? { detail: words.detail } : {}),
      ...toolFields({
        name,
        paths: inputPaths(name, input),
        command: call.kind === 'execute' ? commandOf(input) : undefined,
        input,
      }),
    });
    if (startsSubagent(name)) {
      this.subagent({
        kind: 'subagent',
        id,
        tool: id,
        task: firstLine(text(input.description) || text(input.prompt) || 'A subagent', 200),
        ...(text(input.subagent_type) ? { type: text(input.subagent_type) } : {}),
        state: 'running',
        startedAt: new Date(this.now()).toISOString(),
      });
      if (input.run_in_background === true) this.behind.add(id);
    }
  }

  private toolResult(block: Block, raw: unknown) {
    const id = text(block.tool_use_id);
    const known = this.tools.get(id);
    const output = resultText(block.content);
    const failed = block.is_error === true;
    // An edit keeps its diff as what it shows; any other tool shows what it printed.
    const keepDiff =
      known && (known.name === 'Edit' || known.name === 'Write' || known.name === 'MultiEdit') && !failed;
    const call = {
      ...(known ?? { name: '', kind: 'other', title: 'Used a tool', rawInput: {}, content: [], locations: [] }),
      status: failed ? 'failed' : 'completed',
      ...(keepDiff ? {} : { content: output ? [{ type: 'content', content: { type: 'text', text: output } }] : [] }),
      ...(raw !== undefined ? { rawOutput: raw } : {}),
    };
    this.tools.set(id, call);
    const began = this.details.get(id)?.began;
    const paths = toolPaths(resultPaths(call.name, raw));
    const exitCode = exitCodeOf(call.name, output, failed);
    const published = failed ? undefined : publishedBy(call.name, output);
    this.toolChanged(id, statusOf(call.status), call, {
      ...(paths ? { paths } : {}),
      ...(exitCode !== undefined ? { exitCode } : {}),
      ...(published ? { published } : {}),
      ...(began !== undefined ? { durationMs: Math.max(0, this.now() - began) } : {}),
    });
    const subject = this.creating.get(id);
    if (subject !== undefined) {
      this.creating.delete(id);
      // Its id as Claude Code gave it; numbered in order, as Claude Code numbers them, where the result doesn't say.
      const made = (raw as { task?: { id?: unknown } } | undefined)?.task?.id;
      if (!failed) {
        this.planTasks.set(typeof made === 'string' ? made : String(this.planTasks.size + 1), {
          text: subject,
          status: 'pending',
        });
        this.sayPlan();
      }
    }
    const subagent = this.subagents.get(id);
    // One sent to the background answers its call at once, that it was launched: it runs on, and settles later.
    if (subagent && !failed && (raw as { status?: unknown } | undefined)?.status === 'async_launched')
      this.behind.add(id);
    if (subagent && subagent.state === 'running' && !this.behind.has(id)) {
      const result = failed ? firstLine(output, 200) : subagentAnswer(output, raw);
      this.subagent({
        ...subagent,
        state: failed ? 'failed' : 'done',
        endedAt: new Date(this.now()).toISOString(),
        ...(result ? { result } : {}),
      });
    }
  }

  /**
   * A tool's change, logged when its status or summary changes, and its growing output at most once every `detailEvery`.
   * `result`: what is known of it once it has its result (the files it found, its exit code, how long it ran).
   */
  private toolChanged(
    id: string,
    status: ToolStatus,
    call: ToolCall,
    result: { paths?: string[]; exitCode?: number; durationMs?: number; published?: string[] } = {},
  ) {
    const words = toolSummary(call);
    const seen = this.details.get(id) ?? {
      status: undefined,
      summary: '',
      logged: undefined,
      latest: undefined,
      at: 0,
      timer: null,
    };
    this.details.set(id, seen);
    const statusChanged = status !== seen.status;
    const ended = status === 'done' || status === 'failed';
    const summaryChanged = words.summary !== seen.summary;
    const now = this.now();
    const fresh = words.detail !== undefined && words.detail !== seen.logged;
    const logDetail = fresh && (statusChanged || ended || now - seen.at >= this.detailEvery);
    seen.latest = words.detail;
    seen.summary = words.summary;
    seen.status = status;
    if (logDetail) {
      seen.logged = words.detail;
      seen.at = now;
    }
    if (seen.timer && (logDetail || !fresh)) {
      clearTimeout(seen.timer);
      seen.timer = null;
    }
    if (fresh && !logDetail && !seen.timer) {
      seen.timer = setTimeout(() => this.logLatest(id), Math.max(0, seen.at + this.detailEvery - now));
      seen.timer.unref();
    }
    if (!statusChanged && !summaryChanged && !logDetail) return;
    this.sink.event({
      kind: 'tool.update',
      id,
      status,
      summary: words.summary,
      ...(logDetail ? { detail: words.detail } : {}),
      ...result,
    });
  }

  private logLatest(id: string) {
    const seen = this.details.get(id);
    if (!seen) return;
    if (seen.timer) {
      clearTimeout(seen.timer);
      seen.timer = null;
    }
    if (seen.latest === undefined || seen.latest === seen.logged) return;
    seen.logged = seen.latest;
    seen.at = this.now();
    this.sink.event({ kind: 'tool.update', id, detail: seen.latest });
  }

  private flushDetails() {
    for (const id of this.details.keys()) this.logLatest(id);
  }
  private forgetTool(id: string) {
    const seen = this.details.get(id);
    if (seen?.timer) clearTimeout(seen.timer);
    this.details.delete(id);
  }
  private forgetTools() {
    for (const id of [...this.details.keys()]) this.forgetTool(id);
    this.tools.clear();
  }

  /** A subagent's entry, said only when it changes. */
  private subagent(entry: SubagentEntry) {
    const before = this.subagents.get(entry.id);
    this.subagents.set(entry.id, entry);
    if (before && JSON.stringify(before) === JSON.stringify(entry)) return;
    this.sink.event(entry);
  }

  /**
   * What Claude Code says of its tasks: which run in the background (started there, or moved there mid-call), and
   * when one settles. A background subagent's row is settled here, as its call's answer only said it was launched.
   */
  private taskSaid(message: SdkMessage) {
    const task = text(message.task_id);
    const call = text(message.tool_use_id) || this.taskCalls.get(task) || '';
    if (!call) return;
    if (task) this.taskCalls.set(task, call);
    const patch = (message.patch ?? {}) as { is_backgrounded?: unknown };
    if (message.subtype === 'task_started' && message.is_backgrounded === true) this.behind.add(call);
    if (message.subtype === 'task_updated' && patch.is_backgrounded === true) this.behind.add(call);
    if (message.subtype !== 'task_notification') return;
    this.taskCalls.delete(task);
    if (!this.behind.delete(call)) return;
    const subagent = this.subagents.get(call);
    if (subagent?.state !== 'running') return;
    const summary = firstLine(text(message.summary), 200);
    this.subagent({
      ...subagent,
      state: message.status === 'completed' ? 'done' : message.status === 'failed' ? 'failed' : 'stopped',
      endedAt: new Date(this.now()).toISOString(),
      ...(summary ? { result: summary } : {}),
    });
    if (!this.open) this.subagents.delete(call);
  }

  /** The background subagents still running when Claude Code went away: they went with it. */
  private stopBehind() {
    for (const id of this.behind) {
      const subagent = this.subagents.get(id);
      if (subagent?.state === 'running')
        this.subagent({ ...subagent, state: 'stopped', endedAt: new Date(this.now()).toISOString() });
      this.subagents.delete(id);
    }
    this.behind.clear();
    this.taskCalls.clear();
  }

  /** What a subagent does: its latest tool call is its step; its words and the rest stay its own. */
  private subagentSaid(parent: string, message: SdkMessage) {
    const subagent = this.subagents.get(parent);
    if (subagent?.state !== 'running' || message.type !== 'assistant') return;
    const blocks = ((message.message as { content?: unknown })?.content ?? []) as Block[];
    const used = blocks.filter((block) => block.type === 'tool_use').at(-1);
    if (!used) return;
    const input = (used.input && typeof used.input === 'object' ? used.input : {}) as Record<string, unknown>;
    const step = firstLine(toolTitle(text(used.name), input), stepLimit);
    if (step && step !== subagent.step) this.subagent({ ...subagent, step });
  }

  private ended(message: SdkMessage) {
    this.spent = addUsage(this.spent, this.resultUsage(message));
    const window = Object.values((message.modelUsage ?? {}) as Record<string, { contextWindow?: number }>)
      .map((usage) => usage.contextWindow ?? 0)
      .reduce((a, b) => Math.max(a, b), 0);
    if (window > 0 && this.lastUsage > 0) {
      const context = contextUsage(this.lastUsage, window);
      if (context) this.on.context?.(context);
    }
    // Then as Claude Code counts it, against the window it compacts at, so the figure is the one its breakdown gives.
    void this.contextParts('summary');
    // A subagent the turn left running was cut off with it, but one in the background, which runs on.
    for (const subagent of this.subagents.values()) {
      if (subagent.state === 'running' && !this.behind.has(subagent.id))
        this.subagent({ ...subagent, state: 'stopped', endedAt: new Date(this.now()).toISOString() });
    }
    const uuid = this.turnOf ?? this.waiting[0];
    this.turnOf = null;
    const yielding = this.yielding;
    this.yielding = null;
    if (!uuid) return;
    if (this.stopped.has(uuid)) {
      this.stopped.delete(uuid);
      this.settle(uuid, 'cancelled');
      return;
    }
    // The turn made way for a waiting message (`sendNow`): it ends as Claude Code cut it, which is no failure, and the
    // turn goes on under that message.
    if (uuid === yielding) {
      this.settle(uuid, 'end_turn');
      return;
    }
    if (message.subtype === 'success')
      this.settle(
        uuid,
        message.stop_reason === 'max_tokens'
          ? 'max_tokens'
          : message.stop_reason === 'refusal'
            ? 'refusal'
            : 'end_turn',
      );
    else if (message.subtype === 'error_max_turns') this.settle(uuid, 'max_turn_requests');
    else {
      const prompt = this.pending.get(uuid);
      this.pending.delete(uuid);
      this.waiting = this.waiting.filter((each) => each !== uuid);
      prompt?.reject(
        new Error(
          Array.isArray(message.errors)
            ? (message.errors as unknown[]).map(String).join('; ')
            : String(message.subtype),
        ),
      );
    }
  }

  /**
   * What one result says was spent: the conversation's own tokens for the turn (`usage`, its subagents' left out, as
   * Claude Code counts them), the cost as what the running total grew by, and its time.
   */
  private resultUsage(message: SdkMessage): TurnUsage | null {
    const total = message.total_cost_usd;
    const known = typeof total === 'number' && Number.isFinite(total) && total >= 0;
    // A total smaller than the last one was started again (a /clear): what this turn cost of it can't be told.
    const cost = known && this.costSoFar !== null && total >= this.costSoFar ? total - this.costSoFar : undefined;
    this.costSoFar = known ? total : null;
    const usage = (message.usage && typeof message.usage === 'object' ? message.usage : {}) as Record<string, unknown>;
    const model = this.replyModel;
    this.replyModel = null;
    return turnUsage({
      inputTokens: usage.input_tokens,
      outputTokens: usage.output_tokens,
      cacheReadTokens: usage.cache_read_input_tokens,
      cacheWriteTokens: usage.cache_creation_input_tokens,
      costUsd: this.billed ? cost : undefined,
      durationMs: message.duration_ms,
      model,
    });
  }

  private settle(uuid: string, reason: string) {
    const prompt = this.pending.get(uuid);
    this.pending.delete(uuid);
    this.waiting = this.waiting.filter((each) => each !== uuid);
    prompt?.resolve(reason);
  }

  /** Every turn waiting fails: the child or Claude Code went away. */
  private fail(error: unknown) {
    for (const prompt of this.pending.values()) prompt.reject(error);
    this.pending.clear();
    this.waiting = [];
    this.turnOf = null;
  }

  private gone() {
    this.fail(new Unavailable());
    for (const answer of [...this.asked.values()]) answer(null);
    for (const answer of this.requests.values()) answer({ type: 'done', rid: 0, error: unavailable });
    this.requests.clear();
    this.opening?.({ type: 'failed', error: unavailable });
    this.opening = null;
    this.forgetTools();
  }

  /** The person's words into Claude Code's queue, answered where they are taken up or where the turn ends. */
  private send(words: string, uuid: string = randomUUID()): Promise<{ stopReason: string }> {
    return new Promise((resolve, reject) => {
      this.pending.set(uuid, { resolve: (reason) => resolve({ stopReason: reason }), reject });
      this.waiting.push(uuid);
      try {
        this.write({ op: 'prompt', uuid, text: words });
      } catch (error) {
        this.pending.delete(uuid);
        this.waiting = this.waiting.filter((each) => each !== uuid);
        reject(error);
      }
    });
  }

  /**
   * Claude Code's own question to the person (its AskUserQuestion tool): asked as questions, and answered by giving
   * the tool its input back with the answers in it, each under its question's own words, several choices in one line.
   * Left for the chat, or skipped, the tool is told so and the turn goes on. False when the tool was given a question
   * that can't be shown, and is then asked about as any tool.
   */
  private question(asked: Extract<FromClaude, { type: 'ask' }>): boolean {
    const given = Array.isArray(asked.input.questions) ? (asked.input.questions as Record<string, unknown>[]) : [];
    const questions = given.flatMap((each, index): Question[] => {
      const choices = (Array.isArray(each?.options) ? (each.options as Record<string, unknown>[]) : []).flatMap(
        (option) =>
          typeof option?.label === 'string' && option.label
            ? [
                {
                  label: option.label,
                  ...(typeof option.description === 'string' && option.description
                    ? { description: option.description }
                    : {}),
                },
              ]
            : [],
      );
      if (typeof each?.question !== 'string' || !each.question) return [];
      // Claude Code always offers "Other": the person's own words are an answer too.
      return [
        {
          id: `q${index}`,
          ...(typeof each.header === 'string' && each.header ? { header: each.header } : {}),
          text: each.question,
          choices,
          multiple: each.multiSelect === true,
          typed: true,
        },
      ];
    });
    if (!questions.length || questions.length !== given.length) return false;
    const words = new Map(questions.map((question, index) => [question.id, String(given[index]!.question)]));
    const answer = (option: string | null, answers?: QuestionAnswers) => {
      if (this.asked.get(asked.id) !== answer) return;
      this.asked.delete(asked.id);
      const said =
        option === questionsAnswered && answers
          ? {
              allow: true,
              input: {
                ...asked.input,
                answers: Object.fromEntries(
                  Object.entries(answers).map(([id, picked]) => [words.get(id) ?? id, picked.join(', ')]),
                ),
              },
            }
          : {
              allow: false,
              ...(option === null
                ? { stopped: true }
                : {
                    message:
                      option === answerInChat
                        ? 'The person will answer in their next message. Wait for it.'
                        : 'The person skipped the question. Go on without an answer.',
                  }),
            };
      try {
        this.write({ op: 'answer', id: asked.id, ...said });
      } catch {
        /* the child is gone: its turn went with it */
      }
    };
    this.asked.set(asked.id, answer);
    this.on.approval(questionApproval(asked.id, questions), answer);
    return true;
  }

  private ask(asked: Extract<FromClaude, { type: 'ask' }>) {
    this.flush();
    if (asked.name === 'AskUserQuestion' && this.question(asked)) return;
    const { content, locations } = toolContent(asked.name, asked.input);
    const call = {
      ...(this.tools.get(asked.id) ?? {}),
      kind: toolKind(asked.name),
      title: asked.title ?? toolTitle(asked.name, asked.input),
      status: 'pending',
      rawInput: asked.input,
      content,
      locations,
    };
    const { detail } = toolSummary(call);
    const approval: Approval = {
      id: asked.id,
      title: call.title,
      ...(detail ? { detail } : {}),
      match: actionMatch(call),
      options: [
        { id: 'allow', label: 'Allow', kind: 'allow_once' },
        { id: 'allow_always', label: 'Always allow', kind: 'allow_always' },
        { id: 'reject', label: 'Deny', kind: 'reject_once' },
      ],
    };
    const answer = (option: string | null) => {
      if (this.asked.get(asked.id) !== answer) return;
      this.asked.delete(asked.id);
      const allow = option === 'allow' || option === 'allow_always';
      const seen = this.details.get(asked.id);
      if (allow && seen?.began !== undefined) seen.began = this.now();
      try {
        this.write({
          op: 'answer',
          id: asked.id,
          allow,
          ...(option === 'allow_always' ? { always: true } : {}),
          ...(option === null ? { stopped: true } : {}),
        });
      } catch {
        /* the child is gone: its turn went with it */
      }
    };
    this.asked.set(asked.id, answer);
    this.on.approval(approval, answer);
  }

  async prompt(words: string, mark?: string): Promise<PromptResult> {
    if (!this.child) throw new Unavailable();
    this.cancelled = false;
    this.spent = null;
    const typed = words.trimStart();
    this.commandTurn = typed.startsWith('/') ? (typed.split(/\s/, 1)[0] ?? '').slice(0, 200) : null;
    if (/^\/clear(\s|$)/.test(words.trim()) && !this.advertised.some((command) => command.name === 'clear')) {
      // A Claude Code that doesn't list its own /clear: a new session, and the chat starts again.
      const session = randomUUID();
      const answer = await this.openSession(session, false);
      if (answer.type !== 'opened') throw new Error(answer.error);
      this.current = session;
      this.costSoFar = 0;
      this.forgetTools();
      this.stopBehind();
      this.subagents.clear();
      await this.applyOpened(answer);
      this.on.event({ kind: 'cleared' });
      return { stopReason: 'cleared' };
    }
    let dropped = false;
    try {
      this.open = true;
      let answer = this.send(words, mark);
      for (;;) {
        const result = await answer;
        this.flush();
        this.flushDetails();
        // Stop leaves Claude Code's queue unread, so nothing after it is said to have been read.
        dropped = this.cancelled || result.stopReason === 'cancelled';
        // The message the turn made way for runs next; otherwise the oldest, as Claude Code's queue takes them.
        const now = this.handed.findIndex((each) => each.uuid === this.sendingNow);
        this.sendingNow = null;
        const next = dropped ? undefined : now >= 0 ? this.handed.splice(now, 1)[0] : this.handed.shift();
        if (!next) return { ...result, ...(this.spent ? { usage: this.spent } : {}) };
        // Taken up here, and the turn goes on under this message.
        if (!next.said) this.take(next);
        answer = next.answer;
      }
    } catch (error) {
      this.flush();
      this.flushDetails();
      if (!this.child || error instanceof Unavailable) throw new Unavailable();
      throw error;
    } finally {
      this.open = false;
      this.commandTurn = null;
      for (const id of [...this.subagents.keys()]) if (!this.behind.has(id)) this.subagents.delete(id);
      await this.leaveUnread(dropped);
    }
  }

  async steer(words: string, mark?: string): Promise<'injected' | 'idle' | 'withdrawn'> {
    if (!this.child || !this.current) throw new Error('This agent takes no message during a turn.');
    // No turn to join, or one Stop is ending: a prompt now would start a turn nobody awaits.
    if (!this.open || this.cancelled) return 'idle';
    return new Promise((taken) => {
      const uuid: string = mark ?? randomUUID();
      const answer = this.send(words, uuid);
      const waiting: Handed = { uuid, text: words, answer, taken, said: false };
      answer.catch(() => {
        if (waiting.said) return;
        this.handed = this.handed.filter((other) => other !== waiting);
        taken('idle');
      });
      this.handed.push(waiting);
    });
  }

  /** Claude Code read it here: the person's line follows what came before it. */
  private take(waiting: Handed) {
    waiting.said = true;
    this.commandTurn = null;
    this.flush();
    this.on.event({ kind: 'user', text: waiting.text, mark: waiting.uuid });
    waiting.taken('injected');
  }

  /** A handed message taken back from Claude Code's queue: nothing more waits on it, and it was never read. */
  private dropHanded(waiting: Handed) {
    if (waiting.withdrawn || waiting.said) return;
    waiting.withdrawn = true;
    this.handed = this.handed.filter((each) => each !== waiting);
    this.pending.delete(waiting.uuid);
    this.waiting = this.waiting.filter((each) => each !== waiting.uuid);
    waiting.taken('withdrawn');
  }

  /** Takes a message handed mid-turn out of Claude Code's queue, if the turn hasn't read it yet. */
  async withdraw(mark: string): Promise<boolean> {
    const waiting = this.handed.find((each) => each.uuid === mark && !each.said);
    if (!waiting || !this.child) return false;
    this.withdrawing.add(mark);
    try {
      const answer = await this.request((rid) => ({ op: 'withdraw', rid, uuid: mark })).catch(() => null);
      if (answer?.withdrawn) this.dropHanded(waiting);
      return waiting.withdrawn === true;
    } finally {
      this.withdrawing.delete(mark);
    }
  }

  /**
   * Claude Code's Send now: the running turn makes way for a message waiting in its queue, which runs at once. The turn
   * that made way ends without failing (`ended`), and the waiting message is the one taken up next (`prompt`).
   */
  async sendNow(mark: string): Promise<void> {
    const waiting = this.handed.find((each) => each.uuid === mark && !each.said);
    if (!waiting || !this.child) return;
    this.yielding = this.turnOf;
    this.sendingNow = mark;
    const answer = await this.request((rid) => ({ op: 'send-now', rid, uuid: mark })).catch(() => null);
    if (!answer || answer.error) {
      this.yielding = null;
      this.sendingNow = null;
    }
  }

  /**
   * Takes the session back to just before the person's message `mark`: its files first, when asked, then the session
   * reopened at the message before it (a new session when it was the first), with the model, effort, mode and fast mode
   * it had. Only between turns.
   */
  async rewind(mark: string, files: boolean): Promise<Rewound> {
    if (!this.child || !this.current) throw new Unavailable();
    if (this.open) throw new Error('A turn is running.');
    const answer = await this.request((rid) => ({ op: 'rewind', rid, uuid: mark, files }));
    if (answer.error || answer.at === undefined) throw new Error(answer.error ?? 'The session can’t go back there.');
    const at = answer.at;
    const kept = { model: this.modelNow, effort: this.effortNow, mode: this.modeNow, fast: this.fastNow };
    const session: string = at ? this.current : randomUUID();
    const opened = await this.openSession(session, at !== null, at ?? undefined);
    if (opened.type !== 'opened') throw new Error(opened.error);
    this.current = session;
    this.costSoFar = at ? null : 0;
    this.forgetTools();
    this.stopBehind();
    this.subagents.clear();
    await this.applyOpened(opened, false);
    // What the session ran with before goes on as it was: a reopened session starts from the person's settings.
    if (kept.model && kept.model !== this.modelNow) await this.choose('model', kept.model).catch(() => {});
    if (kept.effort && kept.effort !== this.effortNow) await this.choose('effort', kept.effort).catch(() => {});
    await this.choose('mode', modeId(kept.mode)).catch(() => {});
    if (kept.fast) await this.choose('fast', 'on').catch(() => {});
    return { files: answer.files ?? 'kept', ...(answer.changed !== undefined ? { changed: answer.changed } : {}), at };
  }

  /** A new session holding this one up to `mark` (or just before it), and each of this one's uuids as the fork has it. */
  async fork(mark: string, before: boolean): Promise<Forked> {
    if (!this.child || !this.current) throw new Unavailable();
    const answer = await this.request((rid) => ({ op: 'fork', rid, uuid: mark, before }));
    if (answer.error || answer.session === undefined) throw new Error(answer.error ?? 'The session can’t be forked.');
    return { sessionId: answer.session, marks: answer.marks ?? {} };
  }

  /** What the turn ended without reading stays the host's to send; a turn that failed leaves it queued, so it is dropped first. */
  private async leaveUnread(dropped: boolean) {
    const unread = this.handed.splice(0);
    if (!unread.length) return;
    if (!dropped && this.child) await this.interrupt();
    await Promise.allSettled(unread.map((waiting) => waiting.answer));
    for (const waiting of unread) waiting.taken('idle');
  }

  private async interrupt() {
    const receipt = await this.request((rid) => ({ op: 'interrupt', rid })).catch(() => null);
    for (const uuid of receipt?.cancelled ?? []) if (uuid !== this.turnOf) this.settle(uuid, 'cancelled');
  }

  /** Stop: the turn running ends cancelled, and every message waiting in Claude Code's queue is dropped with it. */
  async cancel() {
    this.cancelled = true;
    for (const answer of [...this.asked.values()]) answer(null);
    if (!this.turnOf && !this.waiting.length) return;
    if (this.turnOf) this.stopped.add(this.turnOf);
    for (const uuid of this.waiting) this.stopped.add(uuid);
    if (this.child) await this.interrupt();
  }

  async stop() {
    const child = this.child;
    if (!child) return;
    for (const answer of [...this.asked.values()]) answer(null);
    this.forgetTools();
    this.child = null;
    try {
      child.stdin.write(`${JSON.stringify({ op: 'close' } satisfies ToClaude)}\n`);
    } catch {
      /* gone */
    }
    child.kill('SIGTERM');
    const exited = await Promise.race([
      new Promise((resolve) => child.once('exit', () => resolve(true))),
      new Promise((resolve) => setTimeout(() => resolve(false), 5000)),
    ]);
    if (!exited) child.kill('SIGKILL');
    this.gone();
  }

  /**
   * The session's earlier conversation as entries. `replay` (the log has none): the person's words and the replies only.
   * Otherwise (`history`, the turns typed in Claude Code's own terminal): read as a live turn would be, tools included.
   */
  private readBack(messages: SdkStoredMessage[], replay: boolean): ConversationEntry[] {
    const entries: ConversationEntry[] = [];
    /** The lines that are commands as typed (`storedCommand`). */
    const typedLines = new WeakSet<ConversationEntry>();
    const sink = this.sink;
    // Words read as one keep the mark that still holds for all of them: a person's first line (going back before it
    // goes back before them all), a reply's last.
    const add = (entry: ConversationEntry) => {
      const last = entries.at(-1);
      // A command typed is a line of its own, never joined to the words around it.
      if (entry.kind === 'user' && last?.kind === 'user' && !typedLines.has(last) && !typedLines.has(entry))
        last.text += entry.text;
      else if (entry.kind === 'message' && last?.kind === 'message') {
        last.text += entry.text;
        if (entry.mark) last.mark = entry.mark;
      } else entries.push(entry);
    };
    this.sink = {
      event: (entry) => {
        if (!replay || entry.kind === 'message' || entry.kind === 'user' || entry.kind === 'command') add(entry);
      },
      delta: () => {},
    };
    /** The command the last stored user line was, until what answers it. */
    let command: string | null = null;
    try {
      for (const stored of messages) {
        if (stored.parent_tool_use_id) continue;
        const content = (stored.message as { content?: unknown } | null)?.content;
        const blocks: Block[] =
          typeof content === 'string'
            ? [{ type: 'text', text: content }]
            : Array.isArray(content)
              ? (content as Block[])
              : [];
        // A command is stored as tags (`<command-name>`): said again as it was typed, and what it answered where the
        // session kept that (its output, or a reply no model wrote).
        const said = stored.type === 'user' && blocks.length === 1 ? text(blocks[0]!.text) : '';
        const typed = said ? storedCommand(said) : null;
        if (typed) {
          this.flush();
          command = typed.split(/\s/, 1)[0]!.slice(0, 200);
          const line: ConversationEntry = { kind: 'user', text: typed };
          typedLines.add(line);
          add(line);
          continue;
        }
        const output = said ? storedOutput(said) : undefined;
        const model = (stored.message as { model?: unknown } | null)?.model;
        if ((output || (stored.type === 'assistant' && model === synthetic)) && command) {
          this.flush();
          const words =
            output ??
            blocks
              .filter((block) => block.type === 'text')
              .map((block) => text(block.text))
              .join('');
          if (words) add({ kind: 'command', name: command, text: words });
          command = null;
          continue;
        }
        if (stored.type === 'assistant') command = null;
        for (const block of blocks) {
          if (stored.type === 'user' && block.type === 'text' && !text(block.text).startsWith('<')) {
            command = null;
            this.flush();
            add({ kind: 'user', text: text(block.text), ...(stored.uuid ? { mark: stored.uuid } : {}) });
          } else if (stored.type === 'assistant' && block.type === 'text') {
            this.buffered.message += text(block.text);
            if (stored.uuid) this.replyMark = stored.uuid;
          } else if (!replay && stored.type === 'assistant' && block.type === 'tool_use') this.toolUse(block);
          else if (!replay && stored.type === 'user' && block.type === 'tool_result') this.toolResult(block, undefined);
        }
        if (stored.type === 'assistant') this.flush();
      }
      this.flush();
      this.flushDetails();
      for (const subagent of this.subagents.values())
        if (subagent.state === 'running') this.subagent({ ...subagent, state: 'stopped' });
    } finally {
      this.sink = sink;
      this.buffered = { message: '', thought: '' };
      this.replyMark = null;
      this.forgetTools();
      this.subagents.clear();
    }
    return entries;
  }
}

/** How an MCP server is reached and where it is set, as Claude Code says them: a plugin's is said to be a plugin's. */
function mcpWays(server: { config?: { type?: string }; transport?: string; scope?: string; source?: string }) {
  const word = (value: unknown) => (typeof value === 'string' && value ? value.slice(0, 40) : undefined);
  const type = word(server.config?.type) ?? word(server.transport);
  const scope = server.source === 'plugin' ? 'plugin' : (word(server.scope) ?? word(server.source));
  return { ...(type ? { type } : {}), ...(scope ? { scope } : {}) };
}
