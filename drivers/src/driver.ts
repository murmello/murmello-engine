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

type DriverBase = {
  argv: string[];
  environment: Record<string, string>;
  cwd: string;
  spawnCwd?: string;
  agent: { id: string; name: string; modes: { auto?: string; ask?: string } | null };
  keys: Readonly<Record<string, string>>;
};
export type SessionConfigOption = {
  id: string;
  name: string;
  category: 'model' | 'thought_level' | 'mode';
  type: 'select';
  currentValue: string;
  options: { value: string; name: string; description?: string | null }[];
};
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
  approval(approval: Approval, answer: (option: string | null, answers?: QuestionAnswers) => void): void;
  exited(code: number | null, signal?: NodeJS.Signals | null): void;
  settled?(id: string): void;
  output?(text: string): void;
  models?(report: ModelsReport): void;
  context?(usage: ContextUsage): void;
  mcp?(servers: McpServer[]): void;
  tasks?(tasks: BackgroundTask[]): void;
};
export type StartOptions = { replay?: boolean; history?: boolean; at?: string };
export type Rewound = { files: 'restored' | 'kept' | 'unavailable'; changed?: number; at: string | null };
export type Forked = { sessionId: string | null; marks: Record<string, string> };
export type PromptResult = { stopReason: string; usage?: TurnUsage };
export interface ConversationDriver {
  start(
    sessionId: string | null,
    options?: StartOptions,
  ): Promise<{ sessionId: string; resumed: boolean; history?: ConversationEntry[] }>;
  prompt(text: string, mark?: string): Promise<PromptResult>;
  cancel(): Promise<void>;
  stop(): Promise<void>;
  readonly sessionId: string | null;
  readonly running: boolean;
  readonly pid?: number | null;
  readonly inProgress: { message: string; thought: string };
  models?(): Promise<ModelsReport | null>;
  setMode?(mode: string): Promise<void>;
  setModel?(choice: { model?: string; effort?: string; fast?: boolean }): Promise<void>;
  contextParts?(): Promise<void>;
  mcpServers?(): Promise<void>;
  mcpAct?(server: string, act: McpAct): Promise<void>;
  panel?(name: PanelName): Promise<PanelSection[]>;
  aside?(text: string): Promise<string | null>;
  tasks?(): Promise<BackgroundTask[]>;
  stopTask?(id: string): Promise<void>;
  fast?(): boolean | null;
  efforts?(): { id: string; name: string }[];
  effort?(): string | null;
  readonly steers?: boolean;
  steer?(text: string, mark?: string): Promise<'injected' | 'idle' | 'withdrawn'>;
  withdraw?(mark: string): Promise<boolean>;
  sendNow?(mark: string): Promise<void>;
  rewind?(mark: string, files: boolean): Promise<Rewound>;
  fork?(mark: string, before: boolean): Promise<Forked>;
}
