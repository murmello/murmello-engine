import type { ContractVersion } from './version.ts';

export type EngineAnnounced = {
  url: string;
  token: string;
  pid: number;
  version?: string;
  contract?: ContractVersion;
};

export type EngineStatus = {
  version: string;
  contract: ContractVersion;
  program: string | null;
  data: string;
  log: string;
  autostart: boolean;
  running: boolean;
  engine: { pid: number; url: string | null; version: string | null; contract: ContractVersion | null } | null;
  remote?: { url: string; token: string } | null;
};

export const engineCommand = {
  start: ['engine', 'start'],
  restart: ['engine', 'restart'],
  status: ['engine', 'status', '--json'],
  remoteStatus: ['engine', 'status', '--json', '--remote'],
} as const;
