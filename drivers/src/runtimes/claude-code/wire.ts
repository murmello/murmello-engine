/**
 * Between the Claude driver (claude-driver.ts) and the child that runs Claude Code's Agent SDK as the runtime's user
 * (claude-child.ts): one JSON object a line each way. The child passes the SDK's own messages through as they
 * come (`message`) and asks what only the driver can answer (`ask`: a tool call that needs the person's yes); the driver
 * sends the person's words and the session's controls. Nothing is translated on the way.
 */

/** What the driver uses of the SDK, typed here as the SDK is loaded at run time (it is Anthropic's, not ours to bundle). */
export type ClaudeSdk = {
  query(params: { prompt: AsyncIterable<SdkUserMessage>; options: Record<string, unknown> }): SdkQuery;
  getSessionMessages?(sessionId: string, options?: { dir?: string }): Promise<SdkStoredMessage[]>;
  /** A copy of a session up to and including one of its messages, every message with a new uuid. */
  forkSession?(sessionId: string, options?: { dir?: string; upToMessageId?: string }): Promise<{ sessionId: string }>;
  /** What a session's own file says of it. `customTitle`: its title, the person's or the one Claude Code wrote for it. */
  getSessionInfo?(
    sessionId: string,
    options?: { dir?: string },
  ): Promise<{ customTitle?: string; firstPrompt?: string } | undefined>;
  /** Gives a session a title, as `/rename` does. */
  renameSession?(sessionId: string, title: string, options?: { dir?: string }): Promise<void>;
};
export type SdkUserMessage = {
  type: 'user';
  message: { role: 'user'; content: string | { type: 'text'; text: string }[] };
  parent_tool_use_id: null;
  uuid: string;
  priority?: 'now' | 'next' | 'later';
};
export type SdkQuery = AsyncIterable<SdkMessage> & {
  /** `cancelQueued`: what waits in Claude Code's queue is dropped too; the receipt names it. */
  interrupt(options?: {
    cancelQueued?: boolean;
  }): Promise<{ still_queued?: string[]; cancelled?: string[] } | undefined>;
  setModel(model?: string): Promise<void>;
  setPermissionMode(mode: string): Promise<void>;
  applyFlagSettings?(settings: Record<string, unknown>): Promise<void>;
  /** What fills the context, by category, as `/context` shows it. */
  getContextUsage?(options?: { detail?: 'summary' | 'full' }): Promise<SdkContextUsage>;
  /** The session's MCP servers and how each is, as `/mcp` shows them. */
  mcpServerStatus?(): Promise<SdkMcpStatus[]>;
  reconnectMcpServer?(name: string): Promise<void>;
  toggleMcpServer?(name: string, enabled: boolean): Promise<void>;
  /** Sets the servers the session has beyond its settings' own: those set before, and the in-process ones, are
   *  replaced by these. */
  setMcpServers?(servers: Record<string, unknown>): Promise<unknown>;
  initializationResult(): Promise<{
    commands?: SdkCommand[];
    models?: SdkModel[];
    account?: SdkAccount;
    output_style?: string;
    available_output_styles?: string[];
  }>;
  close(): void;
  /** The session's files as they were when one of its user messages was sent (`enableFileCheckpointing`). */
  rewindFiles?(
    userMessageId: string,
    options?: { dryRun?: boolean },
  ): Promise<{ canRewind: boolean; error?: string; filesChanged?: string[] }>;
  /**
   * Not declared by the SDK, and present in the releases that have them: a message still in Claude Code's queue
   * dropped (false once it was taken in), and Claude Code's own Send now for one (the running turn makes way for it).
   */
  cancelAsyncMessage?(uuid: string): Promise<boolean>;
  sendQueuedNow?(uuid: string): Promise<'nothing_waiting' | 'delivering' | 'stopped' | undefined>;
  /**
   * Not declared by the SDK either, each present in the releases that have it: what Claude Code's own dialogs show
   * (`panel`), and its MCP servers with how each is reached (`/mcp`). Their answers are read as untrusted shapes.
   */
  getMcpStatus?(): Promise<{ mcpServers?: SdkMcpStatus[] }>;
  usage_EXPERIMENTAL_MAY_CHANGE_DO_NOT_RELY_ON_THIS_API_YET?(options?: { skipBehaviors?: boolean }): Promise<unknown>;
  getStatus?(): Promise<unknown>;
  getMemoryDialog?(): Promise<unknown>;
  getHooksListing?(): Promise<unknown>;
  getSkillsDialog?(): Promise<unknown>;
  listPermissionRules?(): Promise<unknown>;
  getSandboxDialog?(): Promise<unknown>;
  reloadPlugins?(options?: { holdOnCacheImpact?: boolean; refuseIfBusy?: boolean }): Promise<unknown>;
  /** A side question, answered from the session as it is without adding to it; null where it has no answer. */
  askSideQuestion?(question: string): Promise<{ response?: string } | null>;
  /** The end of a background shell task's output (its last 8 KiB). */
  getTaskOutput?(taskId: string): Promise<{ output?: string }>;
  stopTask?(taskId: string): Promise<void>;
};
/** What fills a session's context (`getContextUsage`), as much of it as is used here. */
export type SdkContextUsage = {
  totalTokens?: number;
  rawMaxTokens?: number;
  categories?: { name?: string; tokens?: number; kind?: string }[];
  memoryFiles?: { path?: string; tokens?: number }[];
  mcpTools?: { serverName?: string; tokens?: number; isLoaded?: boolean }[];
  skills?: { name?: string; tokens?: number }[] | { [key: string]: unknown };
};
/** One of the session's MCP servers (`mcpServerStatus`), as much of it as is used here. */
export type SdkMcpStatus = {
  name?: string;
  status?: string;
  serverInfo?: { name?: string; version?: string };
  error?: string;
  tools?: unknown[];
  config?: { type?: string };
  transport?: string;
  scope?: string;
  source?: string;
};
/** How Claude Code is signed in, as its SDK says it (`AccountInfo`). */
export type SdkAccount = { subscriptionType?: string; apiKeySource?: string; apiProvider?: string };

/** Whether its tokens are paid for one by one, so the cost Claude Code works out for a turn is what it costs: an API key,
 *  or a cloud that bills by the token. On a subscription (a claude.ai sign-in) the cost it works out is at API prices and
 *  isn't charged, and where it can't be told the cost is left out rather than shown wrongly. */
export function billedByToken(account: SdkAccount | undefined): boolean {
  if (!account || account.subscriptionType) return false;
  if (account.apiKeySource && account.apiKeySource !== 'none') return true;
  return account.apiProvider !== undefined && account.apiProvider !== 'firstParty' && account.apiProvider !== 'gateway';
}

export type SdkMessage = { type: string; subtype?: string; parent_tool_use_id?: string | null; [key: string]: unknown };
export type SdkStoredMessage = { type: string; message: unknown; parent_tool_use_id?: string | null; uuid?: string };
export type SdkCommand = {
  name: string;
  description: string;
  argumentHint?: string;
  /** Not declared by the SDK: whether it is Claude Code's own, and the other names it answers to. */
  builtin?: boolean;
  aliases?: string[];
};
export type SdkModel = { value: string; displayName: string; description: string; supportedEffortLevels?: string[] };

/** The driver's requests. `rid` pairs a request with its `done`. */
export type ToClaude =
  /** A session: Claude Code's own by `session`, reopened (`resume`, up to and including `at` when given) or new. */
  | { op: 'open'; session: string; cwd: string; resume: boolean; at?: string }
  /** The person's words, into Claude Code's own queue (read between two tool rounds, as in its terminal). */
  | { op: 'prompt'; uuid: string; text: string }
  /** Stop: the turn running, and everything waiting in the queue. */
  | { op: 'interrupt'; rid: number }
  | { op: 'set'; rid: number; what: 'model' | 'effort' | 'mode' | 'fast'; value: string }
  /**
   * The person's answer to an `ask`; `stopped` when the turn was stopped instead. `input`: the tool's input as the
   * person completed it (a question's, with their answers), run in place of what was asked. `message`: what the tool is
   * told when it isn't allowed, where that says more than that the person declined.
   */
  | {
      op: 'answer';
      id: string;
      allow: boolean;
      always?: boolean;
      stopped?: boolean;
      input?: Record<string, unknown>;
      message?: string;
    }
  /** The session's messages as stored, to say the earlier conversation again. */
  | { op: 'history'; rid: number }
  /** What fills the context: answered with `done` and `context`. */
  | { op: 'context'; rid: number; detail: 'summary' | 'full' }
  /** The MCP servers: answered with `done` and `mcp`. */
  | { op: 'mcp'; rid: number }
  /** One MCP server reconnected, enabled or disabled: answered with `done`, `error` in Claude Code's words. */
  | { op: 'mcp-act'; rid: number; server: string; act: 'reconnect' | 'enable' | 'disable' }
  /** What one of Claude Code's dialogs shows: answered with `done` and `panel`, its answer as Claude Code gave it. */
  | { op: 'panel'; rid: number; name: string }
  /** A side question: answered with `done` and `aside` (null when Claude Code has no answer). */
  | { op: 'aside'; rid: number; text: string }
  /** The end of each of these background shell tasks' output: answered with `done` and `outputs`, by task id. */
  | { op: 'task-output'; rid: number; ids: string[] }
  /** A background task stopped: answered with `done`, `error` in Claude Code's words. */
  | { op: 'task-stop'; rid: number; id: string }
  /** A message still in the queue taken out: answered with `withdrawn`. */
  | { op: 'withdraw'; rid: number; uuid: string }
  /** The running turn makes way for a message in the queue: queued messages stay queued. */
  | { op: 'send-now'; rid: number; uuid: string }
  /**
   * The files back to what they were when the user message `uuid` was sent (with `files`), and where the session is to
   * be reopened to leave that message out: answered with `at` (null: it was the first), `files` and `changed`.
   */
  | { op: 'rewind'; rid: number; uuid: string; files: boolean }
  /**
   * A new session holding this one up to `uuid` (with `before`, up to the message before it): answered with `session`
   * (null when nothing is kept) and `marks`, each source uuid as the fork has it.
   */
  | { op: 'fork'; rid: number; uuid: string; before: boolean }
  | { op: 'close' };

/** The child's answers. */
export type FromClaude =
  /** The session is open: what Claude Code offers, and the model and effort it starts with (its user settings'). */
  | {
      type: 'opened';
      commands: SdkCommand[];
      models: SdkModel[];
      model: string | null;
      effort: string | null;
      /** Its tokens are billed one by one (`billedByToken`): a turn's cost is said only then. */
      billed: boolean;
    }
  /** It couldn't be opened: a session to reopen that Claude Code doesn't have, or its start failing. */
  | { type: 'failed'; error: string }
  | { type: 'message'; message: SdkMessage }
  /** A tool call Claude Code's rules don't decide: the person is asked. */
  | { type: 'ask'; id: string; name: string; input: Record<string, unknown>; title?: string }
  | {
      type: 'done';
      rid: number;
      error?: string;
      cancelled?: string[];
      messages?: SdkStoredMessage[];
      context?: SdkContextUsage;
      mcp?: SdkMcpStatus[];
      panel?: unknown;
      aside?: string | null;
      outputs?: Record<string, string>;
      withdrawn?: boolean;
      at?: string | null;
      files?: 'restored' | 'kept' | 'unavailable';
      changed?: number;
      session?: string | null;
      marks?: Record<string, string>;
    }
  /** The session's query ended (Claude Code exited): every turn waiting fails. */
  | { type: 'ended'; error?: string };
