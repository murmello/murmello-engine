import type { ConversationDriver, DriverConfig, DriverEvents } from './driver.js';
import type { EngineAccess } from './shells.js';

export type RuntimeMode = { id: string; name: string; description: string };

export type RuntimeManifest = {
  type: string;
  name: string;
  program: string;
  drives: string[];
  modes: RuntimeMode[];
  defaultMode: string;
  sandbox?: boolean;
  ownCopy?: boolean;
  own?: { version: string; program: string };
};

export type Checked = { ok: true; turn: boolean } | { ok: false; reason: string };

export type Updated =
  | { outcome: 'current' }
  | { outcome: 'skipped'; version: string }
  | { outcome: 'updated'; copy: { version: string; program: string; library: string } }
  | { outcome: 'held'; version: string; reason: string };

export type Runtime = RuntimeManifest & {
  models?: { id: string; name: string; efforts?: string[] }[];
  efforts?: { id: string; name: string }[];
  listModels?(program: string, library?: string): Promise<{ id: string; name: string; description?: string }[]>;
  copy?(): { version: string; program: string } | null;
  check?(copy: { version?: string; program: string; library?: string }, drivers: string): Promise<Checked>;
  update?(given: { folder: string; have: string; skip?: string; drivers: string }): Promise<Updated>;
  withheldCommands?: Readonly<Record<string, string>>;
  signedOut(error: unknown): boolean;
  launch(given: Launch): Promise<{
    argv: string[];
    environment?: Record<string, string>;
    make: (config: DriverConfig, on: DriverEvents) => ConversationDriver;
  }>;
  children?: Record<string, () => Promise<void>>;
};

export type Launch = {
  program: string;
  version: string;
  socket: string;
  drivers: string;
  engine: EngineAccess;
  sandbox?: { hidden: string[] };
  library?: string;
  workspace?: true;
  computer?: ComputerServer;
};

export type ComputerServer = { command: string; args: string[]; env: Record<string, string> };
