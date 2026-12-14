export type ClaudeSdk = {
  query(params: { prompt: AsyncIterable<SdkUserMessage>; options: Record<string, unknown> }): SdkQuery;
  getSessionMessages?(sessionId: string, options?: { dir?: string }): Promise<SdkStoredMessage[]>;
  forkSession?(sessionId: string, options?: { dir?: string; upToMessageId?: string }): Promise<{ sessionId: string }>;
  getSessionInfo?(
    sessionId: string,
    options?: { dir?: string },
  ): Promise<{ customTitle?: string; firstPrompt?: string } | undefined>;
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
  interrupt(options?: {
    cancelQueued?: boolean;
  }): Promise<{ still_queued?: string[]; cancelled?: string[] } | undefined>;
  setModel(model?: string): Promise<void>;
  setPermissionMode(mode: string): Promise<void>;
  applyFlagSettings?(settings: Record<string, unknown>): Promise<void>;
  getContextUsage?(options?: { detail?: 'summary' | 'full' }): Promise<SdkContextUsage>;
  mcpServerStatus?(): Promise<SdkMcpStatus[]>;
  reconnectMcpServer?(name: string): Promise<void>;
  toggleMcpServer?(name: string, enabled: boolean): Promise<void>;
  setMcpServers?(servers: Record<string, unknown>): Promise<unknown>;
  initializationResult(): Promise<{
    commands?: SdkCommand[];
    models?: SdkModel[];
    account?: SdkAccount;
    output_style?: string;
    available_output_styles?: string[];
  }>;
  close(): void;
  rewindFiles?(
    userMessageId: string,
    options?: { dryRun?: boolean },
  ): Promise<{ canRewind: boolean; error?: string; filesChanged?: string[] }>;
  cancelAsyncMessage?(uuid: string): Promise<boolean>;
  sendQueuedNow?(uuid: string): Promise<'nothing_waiting' | 'delivering' | 'stopped' | undefined>;
  getMcpStatus?(): Promise<{ mcpServers?: SdkMcpStatus[] }>;
  usage_EXPERIMENTAL_MAY_CHANGE_DO_NOT_RELY_ON_THIS_API_YET?(options?: { skipBehaviors?: boolean }): Promise<unknown>;
  getStatus?(): Promise<unknown>;
  getMemoryDialog?(): Promise<unknown>;
  getHooksListing?(): Promise<unknown>;
  getSkillsDialog?(): Promise<unknown>;
  listPermissionRules?(): Promise<unknown>;
  getSandboxDialog?(): Promise<unknown>;
  reloadPlugins?(options?: { holdOnCacheImpact?: boolean; refuseIfBusy?: boolean }): Promise<unknown>;
  askSideQuestion?(question: string): Promise<{ response?: string } | null>;
  getTaskOutput?(taskId: string): Promise<{ output?: string }>;
  stopTask?(taskId: string): Promise<void>;
};
export type SdkContextUsage = {
  totalTokens?: number;
  rawMaxTokens?: number;
  categories?: { name?: string; tokens?: number; kind?: string }[];
  memoryFiles?: { path?: string; tokens?: number }[];
  mcpTools?: { serverName?: string; tokens?: number; isLoaded?: boolean }[];
  skills?: { name?: string; tokens?: number }[] | { [key: string]: unknown };
};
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
export type SdkAccount = { subscriptionType?: string; apiKeySource?: string; apiProvider?: string };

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
  builtin?: boolean;
  aliases?: string[];
};
export type SdkModel = { value: string; displayName: string; description: string; supportedEffortLevels?: string[] };

export type ToClaude =
  | { op: 'open'; session: string; cwd: string; resume: boolean; at?: string }
  | { op: 'prompt'; uuid: string; text: string }
  | { op: 'interrupt'; rid: number }
  | { op: 'set'; rid: number; what: 'model' | 'effort' | 'mode' | 'fast'; value: string }
  | {
      op: 'answer';
      id: string;
      allow: boolean;
      always?: boolean;
      stopped?: boolean;
      input?: Record<string, unknown>;
      message?: string;
    }
  | { op: 'history'; rid: number }
  | { op: 'context'; rid: number; detail: 'summary' | 'full' }
  | { op: 'mcp'; rid: number }
  | { op: 'mcp-act'; rid: number; server: string; act: 'reconnect' | 'enable' | 'disable' }
  | { op: 'panel'; rid: number; name: string }
  | { op: 'aside'; rid: number; text: string }
  | { op: 'task-output'; rid: number; ids: string[] }
  | { op: 'task-stop'; rid: number; id: string }
  | { op: 'withdraw'; rid: number; uuid: string }
  | { op: 'send-now'; rid: number; uuid: string }
  | { op: 'rewind'; rid: number; uuid: string; files: boolean }
  | { op: 'fork'; rid: number; uuid: string; before: boolean }
  | { op: 'close' };

export type FromClaude =
  | {
      type: 'opened';
      commands: SdkCommand[];
      models: SdkModel[];
      model: string | null;
      effort: string | null;
      billed: boolean;
    }
  | { type: 'failed'; error: string }
  | { type: 'message'; message: SdkMessage }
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
  | { type: 'ended'; error?: string };
