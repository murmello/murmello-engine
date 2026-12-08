import type { QuestionAnswers } from '@murmello/contract';
import type {
  Approval,
  BackgroundTask,
  Command,
  ConversationEntry,
  McpAct,
  McpServer,
  ModelsReport,
  PanelName,
  PanelSection,
  TurnUsage,
} from './protocol.js';
import type { ContextUsage } from './usage.js';

/**
 * What a conversation host needs of a driver: one per coding agent, each speaking that agent's own protocol (Claude
 * Code's Agent SDK) and saying what happens as the conversation's entries.
 */
type DriverBase = {
  /** `cwd` is the session's folder, which the runtime is told and its terminal opens in. */
  argv: string[];
  environment: Record<string, string>;
  cwd: string;
  /**
   * Where the process is started, when not `cwd` (a launcher that must not look the folder
   * shared folder up, so it starts the runtime from `/` and the runtime's own launcher goes into `cwd` as the agent.
   */
  spawnCwd?: string;
  agent: { id: string; name: string; modes: { auto?: string; ask?: string } | null };
  /** Key name → value : in memory only, never in an event. */
  keys: Readonly<Record<string, string>>;
};
/** A choice a session offers (its model, effort or mode), as a driver lists them to make the first start's choices. */
export type SessionConfigOption = {
  id: string;
  name: string;
  category: 'model' | 'thought_level' | 'mode';
  type: 'select';
  currentValue: string;
  options: { value: string; name: string; description?: string | null }[];
};
/** Which of the choices a session offers to make as it opens: the first start's model, effort and mode. */
export type SessionSetup = {
  choices(offered: readonly SessionConfigOption[]): {
    calls: { configId: string; value: string }[];
    warnings: string[];
  };
};
export type DriverConfig = DriverBase & { setup: SessionSetup };
export type DriverEvents = {
  event(entry: ConversationEntry): void;
  delta(kind: 'message' | 'thought', text: string): void;
  commands(list: Command[]): void;
  /** `answer(null)` cancels it. One that asks questions is answered `questionsAnswered` with their `answers` (questions.ts). */
  approval(approval: Approval, answer: (option: string | null, answers?: QuestionAnswers) => void): void;
  /** `signal`: what killed it, when a signal did (a SIGSEGV or SIGILL says its machine is unhealthy). */
  exited(code: number | null, signal?: NodeJS.Signals | null): void;
  /** An approval another client answered (another client of the same live session, where the runtime has them): it no longer waits here. */
  settled?(id: string): void;
  /**
   * What the runtime wrote to its error output, as it came (4f open item A): the host logs it, its secrets redacted. Only
   * its last 4 KB were kept before, in memory, so a runtime that hung said nothing anyone could read.
   */
  output?(text: string): void;
  /** The models the runtime offers, once per start (a new or reopened session), when it says them. */
  models?(report: ModelsReport): void;
  /** How full its context is, each time the runtime says (2026-11-07). */
  context?(usage: ContextUsage): void;
  /** Its session's MCP servers and how each is, when asked (`mcpServers`). */
  mcp?(servers: McpServer[]): void;
  /** What runs in the background of its session, each time a task starts, ends or is stopped (`tasks`). */
  tasks?(tasks: BackgroundTask[]): void;
};
/**
 * `at`: the session is reopened only up to and including this point of it (a mark), what came after left out: where
 * a rewind took it, until a turn has gone on from there.
 */
export type StartOptions = { replay?: boolean; history?: boolean; at?: string };
/**
 * What a rewind did: its files (`restored`, `kept`, or `unavailable` when they were asked back and couldn't be), how
 * many went back, and where the session now ends (`at`, the mark it was reopened at; null when it starts anew).
 */
export type Rewound = { files: 'restored' | 'kept' | 'unavailable'; changed?: number; at: string | null };
/** A fork of the session: its id (null when nothing is kept, and the copy starts a session of its own), and each mark of
 *  the source up to the cut as the fork knows it. */
export type Forked = { sessionId: string | null; marks: Record<string, string> };
/** How a turn ended, and what it spent where the runtime says (bounded: usage.ts's `turnUsage`), for its `turn` entry. */
export type PromptResult = { stopReason: string; usage?: TurnUsage };
/** What the host needs of a driver, so a test can stand one in. */
export interface ConversationDriver {
  /**
   * `replay`: a reopened session's earlier conversation is said as events (an empty log). `history`: it is returned as
   * `history` instead, for the host to log what it doesn't have (the turns typed in the runtime's own terminal).
   */
  start(
    sessionId: string | null,
    options?: StartOptions,
  ): Promise<{ sessionId: string; resumed: boolean; history?: ConversationEntry[] }>;
  /** `mark`: the id the message has in the runtime's session from now on (a uuid), when the host gives it one. */
  prompt(text: string, mark?: string): Promise<PromptResult>;
  cancel(): Promise<void>;
  stop(): Promise<void>;
  readonly sessionId: string | null;
  readonly running: boolean;
  /** The runtime's process while it runs. */
  readonly pid?: number | null;
  /** The reply and thought streamed so far and not yet landed as events: what a client that joins now has missed. */
  readonly inProgress: { message: string; thought: string };
  /** What the runtime offers now, asked again (`list-models`); null when it can't say. Not reported through `on`. */
  models?(): Promise<ModelsReport | null>;
  /**
   * The conversation's permission mode (2026-11-15), one of the ids the engine lists for its runtime: for the turns from now
   * on, the running one included where the runtime can. Throws when the runtime refuses it.
   */
  setMode?(mode: string): Promise<void>;
  /** The conversation's model and effort (2026-11-16), for its turns from now on. Throws when the runtime refuses one. */
  setModel?(choice: { model?: string; effort?: string; fast?: boolean }): Promise<void>;
  /** What fills its context, as the runtime says it, reported through `on.context`; nothing where it can't say. */
  contextParts?(): Promise<void>;
  /** Its session's MCP servers, reported through `on.mcp`; nothing where the runtime can't say. */
  mcpServers?(): Promise<void>;
  /** Reconnects, enables or disables one of its session's MCP servers. Rejects, in the runtime's words, when it can't. */
  mcpAct?(server: string, act: McpAct): Promise<void>;
  /** What one of the runtime's own dialogs shows (`panel`), as sections of plain lines. Rejects when it can't say. */
  panel?(name: PanelName): Promise<PanelSection[]>;
  /** A side question about the conversation, answered apart from it and leaving it as it was: the answer, as Markdown,
   *  or null when it has none. Rejects when it can't be asked. */
  aside?(text: string): Promise<string | null>;
  /** What runs in the background of its session, and what ran there, the newest first. */
  tasks?(): Promise<BackgroundTask[]>;
  /** Stops a background task by its id; the fresh list then goes through `on.tasks`. Rejects when it can't. */
  stopTask?(id: string): Promise<void>;
  /** Whether it answers in fast mode; null where it has none. */
  fast?(): boolean | null;
  /** The efforts its model offers now, and the one in use; none where it says none. */
  efforts?(): { id: string; name: string }[];
  effort?(): string | null;
  /** Whether the runtime takes a message for the turn that is running (2026-11-11): known once it has started. */
  readonly steers?: boolean;
  /**
   * Hands `text` to the turn that is running, for the runtime to read at its next step, and answers once it is known
   * what became of it, which can be as long as the step it waits behind. `injected`: the runtime read it, and the driver
   * said the person's line itself (a `user` event) where it reads in the conversation: after what was streamed before
   * it. `idle`: the turn ended without reading it (or none was running) and nothing was said: the message is still the
   * host's to send. `withdrawn`: taken back before it was read (`withdraw`), and nothing was said. Rejects when it
   * couldn't be handed over at all. `mark`: the message's id in the session, as for `prompt`.
   */
  steer?(text: string, mark?: string): Promise<'injected' | 'idle' | 'withdrawn'>;
  /** Takes back a message handed to the running turn (by its mark) that it hasn't read: whether it was. */
  withdraw?(mark: string): Promise<boolean>;
  /** The running turn makes way for a message handed to it (by its mark), which then runs; nothing is cancelled. */
  sendNow?(mark: string): Promise<void>;
  /**
   * Takes the session back to just before the person's message with `mark`, reopened there, and its files back to
   * what they were when it was sent with `files`. Rejects when the session can't go back there.
   */
  rewind?(mark: string, files: boolean): Promise<Rewound>;
  /**
   * A new session holding this one up to `mark`, or, `before`, up to the point just before it (a person's message).
   * Rejects when it can't be made.
   */
  fork?(mark: string, before: boolean): Promise<Forked>;
}
