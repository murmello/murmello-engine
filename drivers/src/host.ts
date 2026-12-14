import { randomUUID } from 'node:crypto';
import { chmodSync, existsSync, unlinkSync } from 'node:fs';
import { createServer, type Server, type Socket } from 'node:net';
import { answerInChat, type QuestionAnswers } from '@murmello/contract';
import type { ConversationDriver, DriverConfig, DriverEvents } from './driver.js';
import { ConversationLog } from './log.js';
import { boundPanel } from './panels.js';
import {
  type Approval,
  type ApprovalOption,
  type Command,
  type ConversationEntry,
  type ConversationEvent,
  type ConversationState,
  clientMessage,
  type Delivery,
  type HostMessage,
  type McpAct,
  type ModelsReport,
  type NoticeCode,
  type PanelName,
  type PromptSender,
  protocolVersion,
  type RefusedCode,
  type SubagentEntry,
  type ToolStatus,
  type TurnUsage,
} from './protocol.js';
import { answeredAfterRestart, answeredAfterRestartStart, answerOf, questionsAnswered } from './questions.js';
import { KeyRedactor, tokenLike } from './redact.js';
import type { Runtime, RuntimeMode } from './runtime.js';
import { type ConversationTask, readTask, type TaskAsk, TaskNamer } from './task.js';
import type { ContextUsage } from './usage.js';

export type HostConfig = {
  socket: string;
  directory: string;
  history?: number;
  driver: DriverConfig;
  runtime: Runtime;
  modes: RuntimeMode[];
  models?: { id: string; name: string; description?: string | undefined; efforts?: string[] | undefined }[];
  initialMode: string;
  initialModel?: string | undefined;
  initialEffort?: string | undefined;
  nameTask?: TaskAsk;
  runtimeOutput?: (line: string) => void;
};
type Saved = {
  sessionId: string | null;
  last: number;
  mode?: string | undefined;
  model?: string | undefined;
  effort?: string | undefined;
  fast?: boolean | undefined;
  task?: ConversationTask | null;
  continued?: number;
  held?: Held[];
  resumeAt?: string | undefined;
};
type Held = { text: string; id?: string; from?: PromptSender };
type Handed = { sent: string; text: string; id: string; mark: string; own?: boolean; from?: PromptSender };
type Client = { id: string; socket: Socket; ready: boolean; buffer: string; caller?: string };

export const hostAccepts = [
  'prompt.id',
  'answer.answers',
  'mode',
  'model',
  'context',
  'queue',
  'rewind',
  'mcp',
  'mcp.act',
  'panel',
  'aside',
  'tasks',
] as const;
const idsRemembered = 2_000;
function report(what: string, error: unknown) {
  console.error(`conversation host: ${what}: ${error instanceof Error ? error.message : String(error)}`);
}
function drained(socket: Socket): Promise<void> {
  if (socket.destroyed) return Promise.resolve();
  return new Promise((resolve) => {
    const done = () => {
      socket.off('drain', done);
      socket.off('close', done);
      resolve();
    };
    socket.on('drain', done);
    socket.on('close', done);
  });
}

class TurnCancelled extends Error {}
export const approvalKey = (approval: Approval) => approval.match ?? null;
const actionOf = (approval: Approval) => (approval.detail ?? '').split('\n')[0]?.trim() || approval.title;
export const continuation = (action: string) =>
  `Your previous turn was interrupted while waiting for permission to run: ${action}. The person has allowed it. ` +
  'Run exactly that now, without checking anything first, then continue the task.';
const rejecting = new Set<ApprovalOption['kind']>(['reject_once', 'reject_always']);
export const resumption =
  'Your previous turn was interrupted: the machine it ran on restarted. Continue the task from where you left off. ' +
  'Before you repeat a step, check whether it already happened.';
const continuationStart = continuation('').slice(0, continuation('').indexOf(':') + 1);
export const fromAgent = (from: PromptSender, text: string) =>
  from.workspace
    ? `[A message from the Workspace agent, which the person uses to direct their agents. It reads what you reply here; you cannot message it back, so answer in your reply.]\n\n${text}`
    : `[A message from ${from.name} (handle: ${from.handle}), another agent on your board. To answer, use your send_message tool with to: "${from.handle}".]\n\n${text}`;
const _hostsOwn = (text: string) =>
  text.startsWith(continuationStart) || text.startsWith(resumption) || text.startsWith(answeredAfterRestartStart);

export class ConversationHost {
  private readonly log: ConversationLog;
  private readonly makeDriver: (config: DriverConfig, on: DriverEvents) => ConversationDriver;
  private server: Server | null = null;
  private driver: ConversationDriver | null = null;
  private readonly clients = new Set<Client>();
  private readonly replaying = new Set<Client>();
  private saved: Saved = { sessionId: null, last: 0 };
  private turn: Promise<void> | null = null;
  private turnStartedAt: string | null = null;
  private starting: Promise<void> | null = null;
  private readonly approvals: {
    approval: Approval;
    answer: (option: string | null, answers?: QuestionAnswers) => void;
    carried?: boolean;
  }[] = [];
  private standing: { key: string; kind: ApprovalOption['kind'] } | null = null;
  private endInterrupted: ((reason: string) => void) | null = null;
  private cutOff: number | null = null;
  private resuming = false;
  private shuttingDown = false;
  private everStarted = false;
  private readonly answered = new Set<string>();
  private commands: Command[] = [];
  private models: ModelsReport | null = null;
  private context: ContextUsage | null = null;
  private namer: TaskNamer | null = null;
  private readonly redactor: KeyRedactor;
  private readonly loginRetryDelay: number;
  private cancelled = false;
  private held: Held[] = [];
  private readonly taken = new Set<string>();
  private handed: Handed[] = [];
  private readonly dropped: { after: number; before: number }[] = [];
  private rewinding: Promise<void> | null = null;
  private wakeWait: (() => void) | null = null;
  private said: { write(text: string): void; end(): void } | null = null;

  constructor(
    private readonly config: HostConfig,
    options: { makeDriver: (config: DriverConfig, on: DriverEvents) => ConversationDriver; loginRetryDelay?: number },
  ) {
    this.loginRetryDelay = options.loginRetryDelay ?? 65_000;
    this.log = new ConversationLog(config.directory);
    this.makeDriver = options.makeDriver;
    this.redactor = new KeyRedactor(config.driver.keys);
  }

  get state(): ConversationState {
    return {
      protocol: protocolVersion,
      agent: { id: this.config.driver.agent.id, name: this.config.driver.agent.name },
      turn: this.turn ? 'running' : 'idle',
      ...(this.turn && this.turnStartedAt ? { turnStartedAt: this.turnStartedAt } : {}),
      approval: this.approvals[0]?.approval ?? null,
      commands: this.commands,
      last: this.log.last,
      ...(this.held.length ? { held: this.held.length } : {}),
      ...(this.handed.length
        ? { queued: this.handed.slice(0, 50).map((message) => ({ id: message.id, text: message.text })) }
        : {}),
      accepts: [...hostAccepts, ...(this.driver?.running && this.driver.steers ? ['steer'] : [])],
    };
  }

  async start() {
    this.saved = { ...this.saved, ...(this.log.readState<Saved>() ?? {}) };
    for (const event of this.eventsSince(0))
      if (event.kind === 'rewound') this.dropped.push({ after: event.after, before: event.n });
    for (const event of this.log.since(Math.max(0, this.log.last - idsRemembered), idsRemembered)) {
      if (event.kind === 'user') for (const id of event.ids ?? []) this.taken.add(id);
    }
    this.held = Array.isArray(this.saved.held) ? this.saved.held : [];
    for (const message of this.held) if (message.id !== undefined) this.taken.add(message.id);
    if (this.config.nameTask) {
      this.namer = new TaskNamer(
        this.config.nameTask,
        (task) => {
          this.save({ task });
          this.broadcast({ type: 'task', task });
        },
        readTask(this.saved.task),
      );
    }
    this.recover();
    if (existsSync(this.config.socket)) unlinkSync(this.config.socket);
    this.server = createServer((socket) => this.accept(socket));
    await new Promise<void>((resolve, reject) => {
      this.server!.once('error', reject);
      this.server!.listen(this.config.socket, () => resolve());
    });
    chmodSync(this.config.socket, 0o600);
  }

  async close() {
    this.shuttingDown = true;
    this.namer?.close();
    for (const client of this.clients) client.socket.destroy();
    this.clients.clear();
    await new Promise<void>((resolve) => (this.server ? this.server.close(() => resolve()) : resolve()));
    await this.driver?.stop();
    this.driver = null;
    this.log.close();
  }

  private *eventsSince(since: number): Generator<ConversationEvent> {
    for (let batch = this.log.since(since); batch.length; batch = this.log.since(batch.at(-1)!.n)) yield* batch;
  }

  private isLive(n: number) {
    return !this.dropped.some((range) => n > range.after && n < range.before);
  }

  private eventAt(n: number): ConversationEvent | null {
    const [event] = this.log.since(n - 1, 1);
    return event?.n === n ? event : null;
  }

  private recover() {
    let open: ConversationEvent[] | null = null;
    let started = 0;
    let startedAt: string | null = null;
    for (const event of this.eventsSince(0)) {
      if (!this.isLive(event.n)) continue;
      if (event.kind === 'turn') {
        open = event.state === 'started' ? [] : null;
        started = event.n;
        startedAt = event.at;
      } else open?.push(event);
    }
    if (!open) return;
    const answered = new Set(open.flatMap((event) => (event.kind === 'answered' ? [event.id] : [])));
    for (const id of answered) this.answered.add(id);
    const waiting = open.flatMap((event) =>
      event.kind === 'approval' && !answered.has(event.approval.id) ? [event.approval] : [],
    );
    if (!waiting.length && this.saved.continued === started) {
      this.notice(
        'turn_interrupted',
        'The conversation restarted during this turn again, so the agent stopped. Send your message again to continue.',
      );
      this.record({ kind: 'turn', state: 'ended', reason: 'interrupted' });
      return;
    }
    let finished!: () => void;
    this.turn = new Promise<void>((resolve) => {
      finished = resolve;
    });
    this.turnStartedAt = startedAt;
    this.endInterrupted = (reason) => {
      this.endInterrupted = null;
      this.approvals.length = 0;
      this.standing = null;
      if (!this.shuttingDown) this.record({ kind: 'turn', state: 'ended', reason });
      this.turn = null;
      this.turnStartedAt = null;
      finished();
      this.broadcastState();
      this.drainHeld();
    };
    for (const approval of waiting)
      this.approvals.push({
        approval,
        carried: true,
        answer: (option, answers) => this.answerCarried(approval, option, answers),
      });
    if (!waiting.length) this.cutOff = started;
  }

  private continueCutOff() {
    const started = this.cutOff;
    if (started === null || this.resuming) return;
    this.cutOff = null;
    this.save({ continued: started });
    this.notice(
      'turn_resumed',
      'The conversation restarted during this turn. The agent continues from where it left off.',
    );
    this.broadcastState();
    const end = this.endInterrupted;
    let reason = 'error';
    this.resuming = true;
    void this.drive(resumption)
      .then((result) => {
        reason = result.reason;
      })
      .catch((error) => report('a turn continued after a restart failed', error))
      .finally(() => {
        this.resuming = false;
        end?.(reason);
      });
  }

  private answerCarried(approval: Approval, option: string | null, answers?: QuestionAnswers) {
    const kind = approval.options.find((offered) => offered.id === option)?.kind ?? 'other';
    this.approvals.length = 0;
    const unanswered = approval.questions !== undefined && !(option === questionsAnswered && answers);
    if (option === null || rejecting.has(kind) || unanswered) {
      this.notice(
        'approval_declined',
        unanswered
          ? option === answerInChat
            ? 'The question asked before a restart is left for the chat. The turn ended.'
            : 'The question asked before a restart went unanswered. The turn ended.'
          : `Declined: ${actionOf(approval)}. Nothing ran.`,
      );
      this.endInterrupted?.('declined');
      return;
    }
    const key = approvalKey(approval);
    this.standing = key === null ? null : { key, kind };
    const [said, told] =
      approval.questions && answers
        ? ['Answered after a restart. The agent continues the turn.', answeredAfterRestart(approval, answers)]
        : [
            `Allowed after a restart: ${actionOf(approval)}. The agent continues the turn.`,
            continuation(actionOf(approval)),
          ];
    const resume = () => {
      this.notice('turn_resumed', said);
      this.broadcastState();
      const end = this.endInterrupted;
      let reason = 'error';
      this.resuming = true;
      void this.drive(told)
        .then((result) => {
          reason = result.reason;
        })
        .catch((error) => report('a resumed turn failed', error))
        .finally(() => {
          this.resuming = false;
          end?.(reason);
        });
    };
    resume();
  }

  private startDriver(): Promise<void> {
    const starting = this.retryingLogin(() => this.launchDriver()).finally(() => {
      if (this.starting === starting) this.starting = null;
    });
    this.starting = starting;
    return starting;
  }

  private runtimeLines(limit = 256 * 1024) {
    const out = this.config.runtimeOutput;
    let partial = '',
      bytes = 0,
      full = false;
    const line = (text: string) => {
      if (full || !out) return;
      bytes += Buffer.byteLength(text) + 1;
      if (bytes > limit) {
        full = true;
        out('(the runtime’s further output is not kept)');
        return;
      }
      try {
        out(tokenLike(this.redactor.text(text)).slice(0, 4000));
      } catch {}
    };
    return {
      write: (text: string) => {
        partial += text;
        for (let index = partial.indexOf('\n'); index >= 0; index = partial.indexOf('\n')) {
          line(partial.slice(0, index));
          partial = partial.slice(index + 1);
        }
        while (partial.length > 4000) {
          const cut = this.redactor.safeCut(partial, 4000) || partial.length;
          line(partial.slice(0, cut));
          partial = partial.slice(cut);
        }
      },
      end: () => {
        if (partial) line(partial);
        partial = '';
      },
    };
  }

  private async launchDriver() {
    this.said?.end();
    const said = this.runtimeLines();
    this.said = said;
    const driver = this.makeDriver(this.config.driver, {
      output: (text) => said.write(text),
      event: (entry) => {
        const read = this.readByTurn(entry);
        this.record(read);
        if (read !== entry) this.broadcastState();
      },
      delta: (kind, text) => this.broadcast({ type: 'delta', kind, text }),
      commands: (list) => {
        this.commands = list;
        this.broadcastState();
      },
      models: (report) => this.offerModels(report),
      context: (usage) => {
        this.context = usage;
        this.broadcast({ type: 'usage', context: usage });
      },
      mcp: (servers) => this.broadcast({ type: 'mcp', servers }),
      tasks: (tasks) => this.broadcast({ type: 'tasks', tasks: this.boundTasks(tasks) }),
      approval: (asked, answer) => {
        const approval = this.redactor.approval(asked);
        const standing = this.standing;
        const same =
          standing && approvalKey(approval) === standing.key
            ? approval.options.find((offered) => offered.kind === standing.kind)
            : undefined;
        if (same) {
          this.standing = null;
          this.record({ kind: 'approval', approval });
          this.answered.add(approval.id);
          this.record({ kind: 'answered', id: approval.id, option: same.id, by: 'log' });
          answer(same.id);
          return;
        }
        this.approvals.push({ approval, answer });
        this.record({ kind: 'approval', approval });
        this.broadcastState();
      },
      settled: (id) => {
        const index = this.approvals.findIndex((waiting) => waiting.approval.id === id);
        if (index < 0) return;
        this.approvals.splice(index, 1);
        this.answered.add(id);
        this.record({ kind: 'answered', id, option: 'Elsewhere', by: 'runtime' });
        this.broadcastState();
      },
      exited: () => {
        said.end();
        if (this.driver !== driver) return;
        this.driver = null;
        this.approvals.splice(0, this.approvals.length, ...this.approvals.filter((waiting) => waiting.carried));
        this.broadcastState();
      },
    });
    this.driver = driver;
    try {
      const { sessionId } = await driver.start(this.saved.sessionId, {
        replay: this.log.last === 0,
        ...(this.saved.resumeAt ? { at: this.saved.resumeAt } : {}),
      });
      this.everStarted = true;
      this.save({ sessionId });
      const mode = this.mode;
      if (mode !== this.config.initialMode && driver.setMode) {
        try {
          await driver.setMode(mode);
        } catch (error) {
          report("could not apply the conversation's mode", error);
          this.save({ mode: undefined });
          this.broadcast(this.modeMessage());
        }
      }
      if ((this.saved.model || this.saved.effort || this.saved.fast !== undefined) && driver.setModel) {
        try {
          await driver.setModel({
            ...(this.saved.model ? { model: this.saved.model } : {}),
            ...(this.saved.effort ? { effort: this.saved.effort } : {}),
            ...(this.saved.fast !== undefined ? { fast: this.saved.fast } : {}),
          });
        } catch (error) {
          report("could not apply the conversation's model", error);
          this.save({ model: undefined, effort: undefined, fast: undefined });
        }
      }
      this.broadcast(this.modelMessage());
      if (driver.steers) this.broadcastState();
    } catch (error) {
      if (this.driver === driver) this.driver = null;
      await driver.stop().catch(() => {});
      throw error;
    }
  }

  private save(change: Partial<Saved>) {
    this.saved = { ...this.saved, ...change, last: this.log.last };
    try {
      this.log.writeState(this.saved);
    } catch (error) {
      report('could not save its state', error);
    }
  }

  private readByTurn(entry: ConversationEntry): ConversationEntry {
    if (entry.kind !== 'user') return entry;
    const at = this.handed.findIndex((message) =>
      entry.mark !== undefined ? message.mark === entry.mark : message.sent === entry.text,
    );
    if (at < 0) return entry;
    const [read] = this.handed.splice(at, 1);
    return {
      ...entry,
      text: read!.text,
      ...(read!.own ? {} : { ids: [read!.id] }),
      ...(read!.from ? { from: read!.from } : {}),
    };
  }

  private record(entry: ConversationEntry): ConversationEvent | null {
    let event: ConversationEvent;
    try {
      event = this.log.append(this.redactor.entry(entry));
    } catch (error) {
      report(`could not log a ${entry.kind} event`, error);
      return null;
    }
    this.broadcast({ type: 'event', event });
    this.namer?.note(event);
    return event;
  }

  private notice(code: NoticeCode, text: string) {
    this.record({ kind: 'notice', code, text });
  }

  private failure(error: unknown, during: 'start' | 'turn' = 'start') {
    const detail = error instanceof Error ? error.message : String(error);
    return `The agent couldn’t ${during === 'start' ? 'start' : 'answer'}: ${detail}`.slice(0, 500);
  }

  private failed(error: unknown, during: 'start' | 'turn' = 'start') {
    const runtime = this.config.runtime;
    if (runtime.signedOut(error)) {
      report(`${runtime.name} isn't signed in`, error);
      this.record({
        kind: 'notice',
        code: 'runtime_not_signed_in',
        runtime: runtime.type,
        text: `${runtime.name} isn’t connected. Connect it to continue.`,
      });
      return;
    }
    this.notice('agent_failed', this.failure(error, during));
  }

  private async retryingLogin<T>(attempt: () => Promise<T>): Promise<T> {
    try {
      return await attempt();
    } catch (error) {
      if (!ConversationHost.loginBusy(error)) throw error;
      this.notice(
        'agent_retrying',
        `${this.config.driver.agent.name} is renewing its sign-in, and another of its processes is holding the renewal. Murmello tries again in a minute.`,
      );
      await new Promise<void>((resolve) => {
        const timer = setTimeout(resolve, this.loginRetryDelay);
        this.wakeWait = () => {
          clearTimeout(timer);
          resolve();
        };
      });
      this.wakeWait = null;
      if (this.cancelled) throw new TurnCancelled();
      return attempt();
    }
  }

  static loginBusy(error: unknown) {
    const text = error instanceof Error ? error.message : String(error);
    return /another Claude Code process is refreshing|OAuth token refresh lock/i.test(text);
  }

  private accept(socket: Socket) {
    const client: Client = { id: randomUUID(), socket, ready: false, buffer: '' };
    this.clients.add(client);
    socket.setEncoding('utf8');
    socket.on('data', (chunk) => {
      client.buffer += chunk;
      for (let index = client.buffer.indexOf('\n'); index >= 0; index = client.buffer.indexOf('\n')) {
        const line = client.buffer.slice(0, index);
        client.buffer = client.buffer.slice(index + 1);
        if (line.trim()) this.handle(client, line).catch((error) => report('could not handle a message', error));
      }
    });
    socket.on('close', () => this.clients.delete(client));
    socket.on('error', () => this.clients.delete(client));
  }

  private send(client: Client, message: HostMessage) {
    if (!client.socket.destroyed) client.socket.write(`${JSON.stringify(message)}\n`);
  }
  private refuse(client: Client, code: RefusedCode) {
    this.send(client, { type: 'refused', code });
  }
  private get mode(): string {
    const chosen = this.saved.mode;
    return chosen && this.config.modes.some((each) => each.id === chosen) ? chosen : this.config.initialMode;
  }
  private modeMessage(): HostMessage {
    return { type: 'mode', mode: this.mode, modes: this.config.modes };
  }
  private async chooseMode(client: Client, mode: string) {
    if (!this.config.modes.some((each) => each.id === mode)) {
      this.refuse(client, 'mode_invalid');
      return;
    }
    if (this.starting) await this.starting.catch(() => {});
    if (this.driver?.running && this.driver.setMode) {
      try {
        await this.driver.setMode(mode);
      } catch (error) {
        report('could not change the mode', error);
        this.refuse(client, 'mode_invalid');
        this.send(client, this.modeMessage());
        return;
      }
    }
    this.save({ mode });
    this.broadcast(this.modeMessage());
  }
  private modelMessage(): HostMessage {
    return {
      type: 'model',
      model: this.saved.model ?? (this.driver ? undefined : this.config.initialModel) ?? this.models?.current ?? null,
      effort: this.saved.effort ?? this.driver?.effort?.() ?? this.config.initialEffort ?? null,
      efforts: this.driver?.efforts?.()?.length ? this.driver.efforts() : this.startingEfforts(),
      fast: this.driver?.fast ? (this.saved.fast ?? this.driver.fast()) : null,
    };
  }
  private async chooseModel(client: Client, model?: string, effort?: string, fast?: boolean) {
    if (this.starting) await this.starting.catch(() => {});
    if (model && this.models && !this.models.models.some((each) => each.id === model)) {
      this.refuse(client, 'model_invalid');
      return;
    }
    if (this.driver?.running && this.driver.setModel) {
      try {
        await this.driver.setModel({
          ...(model ? { model } : {}),
          ...(effort ? { effort } : {}),
          ...(fast !== undefined ? { fast } : {}),
        });
      } catch (error) {
        report('could not change the model', error);
        this.refuse(client, 'model_invalid');
        this.send(client, this.modelMessage());
        return;
      }
    }
    this.save({ ...(model ? { model } : {}), ...(effort ? { effort } : {}), ...(fast !== undefined ? { fast } : {}) });
    this.broadcast(this.modelMessage());
  }
  private broadcast(message: HostMessage) {
    for (const client of this.clients) if (client.ready) this.send(client, message);
  }
  private startingEfforts(): { id: string; name: string }[] {
    const named = this.config.runtime.efforts ?? [];
    const listed = this.models ?? this.startingModels();
    const chosen = this.saved.model ?? this.config.initialModel ?? listed?.current;
    const ids = listed?.models.find((each) => each.id === chosen)?.efforts;
    if (!ids?.length) return named;
    return ids.map((id) => named.find((each) => each.id === id) ?? { id, name: id });
  }
  private startingModels(): ModelsReport | null {
    const models = this.config.models?.length ? this.config.models : this.config.runtime.models;
    return models?.length ? { models, current: models[0]!.id } : null;
  }
  private modelsMessage(report: ModelsReport): HostMessage {
    return { type: 'models', ...report };
  }
  private offerModels(report: ModelsReport) {
    this.models = report;
    this.broadcast(this.modelsMessage(report));
    this.broadcast(this.modelMessage());
  }
  private broadcastState() {
    this.broadcast({ type: 'state', state: this.state });
  }

  private async handle(client: Client, line: string) {
    let raw: unknown;
    try {
      raw = JSON.parse(line);
    } catch {
      this.refuse(client, 'invalid_message');
      return;
    }
    const parsed = clientMessage.safeParse(raw);
    if (!parsed.success) {
      this.refuse(client, 'invalid_message');
      return;
    }
    const message = parsed.data;
    if (this.replaying.has(client)) {
      this.refuse(client, 'invalid_message');
      return;
    }
    if (message.type === 'caller') {
      if (client.ready || client.caller !== undefined) this.refuse(client, 'invalid_message');
      else client.caller = message.name;
      return;
    }
    if (message.type === 'deliver') return this.deliver(client, message.id, message.text, message.when, message.from);
    if (message.type === 'fork') return this.fork(client, message.event, message.directory);
    if (message.type === 'hello') {
      if (message.protocol !== protocolVersion) {
        this.refuse(client, 'protocol_unsupported');
        client.socket.end();
        return;
      }
      client.ready = false;
      const state = this.state;
      this.send(client, { type: 'state', state });
      let after = message.since === 0 ? Math.max(0, this.log.last - (this.config.history ?? 500)) : message.since;
      this.replaying.add(client);
      try {
        for (let batch = this.log.since(after); batch.length; batch = this.log.since(after)) {
          for (const event of batch) this.send(client, { type: 'event', event });
          after = batch.at(-1)!.n;
          if (client.socket.writableNeedDrain) await drained(client.socket);
          if (client.socket.destroyed) return;
        }
      } finally {
        this.replaying.delete(client);
      }
      const now = this.state;
      if (JSON.stringify(now) !== JSON.stringify(state)) this.send(client, { type: 'state', state: now });
      const progress = this.driver?.inProgress ?? { message: '', thought: '' };
      this.send(client, {
        type: 'progress',
        message: this.redactor.text(progress.message),
        thought: this.redactor.text(progress.thought),
      });
      const offered = this.models ?? this.startingModels();
      if (offered) this.send(client, this.modelsMessage(offered));
      if (this.context) this.send(client, { type: 'usage', context: this.context });
      if (this.namer?.current) this.send(client, { type: 'task', task: this.namer.current });
      this.send(client, this.modeMessage());
      this.send(client, this.modelMessage());
      client.ready = true;
      this.continueCutOff();
      this.drainHeld();
      return;
    }
    if (!client.ready) {
      this.refuse(client, 'invalid_message');
      return;
    }
    switch (message.type) {
      case 'prompt':
        return this.prompt(client, message.text, message.id);
      case 'answer':
        return this.answer(client, message.approval, message.option, message.answers);
      case 'cancel':
        return this.cancel();
      case 'steer':
        return this.steer(client, message.text, message.id);
      case 'list-models':
        return this.listModels();
      case 'mode':
        return this.chooseMode(client, message.mode);
      case 'model':
        return this.chooseModel(client, message.model, message.effort, message.fast);
      case 'context':
        void this.driver?.contextParts?.();
        return;
      case 'mcp':
        void this.driver?.mcpServers?.();
        return;
      case 'mcp.act':
        return this.mcpAct(client, message.server, message.act);
      case 'panel':
        return this.panel(client, message.name);
      case 'aside':
        return this.aside(client, message.id, message.text);
      case 'tasks':
        return this.listTasks(client);
      case 'task.stop':
        return this.stopTask(client, message.id);
      case 'unqueue':
        return this.unqueue(client, message.id);
      case 'send-now':
        return this.sendNow(message.id);
      case 'rewind':
        return this.rewind(client, message.event, message.files);
    }
  }

  private async running(): Promise<ConversationDriver | null> {
    if (this.starting) await this.starting.catch(() => {});
    if (!this.driver?.running)
      await this.startDriver().catch((error) => report('could not start the agent for what a client asked', error));
    return this.driver?.running ? this.driver : null;
  }

  private boundTasks(tasks: Awaited<ReturnType<NonNullable<ConversationDriver['tasks']>>>) {
    return tasks.slice(0, 100).map((task) => ({
      ...task,
      title: this.redactor.text(task.title).slice(0, 300),
      ...(task.output !== undefined ? { output: this.redactor.text(task.output).slice(-4000) } : {}),
    }));
  }

  private async panel(client: Client, name: PanelName) {
    const driver = await this.running();
    try {
      if (!driver?.panel) throw new Error('its runtime has no such panel');
      const sections = boundPanel(await driver.panel(name), (text) => this.redactor.text(text));
      this.send(client, { type: 'panel', name, sections });
    } catch (error) {
      report(`could not show the ${name} panel`, error);
      this.refuse(client, 'panel_unavailable');
    }
  }

  private async mcpAct(client: Client, server: string, act: McpAct) {
    const driver = await this.running();
    try {
      if (!driver?.mcpAct) throw new Error('Its runtime can’t do that.');
      await driver.mcpAct(server, act);
    } catch (error) {
      const reason = this.redactor.text(error instanceof Error ? error.message : String(error)).slice(0, 500);
      this.send(client, { type: 'refused', code: 'mcp_failed', reason });
      return;
    }
    await driver.mcpServers?.();
  }

  private async aside(client: Client, id: string, text: string) {
    const driver = await this.running();
    try {
      if (!driver?.aside) throw new Error('its runtime takes no side question');
      const answer = await driver.aside(text);
      if (answer === null) throw new Error('no answer');
      this.send(client, { type: 'aside', id, text: this.redactor.text(answer) });
    } catch (error) {
      report('could not answer a side question', error);
      this.refuse(client, 'aside_unavailable');
    }
  }

  private async listTasks(client: Client) {
    const driver = this.driver;
    const tasks = driver?.running && driver.tasks ? await driver.tasks().catch(() => []) : [];
    this.send(client, { type: 'tasks', tasks: this.boundTasks(tasks) });
  }

  private async stopTask(client: Client, id: string) {
    const driver = this.driver;
    try {
      if (!driver?.running || !driver.stopTask) throw new Error('no runtime running');
      await driver.stopTask(id);
    } catch (error) {
      report('could not stop a background task', error);
      this.refuse(client, 'task_failed');
      return;
    }
    await this.listTasks(client);
  }

  private async unqueue(client: Client, id: string) {
    const message = this.handed.find((each) => each.id === id);
    const driver = this.driver;
    const withdrawn =
      message && driver?.running && driver.withdraw ? await driver.withdraw(message.mark).catch(() => false) : false;
    if (withdrawn && message) {
      this.handed = this.handed.filter((each) => each !== message);
      if (!message.own) this.taken.delete(id);
    }
    this.send(client, { type: 'unqueued', id, withdrawn });
    if (withdrawn) this.broadcastState();
  }

  private sendNow(id: string) {
    const message = this.handed.find((each) => each.id === id);
    const driver = this.driver;
    if (!message || !this.turn || this.cancelled || this.approvals.length || !driver?.running || !driver.sendNow)
      return;
    void driver.sendNow(message.mark).catch((error) => report('could not send a message now', error));
  }

  private async rewind(client: Client, event: number, files: boolean) {
    if (this.turn || this.approvals.length || this.rewinding) return this.refuse(client, 'turn_running');
    const target = this.eventAt(event);
    if (target?.kind !== 'user' || !target.mark || !this.isLive(event))
      return this.refuse(client, 'rewind_unavailable');
    let finished!: () => void;
    this.rewinding = new Promise<void>((resolve) => {
      finished = resolve;
    });
    try {
      if (this.starting) await this.starting.catch(() => {});
      if (!this.driver?.running) await this.startDriver();
      const driver = this.driver;
      if (!driver?.rewind) throw new Error('its runtime can’t rewind');
      const done = await driver.rewind(target.mark, files);
      this.save(done.at === null ? { sessionId: null, resumeAt: undefined } : { resumeAt: done.at });
      const logged = this.record({
        kind: 'rewound',
        after: event - 1,
        files: done.files,
        ...(done.changed !== undefined ? { changed: done.changed } : {}),
      });
      if (logged) {
        this.dropped.push({ after: event - 1, before: logged.n });
        this.save({});
      }
    } catch (error) {
      report('could not rewind the conversation', error);
      this.refuse(client, 'rewind_unavailable');
    } finally {
      this.rewinding = null;
      finished();
      this.broadcastState();
      this.drainHeld();
    }
  }

  private async fork(client: Client, event: number, directory: string) {
    const refuse = (reason: string) => this.send(client, { type: 'refused', code: 'agent_unavailable', reason });
    const target = this.eventAt(event);
    if (!target || (target.kind !== 'user' && target.kind !== 'message') || !target.mark || !this.isLive(event))
      return refuse('fork_unavailable');
    const before = target.kind === 'user';
    try {
      if (this.starting) await this.starting.catch(() => {});
      if (!this.driver?.running) await this.startDriver();
      const driver = this.driver;
      if (!driver?.fork) return refuse('fork_unavailable');
      const { sessionId, marks } = await driver.fork(target.mark, before);
      const last = this.writeFork(directory, before ? event - 1 : event, marks, sessionId);
      if (last === null) return refuse('directory_in_use');
      this.send(client, { type: 'forked', event, last, ...(before ? { draft: target.text } : {}) });
    } catch (error) {
      report('could not fork the conversation', error);
      refuse('fork_unavailable');
    }
  }

  private writeFork(
    directory: string,
    upTo: number,
    marks: Record<string, string>,
    sessionId: string | null,
  ): number | null {
    const copy = new ConversationLog(directory);
    try {
      if (copy.last > 0 || copy.readState() !== null) return null;
      const tools = new Map<string, ToolStatus>();
      const subagents = new Map<string, SubagentEntry>();
      const waiting = new Set<string>();
      let open = false;
      for (const event of this.eventsSince(0)) {
        if (event.n > upTo) break;
        if (!this.isLive(event.n) || event.kind === 'rewound') continue;
        const { n: _n, at, ...entry } = event;
        let kept = entry as ConversationEntry;
        if ((kept.kind === 'user' || kept.kind === 'message') && kept.mark !== undefined) {
          const { mark, ...rest } = kept;
          const now = marks[mark];
          kept = now ? { ...rest, mark: now } : rest;
        }
        if (kept.kind === 'turn') open = kept.state === 'started';
        else if (kept.kind === 'tool') tools.set(kept.id, kept.status);
        else if (kept.kind === 'tool.update' && kept.status) tools.set(kept.id, kept.status);
        else if (kept.kind === 'subagent') subagents.set(kept.id, kept);
        else if (kept.kind === 'approval') waiting.add(kept.approval.id);
        else if (kept.kind === 'answered') waiting.delete(kept.id);
        copy.append(kept, at);
      }
      for (const [id, status] of tools)
        if (status === 'pending' || status === 'running') copy.append({ kind: 'tool.update', id, status: 'failed' });
      const now = new Date().toISOString();
      for (const subagent of subagents.values())
        if (subagent.state === 'running') copy.append({ ...subagent, state: 'stopped', endedAt: now });
      for (const id of waiting) copy.append({ kind: 'answered', id, option: 'Not answered', by: 'log' });
      if (open) copy.append({ kind: 'turn', state: 'ended', reason: 'interrupted' });
      const saved: Saved = {
        sessionId,
        last: copy.last,
        ...(this.saved.mode !== undefined ? { mode: this.saved.mode } : {}),
        ...(this.saved.model !== undefined ? { model: this.saved.model } : {}),
        ...(this.saved.effort !== undefined ? { effort: this.saved.effort } : {}),
        ...(this.saved.fast !== undefined ? { fast: this.saved.fast } : {}),
      };
      copy.writeState(saved);
      return copy.last;
    } finally {
      copy.close();
    }
  }

  private async listModels() {
    if (this.starting) await this.starting.catch(() => {});
    if (this.driver?.running) {
      const said = await this.driver.models?.().catch(() => null);
      if (said) this.offerModels(said);
      return;
    }
    await this.startDriver().catch((error) => report('could not start the agent to list its models', error));
  }

  async cancel(notice?: string) {
    this.dropHeld();
    if (this.endInterrupted && this.approvals.some((waiting) => waiting.carried)) {
      if (notice) this.notice('agent_stopped', notice);
      this.endInterrupted('cancelled');
      return;
    }
    if (this.turn) {
      if (notice) this.notice('agent_stopped', notice);
      this.cancelled = true;
      this.wakeWait?.();
      this.standing = null;
    }
    await this.driver?.cancel();
  }

  private async prompt(client: Client, text: string, id?: string) {
    if (this.rewinding) await this.rewinding;
    if (id !== undefined && this.taken.has(id)) return;
    this.begin(client, text, id === undefined ? [] : [id]);
  }

  private begin(client: Client | null, text: string, ids: string[], from?: PromptSender): boolean {
    if (this.turn || this.rewinding) {
      if (client) this.refuse(client, 'turn_running');
      return false;
    }
    for (const id of ids) this.taken.add(id);
    let finished!: () => void;
    this.turn = new Promise<void>((resolve) => {
      finished = resolve;
    });
    this.runTurn(text, ids, from)
      .catch((error) => report('a turn failed', error))
      .finally(() => {
        this.turn = null;
        this.turnStartedAt = null;
        finished();
        this.broadcastState();
        this.drainHeld();
      });
    return true;
  }

  private handable(text: string) {
    const driver = this.driver;
    return Boolean(
      this.turn &&
        driver?.running &&
        driver.steers &&
        driver.steer &&
        !this.approvals.length &&
        !text.trimStart().startsWith('/'),
    );
  }

  private deliver(client: Client, id: string, text: string, when: 'now' | 'idle', from?: PromptSender) {
    const answer = (how: Delivery) => this.send(client, { type: 'delivered', id, how });
    if (this.taken.has(id)) return answer('duplicate');
    this.taken.add(id);
    const message: Held = { text, id, ...(from ? { from } : {}) };
    const sent = from ? fromAgent(from, text) : text;
    const driver = this.driver;
    if (when === 'now' && !this.cancelled && this.handable(sent) && driver?.steer) {
      const mark = randomUUID();
      this.handed.push({ sent, text, id, mark, ...(from ? { from } : {}) });
      answer('handed');
      this.broadcastState();
      void driver
        .steer(sent, mark)
        .catch((error: unknown) => {
          report('could not hand a message to the running turn', error);
          return 'idle' as const;
        })
        .then((taken) => {
          this.unhand(id);
          if (taken === 'idle') this.hold(message);
        });
      return;
    }
    this.hold(message);
    answer(this.held.includes(message) ? 'held' : 'turn');
  }

  private unhand(id: string) {
    const before = this.handed.length;
    this.handed = this.handed.filter((each) => each.id !== id);
    if (this.handed.length !== before) this.broadcastState();
  }

  private hold(message: Held) {
    this.held.push(message);
    this.save({ held: this.held });
    this.broadcastState();
    this.drainHeld();
  }

  private drainHeld() {
    if (this.shuttingDown || this.turn || this.rewinding || this.approvals.length || !this.held.length) return;
    const sender = this.held[0]!.from?.agent;
    let count = 1;
    while (count < this.held.length && this.held[count]!.from?.agent === sender) count++;
    const going = this.held.splice(0, count);
    this.save({ held: this.held });
    const ids = going.flatMap((message) => (message.id === undefined ? [] : [message.id]));
    const text = going.map((message) => message.text).join('\n\n');
    if (!this.begin(null, text, ids, going[0]!.from)) {
      this.held.unshift(...going);
      this.save({ held: this.held });
    }
  }

  private dropHeld() {
    if (!this.held.length) return;
    const dropped = this.held;
    this.held = [];
    this.save({ held: [] });
    const senders = [...new Set(dropped.map((message) => message.from?.name ?? 'the person'))];
    const count = dropped.length === 1 ? 'A message' : `${dropped.length} messages`;
    this.notice(
      'messages_dropped',
      `Stopped. ${count} waiting for the agent ${dropped.length === 1 ? 'was' : 'were'} dropped (from ${senders.join(', ')}).`,
    );
    this.broadcastState();
  }

  private async steer(client: Client, text: string, id?: string) {
    if (this.rewinding) await this.rewinding;
    if (id !== undefined && this.taken.has(id)) return;
    const turn = this.turn;
    if (!turn) return this.prompt(client, text, id);
    const driver = this.driver;
    if (
      !driver?.running ||
      !driver.steers ||
      !driver.steer ||
      this.approvals.length ||
      text.trimStart().startsWith('/')
    )
      return this.refuse(client, 'turn_running');
    const key = id ?? randomUUID();
    const mark = randomUUID();
    if (id !== undefined) this.taken.add(id);
    let taken: 'injected' | 'idle' | 'withdrawn' = 'idle';
    if (!this.cancelled) {
      this.handed.push({ sent: text, text, id: key, mark, ...(id === undefined ? { own: true } : {}) });
      this.broadcastState();
      try {
        taken = await driver.steer(text, mark);
      } catch (error) {
        report('could not hand a message to the running turn', error);
        this.unhand(key);
        if (id !== undefined) this.taken.delete(id);
        return this.refuse(client, 'turn_running');
      }
    }
    this.unhand(key);
    if (taken !== 'idle') return;
    this.hold({ text, ...(id !== undefined ? { id } : {}) });
  }

  private async runTurn(text: string, ids: string[] = [], from?: PromptSender) {
    this.cancelled = false;
    const stopped = this.cancelled;
    const mark = text.trimStart().startsWith('/') ? undefined : randomUUID();
    this.record({
      kind: 'user',
      text,
      ...(ids.length ? { ids } : {}),
      ...(from ? { from } : {}),
      ...(mark ? { mark } : {}),
    });
    this.turnStartedAt = this.record({ kind: 'turn', state: 'started' })?.at ?? new Date().toISOString();
    this.broadcastState();
    let reason = 'error',
      usage: TurnUsage | undefined;
    const typed = text.trimStart();
    const name = typed.startsWith('/') ? (typed.split(/\s/, 1)[0] ?? '') : '';
    const withheld = name ? this.config.runtime.withheldCommands?.[name.slice(1)] : undefined;
    try {
      if (withheld !== undefined) {
        this.record({ kind: 'command', name: name.slice(0, 200), text: withheld });
        reason = 'end_turn';
      } else
        ({ reason, usage } = stopped
          ? { reason: 'cancelled' }
          : await this.drive(from ? fromAgent(from, text) : text, mark));
    } finally {
      this.approvals.length = 0;
      this.standing = null;
      if (!this.shuttingDown) this.record({ kind: 'turn', state: 'ended', reason, ...(usage ? { usage } : {}) });
    }
    if (reason === 'end_turn' && !from) this.followModelCommand(text);
  }

  private followModelCommand(text: string) {
    const named = /^\s*\/model\s+(.+?)\s*$/i.exec(text)?.[1]?.toLowerCase();
    if (!named || !this.models) return;
    const model = this.models.models.find(
      (each) => each.id.toLowerCase() === named || each.name.toLowerCase() === named,
    )?.id;
    if (!model || model === this.saved.model) return;
    this.save({ model });
    this.broadcast(this.modelMessage());
  }

  private async drive(text: string, mark?: string): Promise<{ reason: string; usage?: TurnUsage }> {
    let reason = 'end_turn',
      usage: TurnUsage | undefined;
    this.cancelled = false;
    let sent = false;
    try {
      if (this.starting) await this.starting.catch(() => {});
      if (!this.driver?.running) {
        if (this.everStarted)
          this.notice('agent_stopped', 'The agent stopped. Murmello started it again on the same conversation.');
        await this.startDriver();
      }
      const result = await this.retryingLogin(async () => {
        if (!this.driver?.running) await this.startDriver();
        if (this.cancelled) throw new TurnCancelled();
        sent = true;
        return this.driver!.prompt(text, mark);
      });
      reason = result.stopReason;
      usage = result.usage;
      if (this.saved.resumeAt) this.save({ resumeAt: undefined });
      if (this.driver?.sessionId && this.driver.sessionId !== this.saved.sessionId)
        this.save({ sessionId: this.driver.sessionId });
    } catch (error) {
      reason = error instanceof TurnCancelled ? 'cancelled' : 'error';
      if (this.shuttingDown) {
      } else if (error instanceof TurnCancelled) {
      } else if (error instanceof Error && error.message === 'agent_unavailable')
        this.notice(
          'agent_stopped',
          sent
            ? 'The agent stopped during this turn. Send your message again to continue.'
            : 'The agent couldn’t start in time, so your message wasn’t run. Send it again.',
        );
      else this.failed(error, 'turn');
    }
    return { reason, ...(usage ? { usage } : {}) };
  }

  private answer(client: Client, id: string, option: string | undefined, answers: QuestionAnswers | undefined) {
    const index = this.approvals.findIndex((waiting) => waiting.approval.id === id);
    if (index < 0) return this.refuse(client, this.answered.has(id) ? 'approval_answered' : 'approval_unknown');
    const given = answerOf(this.approvals[index]!.approval, option, answers);
    if (!given) return this.refuse(client, 'invalid_message');
    const { approval, answer } = this.approvals.splice(index, 1)[0]!;
    this.answered.add(id);
    for (const question of approval.questions ?? []) {
      if (question.secret)
        for (const [index, secret] of (given.answers?.[question.id] ?? []).entries())
          this.redactor.add({ [`answer:${id}:${question.id}:${index}`]: secret });
    }
    this.record({
      kind: 'answered',
      id,
      option: given.said,
      by: client.caller ?? client.id,
      ...(given.shown ? { answers: given.shown } : {}),
    });
    this.broadcastState();
    answer(given.option, given.answers);
  }
}
