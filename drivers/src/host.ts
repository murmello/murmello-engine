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
  /** The socket the host serves the conversation on, the person's alone. */
  socket: string;
  /** Where the conversation's log and state are kept: they outlive the host, so a host started again continues it. */
  directory: string;
  /** How many of the latest events a client that has seen none is sent. */
  history?: number;
  driver: DriverConfig;
  /** The runtime the driver speaks to: its refusal without a usable sign-in is said as `runtime_not_signed_in`. */
  runtime: Runtime;
  /** The permission mode the conversation starts in, one of its runtime's; it keeps the one chosen in it. */
  /** The runtime's permission modes, as the engine lists them, and the one the conversation starts in. */
  modes: RuntimeMode[];
  /** The models the installed program offered when the engine asked it, before any session. */
  models?: { id: string; name: string; description?: string | undefined; efforts?: string[] | undefined }[];
  initialMode: string;
  /** The model and effort the agent was made with: said as the conversation's until one is chosen in it, so they show
   *  before its first session says them. */
  initialModel?: string | undefined;
  initialEffort?: string | undefined;
  /** Asks a small model what the agent is working on. None: no task is named. */
  nameTask?: TaskAsk;
  /** Where the runtime's error output goes, a line at a time with its secrets written as their names. */
  runtimeOutput?: (line: string) => void;
};
type Saved = {
  sessionId: string | null;
  last: number;
  /** The permission mode chosen in this conversation: the first start's until one is. */
  mode?: string | undefined;
  /** The model, the effort and fast mode chosen in this conversation. */
  model?: string | undefined;
  effort?: string | undefined;
  fast?: boolean | undefined;
  /** What the agent is working on, as last named (`TaskNamer`): said again after a restart. */
  task?: ConversationTask | null;
  /** The turn (by the number of the event that started it) a host continued by itself after it was cut off: never twice. */
  continued?: number;
  /** The messages waiting for the conversation to be idle (`Held`), oldest first: a host that restarts still has them. */
  held?: Held[];
  /**
   * Where a rewind left the runtime's session (its mark): every start reopens it there, so what the rewind dropped
   * never comes back, until a turn has gone on from there.
   */
  resumeAt?: string | undefined;
};
/**
 * A message waiting for the conversation to be idle: as it was sent, its id when it has one, and the agent that sent it
 * (none: the person, or whoever has the engine's `send`).
 */
type Held = { text: string; id?: string; from?: PromptSender };
/**
 * A message handed to the running turn, until the runtime reads it, takes it back or the turn ends: its line as the
 * runtime is given it (`sent`), as it is logged (`text`), its id (the app's, or with `own` one the host gave it, which is
 * never logged), its mark in the runtime's session, and who it is from.
 */
type Handed = { sent: string; text: string; id: string; mark: string; own?: boolean; from?: PromptSender };
/** A connection to the host; `caller` is who the engine said it relays, written as who answered (`answer`). */
type Client = { id: string; socket: Socket; ready: boolean; buffer: string; caller?: string };

/**
 * What a host takes beyond the first protocol 1 messages, said in its state (`ConversationState.accepts`). `steer` joins
 * them while the runtime that is running is one that takes a message mid-turn.
 */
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
/** How far back in its log a host looks, as it starts, for the ids of the messages it took. */
const idsRemembered = 2_000;
/** A failure that must not take the host down (a full disk, a damaged file): said on stderr, which the engine keeps. */
function report(what: string, error: unknown) {
  console.error(`conversation host: ${what}: ${error instanceof Error ? error.message : String(error)}`);
}
/** Once the socket has taken what was written to it, or has closed. */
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

/** Stop, during a turn's wait to try again. */
class TurnCancelled extends Error {}
/**
 * What makes two permission requests the same request (2e approvals): what they would do, from the driver (`match`).
 * A runtime asked again after a resume uses a new id and its own words, and a title or a command's first line can be
 * shared by a different edit or heredoc. An approval logged without it never matches.
 */
export const approvalKey = (approval: Approval) => approval.match ?? null;
/** The action an approval asks for, in the words the runtime gave it: the command when there is one. */
const actionOf = (approval: Approval) => (approval.detail ?? '').split('\n')[0]?.trim() || approval.title;
/** Told to the runtime when a request it asked before a restart is allowed: directive, or it checks first (probe). */
export const continuation = (action: string) =>
  `Your previous turn was interrupted while waiting for permission to run: ${action}. The person has allowed it. ` +
  'Run exactly that now, without checking anything first, then continue the task.';
const rejecting = new Set<ApprovalOption['kind']>(['reject_once', 'reject_always']);
/**
 * Told to the runtime when the turn it was in was cut off with nothing waiting on the person (its computer restarted,
 * or its own process died) and the host continues it by itself, once: what happened, and to look before it repeats a
 * step, since the one it was in the middle of may or may not have gone through.
 */
export const resumption =
  'Your previous turn was interrupted: the machine it ran on restarted. Continue the task from where you left off. ' +
  'Before you repeat a step, check whether it already happened.';
/** How every `continuation` and the `resumption` begin: prompts the host sends without logging them as the person's. */
const continuationStart = continuation('').slice(0, continuation('').indexOf(':') + 1);
/**
 * What the coding agent is given for a message another agent sent: a line saying who it is from and how to answer, then
 * the message. One on its board is answered with a message back; the Workspace agent has no line back to it, and reads
 * the answer in this conversation. The conversation logs the message alone, with `from`; this line is never logged.
 */
export const fromAgent = (from: PromptSender, text: string) =>
  from.workspace
    ? `[A message from the Workspace agent, which the person uses to direct their agents. It reads what you reply here; you cannot message it back, so answer in your reply.]\n\n${text}`
    : `[A message from ${from.name} (handle: ${from.handle}), another agent on your board. To answer, use your send_message tool with to: "${from.handle}".]\n\n${text}`;
const _hostsOwn = (text: string) =>
  text.startsWith(continuationStart) || text.startsWith(resumption) || text.startsWith(answeredAfterRestartStart);

/**
 * The conversation host: one per agent. It owns the conversation, logs it, and serves any number of clients over a unix
 * socket, so a turn keeps going and an approval keeps waiting while no app is attached, and while the engine restarts.
 */
export class ConversationHost {
  private readonly log: ConversationLog;
  private readonly makeDriver: (config: DriverConfig, on: DriverEvents) => ConversationDriver;
  private server: Server | null = null;
  private driver: ConversationDriver | null = null;
  private readonly clients = new Set<Client>();
  /** The clients being sent the log after their hello: what else they send meanwhile is refused. */
  private readonly replaying = new Set<Client>();
  private saved: Saved = { sessionId: null, last: 0 };
  private turn: Promise<void> | null = null;
  /** When the running turn started, as the `turn` event that started it says: the state says it too. */
  private turnStartedAt: string | null = null;
  /** The agent being started: a prompt waits for it rather than finding it half up. */
  private starting: Promise<void> | null = null;
  /**
   * Approvals waiting, oldest first: the state shows the oldest, each is answered on its own. `carried` marks one a
   * runtime asked before the host restarted: nothing can hear it, so its answer resumes the turn (2e approvals).
   */
  private readonly approvals: {
    approval: Approval;
    answer: (option: string | null, answers?: QuestionAnswers) => void;
    carried?: boolean;
  }[] = [];
  /** An answer given to a carried approval, for the runtime's own repeat of that request: used once, this turn only. */
  private standing: { key: string; kind: ApprovalOption['kind'] } | null = null;
  /** Ends a turn the last host left waiting on an approval (it has no prompt of its own to finish). */
  private endInterrupted: ((reason: string) => void) | null = null;
  /** The turn the last host left cut off with nothing waiting on the person (the number of its start), until it is continued. */
  private cutOff: number | null = null;
  /** That turn's resumed part is running on the agent (an answer allowed it). */
  private resuming = false;
  /**
   * The host is being shut down (a deploy, a restarted service): a turn its agent stops for that is interrupted, not
   * ended, so it's left open in the log for the next host to carry or close (2e approvals; found live, 2026-10-10).
   */
  private shuttingDown = false;
  /** Whether an agent has started in this host's life: only a restart is worth a notice. */
  private everStarted = false;
  private readonly answered = new Set<string>();
  private commands: Command[] = [];
  /** What the runtime last said it offers, sent to each client after its hello. */
  private models: ModelsReport | null = null;
  /** How full the context is, as the runtime last said: sent after each hello too. */
  private context: ContextUsage | null = null;
  /** Names what the agent is working on, when the host was given a way to ask (`nameTask`). */
  private namer: TaskNamer | null = null;
  private readonly redactor: KeyRedactor;
  /** How long a start or turn waits out a login renewal another process holds before trying again. */
  private readonly loginRetryDelay: number;
  /** The turn running now was asked to stop (Stop), so a wait in it ends without trying again. */
  private cancelled = false;
  /**
   * Messages waiting for the conversation to be idle, oldest first, kept in the saved state: what was delivered while it
   * couldn't be taken (`deliver`), and what a turn ended without reading (`steer`). Each goes as a turn once no turn runs
   * and nothing waits on the person, consecutive ones from the same sender together (`drainHeld`).
   */
  private held: Held[] = [];
  /**
   * The ids of the messages this conversation took (`prompt.id`): each is on a `user` event in the log, or with a message
   * the running turn has yet to read. A message whose id is here is not taken twice, so an app that lost its connection
   * sends again what it saw no event for.
   */
  private readonly taken = new Set<string>();
  /**
   * Messages handed to the running turn, oldest first, until the runtime says it read each (its line, by its mark, is
   * then logged as the message's own `text`, with its id and who it is from), it is taken back, or the turn ends: the
   * state lists them (`queued`).
   */
  private handed: Handed[] = [];
  /**
   * What rewinds dropped: the events after `after` and before `before` (the `rewound` event) are no longer part of the
   * conversation. The log keeps them; everything that walks it leaves them out.
   */
  private readonly dropped: { after: number; before: number }[] = [];
  /** A rewind is under way: a message that comes meanwhile waits for it. */
  private rewinding: Promise<void> | null = null;
  private wakeWait: (() => void) | null = null;
  /** The running runtime's error output not yet logged (its last line, unfinished), and how much it has said. */
  private said: { write(text: string): void; end(): void } | null = null;

  constructor(
    private readonly config: HostConfig,
    options: { makeDriver: (config: DriverConfig, on: DriverEvents) => ConversationDriver; loginRetryDelay?: number },
  ) {
    // Claude Code treats its renewal lock as abandoned after 60 s; a little past that, the next try takes it.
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
      // `steer` only once the runtime has started and said it takes one: an app that isn't told keeps the message itself.
      accepts: [...hostAccepts, ...(this.driver?.running && this.driver.steers ? ['steer'] : [])],
    };
  }

  async start() {
    this.saved = { ...this.saved, ...(this.log.readState<Saved>() ?? {}) };
    for (const event of this.eventsSince(0))
      if (event.kind === 'rewound') this.dropped.push({ after: event.after, before: event.n });
    // The messages the hosts before this one took, by their ids: an app may send one of them again after a restart.
    // Those a rewind dropped stay taken: a message is never taken twice, even one the conversation no longer has.
    for (const event of this.log.since(Math.max(0, this.log.last - idsRemembered), idsRemembered)) {
      if (event.kind === 'user') for (const id of event.ids ?? []) this.taken.add(id);
    }
    // What waited when the last host stopped waits still: it goes once whoever follows the conversation says hello.
    this.held = Array.isArray(this.saved.held) ? this.saved.held : [];
    for (const message of this.held) if (message.id !== undefined) this.taken.add(message.id);
    if (this.config.nameTask) {
      // To the clients there, and kept with the state for those that come later and the next host. Never logged.
      this.namer = new TaskNamer(
        this.config.nameTask,
        (task) => {
          this.save({ task });
          this.broadcast({ type: 'task', task });
        },
        readTask(this.saved.task),
      );
    }
    // Before any client can ask: what the last host was in the middle of, read back from the log.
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

  /**
   * A turn the last host never ended (its machine restarted, or its agent died with it) is taken up again here
   * (2e approvals). Approvals it left unanswered wait again, the turn with them, and an answer resumes the turn. With
   * nothing waiting on the person, the turn is continued once by the host itself (`continueCutOff`), and ended, the
   * conversation saying so, only when it is cut off a second time. Answers the last host took are remembered, so a
   * second answer to one is told it was answered, never that it is unknown.
   */
  /** Every event of the log after `since`, read a batch at a time. */
  private *eventsSince(since: number): Generator<ConversationEvent> {
    for (let batch = this.log.since(since); batch.length; batch = this.log.since(batch.at(-1)!.n)) yield* batch;
  }

  /** Whether the event numbered `n` is part of the conversation: no rewind dropped it. */
  private isLive(n: number) {
    return !this.dropped.some((range) => n > range.after && n < range.before);
  }

  /** The event numbered `n`, when the log has it. */
  private eventAt(n: number): ConversationEvent | null {
    const [event] = this.log.since(n - 1, 1);
    return event?.n === n ? event : null;
  }

  private recover() {
    let open: ConversationEvent[] | null = null;
    // The number of the event that started the turn left open: what names that turn, here and to the next host.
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
    // Nothing waits on the person, and this same turn was already continued once after a cut-off: it stops here, said.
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
    // The turn carried over started when the last host logged it, not now.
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
    // Nothing waits on the person: the turn is the host's to continue, once, as soon as whoever follows the conversation
    // says hello (the engine does, as it starts the host).
    if (!waiting.length) this.cutOff = started;
  }

  /**
   * The turn the last host left cut off, continued by this one, once: the runtime resumed in its own session and told
   * what happened (`resumption`), the conversation saying so. A second cut-off of the same turn ends it (`recover`).
   */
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

  /**
   * The person's answer to a request the runtime asked before a restart: no runs nothing, anything else resumes. A
   * question answered resumes with the answer; one skipped, or left for the chat, ends the turn, and the person's next
   * message is a turn of its own.
   */
  private answerCarried(approval: Approval, option: string | null, answers?: QuestionAnswers) {
    const kind = approval.options.find((offered) => offered.id === option)?.kind ?? 'other';
    // One answer settles the interrupted turn: anything else it had waiting the runtime asks again if it still needs it.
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

  // MARK: driver

  /** Starts the agent; a prompt that arrives meanwhile waits for it (`starting`). */
  private startDriver(): Promise<void> {
    const starting = this.retryingLogin(() => this.launchDriver()).finally(() => {
      if (this.starting === starting) this.starting = null;
    });
    this.starting = starting;
    return starting;
  }

  /** One runtime's error output, into `runtimeOutput` a line at a time, redacted, at most `limit` bytes of it. */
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
      // The values the host knows, then anything shaped like a credential (a login the runtime refreshed).
      try {
        out(tokenLike(this.redactor.text(text)).slice(0, 4000));
      } catch {
        /* a log that can't be written loses the line, never the host */
      }
    };
    return {
      write: (text: string) => {
        partial += text;
        for (let index = partial.indexOf('\n'); index >= 0; index = partial.indexOf('\n')) {
          line(partial.slice(0, index));
          partial = partial.slice(index + 1);
        }
        // A line that never ends is said in pieces rather than held without bound, each cut where no key value or token
        // is split in two: half a key would escape redaction; one run of token characters is said whole.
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
        // A message the turn read leaves the state's queue.
        if (read !== entry) this.broadcastState();
      },
      delta: (kind, text) => this.broadcast({ type: 'delta', kind, text }),
      commands: (list) => {
        this.commands = list;
        this.broadcastState();
      },
      // To the clients there now, and kept for those that say hello later. Never logged.
      models: (report) => this.offerModels(report),
      // To the clients there, kept for those that come later. Never logged.
      context: (usage) => {
        this.context = usage;
        this.broadcast({ type: 'usage', context: usage });
      },
      // To the clients there; asked again each time it is wanted, so nothing is kept.
      mcp: (servers) => this.broadcast({ type: 'mcp', servers }),
      // To the clients there, each time a background task starts, ends or is stopped. Never logged.
      tasks: (tasks) => this.broadcast({ type: 'tasks', tasks: this.boundTasks(tasks) }),
      approval: (asked, answer) => {
        const approval = this.redactor.approval(asked);
        // The runtime asking again for what the person allowed before a restart: answered from the log, once.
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
      // Answered by another client of the same live session: it closes here, said as answered there.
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
        // What the agent asked dies with it; a carried approval (asked before a restart) still waits for its answer.
        this.approvals.splice(0, this.approvals.length, ...this.approvals.filter((waiting) => waiting.carried));
        this.broadcastState();
      },
    });
    this.driver = driver;
    try {
      // History is replayed into the log only when the log has none: a resume never duplicates it.
      const { sessionId } = await driver.start(this.saved.sessionId, {
        replay: this.log.last === 0,
        ...(this.saved.resumeAt ? { at: this.saved.resumeAt } : {}),
      });
      this.everStarted = true;
      this.save({ sessionId });
      // The mode chosen in the conversation, when it isn't the one the runtime starts in. One the runtime now refuses is
      // reported, and the first one is then the conversation's again.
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
      // The model and effort chosen in the conversation, applied again as each session starts. One the runtime now
      // refuses is reported, and the first ones are then the conversation's again.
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
      // Known only now that it has started: the clients there are told they may send it a message mid-turn (`accepts`).
      if (driver.steers) this.broadcastState();
    } catch (error) {
      // An agent that is up but won't start a session (one waiting for a login) is stopped, so the next prompt starts it fresh.
      if (this.driver === driver) this.driver = null;
      await driver.stop().catch(() => {});
      throw error;
    }
  }

  /** Kept in memory whatever happens; on disk when it can be, so a restart continues from it. */
  private save(change: Partial<Saved>) {
    this.saved = { ...this.saved, ...change, last: this.log.last };
    try {
      this.log.writeState(this.saved);
    } catch (error) {
      report('could not save its state', error);
    }
  }

  /** The runtime's line for a message it read mid-turn (found by its mark), with the id the message's app gave it. */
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

  /**
   * Logs an event and sends it to every client. An event that can't be logged (a full disk) is said on stderr and not
   * sent: clients number what they've seen by the log, and the conversation goes on without it. Key values in it are
   * written as their names first.
   */
  private record(entry: ConversationEntry): ConversationEvent | null {
    let event: ConversationEvent;
    try {
      event = this.log.append(this.redactor.entry(entry));
    } catch (error) {
      report(`could not log a ${entry.kind} event`, error);
      return null;
    }
    this.broadcast({ type: 'event', event });
    // As logged: key values are their names already.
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

  /**
   * A start or a turn that failed, said: the runtime's refusal without a usable sign-in as `runtime_not_signed_in`, with
   * the runtime (connect runtimes plan, 2026-10-15; the app offers Connect), anything else as `agent_failed` in its words.
   */
  private failed(error: unknown, during: 'start' | 'turn' = 'start') {
    const runtime = this.config.runtime;
    if (runtime.signedOut(error)) {
      // What it said goes to the runtime's own log only: a refusal can name the person's account.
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

  /**
   * Runs `attempt`, and once more after the wait when it fails because another of the agent's processes holds its login
   * renewal (Claude Code's OAuth refresh lock): one killed mid-renewal leaves the lock behind until it lapses. Stop during
   * the wait ends it without trying again.
   */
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

  // MARK: clients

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
  /** The conversation's mode: the one chosen in it while its runtime has it, else the first. */
  private get mode(): string {
    const chosen = this.saved.mode;
    return chosen && this.config.modes.some((each) => each.id === chosen) ? chosen : this.config.initialMode;
  }
  private modeMessage(): HostMessage {
    return { type: 'mode', mode: this.mode, modes: this.config.modes };
  }
  /**
   * A mode chosen in the chat box (2026-11-15): kept for the conversation, the running runtime told at once (each says when
   * it takes effect: Claude Code at once), and said to every client. One its runtime
   * doesn't have, or that the runtime refuses, is refused `mode_invalid`, and the mode stays what it was.
   */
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
  /** The conversation's model and effort, and the efforts it offers: the chosen ones, else what the runtime runs. */
  private modelMessage(): HostMessage {
    return {
      type: 'model',
      // Chosen in the conversation; else, before its first session says its own, the one it was made with.
      model: this.saved.model ?? (this.driver ? undefined : this.config.initialModel) ?? this.models?.current ?? null,
      effort: this.saved.effort ?? this.driver?.effort?.() ?? this.config.initialEffort ?? null,
      // The session's own, once it runs; before, those its model's listing says, so one can be chosen before the first
      // turn; else the runtime's.
      efforts: this.driver?.efforts?.()?.length ? this.driver.efforts() : this.startingEfforts(),
      // Said only where its runtime has it: chosen in the conversation, else as the runtime runs.
      fast: this.driver?.fast ? (this.saved.fast ?? this.driver.fast()) : null,
    };
  }
  /**
   * A model or an effort chosen in the chat box (2026-11-16): kept for the conversation, the running runtime told at once
   * (for its next turn), and said to every client. A model it doesn't offer, or one it refuses, is refused `model_invalid`.
   */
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
  /** The efforts of the model chosen (or the first), as its listing says them, named as the runtime names them. */
  private startingEfforts(): { id: string; name: string }[] {
    const named = this.config.runtime.efforts ?? [];
    const listed = this.models ?? this.startingModels();
    const chosen = this.saved.model ?? this.config.initialModel ?? listed?.current;
    const ids = listed?.models.find((each) => each.id === chosen)?.efforts;
    if (!ids?.length) return named;
    return ids.map((id) => named.find((each) => each.id === id) ?? { id, name: id });
  }
  /** What the installed program offered when the engine asked it, else the runtime's own list, until its session says
   *  what it offers; none chosen is the first. */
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
    // What it runs, and the efforts it offers, may be known only now.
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
    // Mid-replay, a hello again would interleave a second replay with the first; anything else isn't taken before ready.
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
      // A hello again starts over: nothing is broadcast to the client until its replay has caught up.
      client.ready = false;
      const state = this.state;
      this.send(client, { type: 'state', state });
      // A client that has seen nothing gets the latest window; one that has seen part gets everything after it.
      let after = message.since === 0 ? Math.max(0, this.log.last - (this.config.history ?? 500)) : message.since;
      // A batch at a time, waiting for the socket to take each before the next. Nothing is broadcast to the client
      // meanwhile, so each batch is read from the log after the last event sent: what was logged during a wait comes
      // with the next one. The read that finds nothing more and everything after it run with no wait between them,
      // so no event is logged after that read and before the client is ready.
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
      // What was broadcast while the client waited is in a state message of its own, when the state changed.
      const now = this.state;
      if (JSON.stringify(now) !== JSON.stringify(state)) this.send(client, { type: 'state', state: now });
      // Then the reply and thought streamed so far, whole, even when there are none: what streams next
      // continues them, so a client that joins mid-reply never shows a reply's middle as all of it.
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
      // Whoever follows the conversation is here: the turn the last host left cut off is continued now, and what the
      // last host held goes once the conversation is idle.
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
        // Answered through the driver's `context`, which says it to every client; nothing when no session is open.
        void this.driver?.contextParts?.();
        return;
      case 'mcp':
        // Answered through the driver's `mcp`, to every client; nothing when no session is open.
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

  /** The runtime running, started for what a client asks when it isn't (as `list-models` starts it): whether it is. */
  private async running(): Promise<ConversationDriver | null> {
    if (this.starting) await this.starting.catch(() => {});
    if (!this.driver?.running)
      await this.startDriver().catch((error) => report('could not start the agent for what a client asked', error));
    return this.driver?.running ? this.driver : null;
  }

  /** At most 100 tasks, their words redacted: what the runtime ran may have printed a key. */
  private boundTasks(tasks: Awaited<ReturnType<NonNullable<ConversationDriver['tasks']>>>) {
    return tasks.slice(0, 100).map((task) => ({
      ...task,
      title: this.redactor.text(task.title).slice(0, 300),
      ...(task.output !== undefined ? { output: this.redactor.text(task.output).slice(-4000) } : {}),
    }));
  }

  /**
   * What one of the runtime's dialogs shows (`panel`), to the asking connection only and never logged, its words
   * redacted and bounded; refused `panel_unavailable` when the runtime can't say it.
   */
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

  /**
   * One of the session's MCP servers reconnected, enabled or disabled (`mcp.act`): then the fresh list, to every client
   * there. A failure is refused `mcp_failed`, with the runtime's words.
   */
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

  /**
   * A side question (`aside`): answered apart from the conversation, to the asking connection only, while a turn runs or
   * with none; nothing is logged. Refused `aside_unavailable` when it can't be answered.
   */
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

  /** What runs in the background of the session (`tasks`), to the asking connection: none while the runtime isn't running. */
  private async listTasks(client: Client) {
    const driver = this.driver;
    const tasks = driver?.running && driver.tasks ? await driver.tasks().catch(() => []) : [];
    this.send(client, { type: 'tasks', tasks: this.boundTasks(tasks) });
  }

  /** A background task stopped (`task.stop`), then the fresh list; refused `task_failed`. */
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
    // The fresh list to the asking connection; every app there is told again as the runtime says the task stopped.
    await this.listTasks(client);
  }

  /**
   * Takes back a message handed to the running turn before the turn reads it (`unqueue`): the runtime drops it from its
   * queue, it leaves the state's queue and the ids taken, and nothing is logged. The asking connection alone is
   * answered (`unqueued`): not withdrawn when the turn already read it, or it isn't known.
   */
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

  /**
   * The running turn makes way for a message handed to it (`send-now`), as the runtime's own Send now does: nothing is
   * cancelled or dropped, and the message's line follows as the turn goes on under it. Not while an approval waits:
   * the approval is answered first.
   */
  private sendNow(id: string) {
    const message = this.handed.find((each) => each.id === id);
    const driver = this.driver;
    if (!message || !this.turn || this.cancelled || this.approvals.length || !driver?.running || !driver.sendNow)
      return;
    void driver.sendNow(message.mark).catch((error) => report('could not send a message now', error));
  }

  /**
   * Takes the conversation back to just before the `user` event numbered `event` (`rewind`), its files too with
   * `files`: the runtime's session is reopened at the point before that message, and a `rewound` entry says which events
   * are no longer part of the conversation. Every start from here reopens the session at that point (`resumeAt`) until
   * a turn has gone on from it. Only with no turn running and nothing waiting on the person.
   */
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
      // Kept before the entry is logged, so a host that stops in between never reopens what the rewind dropped. Back at
      // the first message, the session starts anew: none is kept until a turn makes one.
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

  /**
   * A copy of the conversation for a new agent (the engine's `fork`), up to and including a `message` event, or up to
   * just before a `user` event, whose text comes back as the new agent's draft. The runtime forks its session at that
   * point, and the copy is written into `directory` as a conversation of its own (`writeFork`). May be asked while a
   * turn runs. Answered on the asking connection: `forked`, or `refused` with why.
   */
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

  /**
   * Writes the conversation up to the event numbered `upTo` into `directory`, as a conversation a host opens idle: the
   * events still part of it (no `rewound` entry, nothing a rewind dropped), numbered from 1 and timed as they were,
   * each mark as the fork's session knows it (left out where it has none). What was under way at the cut is closed as
   * the copy ends: a tool still running failed, a subagent stopped, an approval left unanswered, and the turn ended
   * `interrupted`. Its state holds the fork's session and this conversation's mode, model, effort and fast mode. Null
   * when the folder already holds a conversation.
   */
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

  /**
   * What the runtime offers now (the engine's `list-models`): a running one is asked again; one that isn't is started, as
   * the first prompt would start it, and says them as it starts. A start that fails is said on stderr only (the next
   * prompt starts it again, and says why then). What is said is sent to every client.
   */
  private async listModels() {
    if (this.starting) await this.starting.catch(() => {});
    if (this.driver?.running) {
      const said = await this.driver.models?.().catch(() => null);
      if (said) this.offerModels(said);
      return;
    }
    await this.startDriver().catch((error) => report('could not start the agent to list its models', error));
  }

  /**
   * Stops the running turn, as a client's Stop does, saying why when it is given; between turns it does nothing but
   * drop what is held. What waits for the conversation to be idle is dropped, and the conversation says so.
   */
  async cancel(notice?: string) {
    this.dropHeld();
    // A turn the last host left waiting, with nothing of it running yet: Stop ends it.
    if (this.endInterrupted && this.approvals.some((waiting) => waiting.carried)) {
      if (notice) this.notice('agent_stopped', notice);
      this.endInterrupted('cancelled');
      return;
    }
    if (this.turn) {
      if (notice) this.notice('agent_stopped', notice);
      this.cancelled = true;
      this.wakeWait?.();
      // An answer from before a restart never runs after Stop.
      this.standing = null;
    }
    await this.driver?.cancel();
  }

  private async prompt(client: Client, text: string, id?: string) {
    // A rewind under way: the message goes once the conversation is where the rewind takes it.
    if (this.rewinding) await this.rewinding;
    // Sent again by an app that lost its connection before it saw the message's event: taken already, and its event
    // is in the log for that app to read. Nothing is said, least of all `turn_running` for the turn it started itself.
    if (id !== undefined && this.taken.has(id)) return;
    this.begin(client, text, id === undefined ? [] : [id]);
  }

  /**
   * A turn for `text`, which is the messages with `ids`, from `from` when another agent sent them: whether it started.
   * Refused (and not started) while a turn runs. Once it ends, what is held goes.
   */
  private begin(client: Client | null, text: string, ids: string[], from?: PromptSender): boolean {
    if (this.turn || this.rewinding) {
      if (client) this.refuse(client, 'turn_running');
      return false;
    }
    // Taken from here: the same message arriving again before its event is logged starts nothing either.
    for (const id of ids) this.taken.add(id);
    // Marked running before the turn says anything, so its first state already says so.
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

  /** Whether a message could be handed to the running turn now, as `steer` hands one. */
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

  /**
   * A message the engine delivers (`sendMessage`, `sendAsAgent`): never refused for a turn running, and answered at once
   * on its connection with what became of it (`Delivery`). Handed to the running turn when `when` is `now` and it can
   * be, as a steer is; else held until the conversation is idle, which, when it is idle now, is at once.
   */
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
      // Read by the turn: its line, said before the runtime answered, took the id and sender with it. Taken back: gone.
      // Not read, or not handed after all: it waits for the conversation to be idle.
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

  /** A handed message is no longer the turn's to read: it leaves the state's queue. */
  private unhand(id: string) {
    const before = this.handed.length;
    this.handed = this.handed.filter((each) => each.id !== id);
    if (this.handed.length !== before) this.broadcastState();
  }

  /** A message kept until the conversation is idle, and sent at once when it is idle now. */
  private hold(message: Held) {
    this.held.push(message);
    this.save({ held: this.held });
    this.broadcastState();
    this.drainHeld();
  }

  /**
   * With no turn running and nothing waiting on the person, the oldest held message goes as a turn, with those after
   * it from the same sender (the person's, or one agent's) joined to it, as messages read together are. The next sender's
   * go when that turn ends.
   */
  private drainHeld() {
    // A host shutting down leaves them held, for the next one: the turn its agent stops for that ends here too.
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

  /** Stop: the held messages dropped, and the conversation says how many and whose, so none disappears unsaid. */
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

  /**
   * A message for the turn that is running (2026-11-11), as typing into the runtime's own terminal mid-turn is: the
   * runtime reads it at its next step, and the driver says the person's line where it was read. With no turn running it
   * is a prompt. It stays with the client (`turn_running`, as a prompt mid-turn is refused) when it can't be handed over:
   * the runtime takes none, an approval is waiting for its answer, or it is a command (those are a turn of their own).
   * One the turn ended without reading — stopped first, or already over — is never dropped: it is held, and goes as the
   * next turn with what else is held (`drainHeld`).
   */
  private async steer(client: Client, text: string, id?: string) {
    if (this.rewinding) await this.rewinding;
    // As a prompt sent again is: taken already.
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
    // Its id and mark are known before the runtime is asked, which may say its line for the message before it
    // answers; taken back when the message stays with the app after all. One sent without an id is given one of the
    // host's, so the state can list it.
    const key = id ?? randomUUID();
    const mark = randomUUID();
    if (id !== undefined) this.taken.add(id);
    // Stop was pressed: nothing more is handed to a turn that is ending.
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
    // Read by the turn: its line, said before the runtime answered, took the id with it. Taken back: gone, unsaid.
    this.unhand(key);
    if (taken !== 'idle') return;
    // Not read by this turn: it is held, and its id goes on the event of the turn it becomes.
    this.hold({ text, ...(id !== undefined ? { id } : {}) });
  }

  private async runTurn(text: string, ids: string[] = [], from?: PromptSender) {
    this.cancelled = false;
    const stopped = this.cancelled;
    // Its id in the runtime's session, where it can be rewound or forked from; none for a command, which isn't a message
    // of the session's.
    const mark = text.trimStart().startsWith('/') ? undefined : randomUUID();
    this.record({
      kind: 'user',
      text,
      ...(ids.length ? { ids } : {}),
      ...(from ? { from } : {}),
      ...(mark ? { mark } : {}),
    });
    // The event's own time, so the state and the log say the same start; now, where the event couldn't be logged.
    this.turnStartedAt = this.record({ kind: 'turn', state: 'started' })?.at ?? new Date().toISOString();
    this.broadcastState();
    let reason = 'error',
      usage: TurnUsage | undefined;
    // One of the runtime's commands the conversation never sends it: said in its place, and the runtime never called.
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

  /**
   * The runtime's own `/model <name>` typed in the chat, once its turn ended as it should: when the runtime offers that
   * model, by its id or its name, the conversation keeps it as if it were chosen in the chat box, and every client is
   * told. The runtime made the switch itself; any other `/model` (none named, or one it doesn't offer) is its own.
   */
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

  /**
   * Sends `text` to the agent, starting it when it isn't running, and says why when it can't: the turn's reason, and what
   * it spent where the driver says.
   */
  private async drive(text: string, mark?: string): Promise<{ reason: string; usage?: TurnUsage }> {
    let reason = 'end_turn',
      usage: TurnUsage | undefined;
    this.cancelled = false;
    // Whether the message reached the runtime: a runtime gone before then never ran it (it couldn't start).
    let sent = false;
    try {
      if (this.starting) await this.starting.catch(() => {});
      if (!this.driver?.running) {
        // A first start is no news; a restart is.
        if (this.everStarted)
          this.notice('agent_stopped', 'The agent stopped. Murmello started it again on the same conversation.');
        await this.startDriver();
      }
      const result = await this.retryingLogin(async () => {
        if (!this.driver?.running) await this.startDriver();
        // Stop while the agent was starting: nothing is sent: a resumed turn would run the allowed action.
        if (this.cancelled) throw new TurnCancelled();
        sent = true;
        return this.driver!.prompt(text, mark);
      });
      reason = result.stopReason;
      usage = result.usage;
      // A turn went on from where a rewind left the session: its own line is what the session reopens from now.
      if (this.saved.resumeAt) this.save({ resumeAt: undefined });
      if (this.driver?.sessionId && this.driver.sessionId !== this.saved.sessionId)
        this.save({ sessionId: this.driver.sessionId });
    } catch (error) {
      reason = error instanceof TurnCancelled ? 'cancelled' : 'error';
      if (this.shuttingDown) {
        /* stopped for the shutdown: the next host says what became of the turn */
      } else if (error instanceof TurnCancelled) {
        /* Stop during the wait: nothing more to say. */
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

  /**
   * The first answer to an approval that waits wins. `by` names who answered (the caller the engine said, else the
   * connection), and the event's `at` when: one of its options, or an answer to each of its questions (`answerOf`).
   * What is logged of answered questions is their answers by question, without any secret one's.
   */
  private answer(client: Client, id: string, option: string | undefined, answers: QuestionAnswers | undefined) {
    const index = this.approvals.findIndex((waiting) => waiting.approval.id === id);
    if (index < 0) return this.refuse(client, this.answered.has(id) ? 'approval_answered' : 'approval_unknown');
    const given = answerOf(this.approvals[index]!.approval, option, answers);
    if (!given) return this.refuse(client, 'invalid_message');
    const { approval, answer } = this.approvals.splice(index, 1)[0]!;
    this.answered.add(id);
    // A secret answered is kept out of everything the conversation says from here on, wherever the agent repeats it.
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
