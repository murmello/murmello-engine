/**
 * What an app asks of an engine before it can reach its API: the engine's own command (`murmello engine …`), on this
 * computer or on another over SSH, and the files an engine announces itself in. An app starts an engine, asks whether
 * one runs and reads where it listens only in these ways, so the engine can change everything behind them.
 */

import type { ContractVersion } from './version.ts';

/**
 * What an engine writes in its data folder as it starts, readable by the person alone: `engine.json`, with the
 * owner's token, for the apps on its computer, and `remote.json`, with the token of the person's other computers.
 * Each is written anew, with a new token, at every start.
 */
export type EngineAnnounced = {
  /** Where it listens, on loopback: `http://127.0.0.1:<port>`. */
  url: string;
  token: string;
  /** Its process. */
  pid: number;
  /** Its version and the contract it speaks; absent from an engine built before engines said them. */
  version?: string;
  contract?: ContractVersion;
};

/** What `murmello engine status --json` prints, as one line. */
export type EngineStatus = {
  /** The installed program's version and the contract it speaks: what a start would run. */
  version: string;
  contract: ContractVersion;
  program: string | null;
  /** The engine's data folder, and its log there. */
  data: string;
  log: string;
  /** Whether it starts as the person logs in. */
  autostart: boolean;
  running: boolean;
  /** The engine running on that data folder, which may be an earlier release than the program installed: null when
   *  none runs. Its address is null while it is still starting; its version and contract, when it states none. */
  engine: { pid: number; url: string | null; version: string | null; contract: ContractVersion | null } | null;
  /** With `--remote` only: where the running engine listens and its token for the person's other computers (its
   *  `remote.json`), which is what an app on another computer asks over SSH. Null when no engine runs. */
  remote?: { url: string; token: string } | null;
};

/** The commands an app gives the engine's program, as its arguments. `start` does nothing when an engine already
 *  runs, and returns once one listens. `restart` leaves what the engine's agents run. `status` exits 0 when an engine
 *  runs and 3 when none does, and prints `EngineStatus` either way. */
export const engineCommand = {
  start: ['engine', 'start'],
  restart: ['engine', 'restart'],
  status: ['engine', 'status', '--json'],
  remoteStatus: ['engine', 'status', '--json', '--remote'],
} as const;
