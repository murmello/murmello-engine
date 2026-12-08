import type { ConversationDriver, DriverConfig, DriverEvents } from './driver.js';
import type { EngineAccess } from './shells.js';

/** A permission mode, as the engine lists it for the runtime (`GET /v1/runtimes`), the one list there is of them. */
export type RuntimeMode = { id: string; name: string; description: string };

/**
 * What the engine learns of a runtime from the drivers (`murmello-driver runtimes`), before it looks at this computer:
 * the one place it is said.
 */
export type RuntimeManifest = {
  /** Its id: a lowercase letter, then up to 31 lowercase letters, digits and `-`. */
  type: string;
  /** As the person knows it. */
  name: string;
  /** The person's own program for it, as found on their `PATH`; not looked for where the drivers hold a copy. */
  program: string;
  /** The first release of each major version its driver speaks: an older one of that major, or another major, isn't. */
  drives: string[];
  /** Its permission modes, as its own app shows them, and the one a conversation starts in. */
  modes: RuntimeMode[];
  defaultMode: string;
  /** Whether its driver can confine an agent of it: one made sandboxed is launched with `Launch.sandbox`. */
  sandbox?: boolean;
  /**
   * Set for a runtime the drivers hold a copy of: the engine runs that copy, never one the person installed, so the
   * release in use is one its driver was checked against. `own` is the copy the drivers were built with (its version
   * and its program, a full path); left out where this computer has none, and the runtime then isn't installed.
   */
  ownCopy?: boolean;
  own?: { version: string; program: string };
};

/** Whether a copy of a runtime's program still works with its driver, and if not, why, in words a person is shown. */
export type Checked = { ok: true; turn: boolean } | { ok: false; reason: string };

/**
 * What became of looking for a newer release of a runtime's program: none newer than the one in use; one held before
 * and left alone; one fetched, checked and now the copy to run; or one that failed its check and is held.
 */
export type Updated =
  | { outcome: 'current' }
  | { outcome: 'skipped'; version: string }
  | { outcome: 'updated'; copy: { version: string; program: string; library: string } }
  | { outcome: 'held'; version: string; reason: string };

/**
 * A coding agent the drivers speak to: everything the engine, the host and the entry program need to know of it, so
 * adding another is a folder of its own under `runtimes/` and a line in `runtimes/index.ts`. Nothing outside its folder
 * names it.
 */
export type Runtime = RuntimeManifest & {
  /**
   * The models it offers before its session lists its own: the picker's list until then. Aliases the runtime resolves
   * to its latest of each family, so the list needs no updating when a model comes out.
   */
  models?: { id: string; name: string; efforts?: string[] }[];
  /** The efforts it offers before a session says its own, for choosing one before the first turn. */
  efforts?: { id: string; name: string }[];
  /**
   * What the program offers, asked of it without a session (`murmello-driver models`). `library`: for a copy the
   * drivers hold that isn't the one they were built with, what speaks to it.
   */
  listModels?(program: string, library?: string): Promise<{ id: string; name: string; description?: string }[]>;
  /** The copy of its program the drivers were built with, for a runtime they hold one of; null when it isn't here. */
  copy?(): { version: string; program: string } | null;
  /**
   * Whether a copy still works with this driver (`murmello-driver check`): quick, and what an update is decided by.
   * `drivers` is the drivers' own program, for a runtime that starts a child of it.
   */
  check?(copy: { version?: string; program: string; library?: string }, drivers: string): Promise<Checked>;
  /**
   * Looks for a newer release than `have`, and takes it into `folder` only if it passes `check`
   * (`murmello-driver update`). `skip`: a version held before, not fetched again.
   */
  update?(given: { folder: string; have: string; skip?: string; drivers: string }): Promise<Updated>;
  /**
   * Its commands the conversation never offers and never sends it, by name (as typed, without the `/`): what the
   * conversation says in place of running one typed anyway. Its driver leaves them out of the list it says.
   */
  withheldCommands?: Readonly<Record<string, string>>;
  /** Whether a failure is its refusal to work without a usable sign-in: the conversation then says so in its own words. */
  signedOut(error: unknown): boolean;
  /**
   * How one agent's conversation runs on it: the process the driver starts (the person's own program, or a child of the
   * drivers' own that wraps it), and the driver that speaks to that process.
   */
  launch(given: Launch): Promise<{
    argv: string[];
    /** Variables the process needs beyond the person's own environment. */
    environment?: Record<string, string>;
    make: (config: DriverConfig, on: DriverEvents) => ConversationDriver;
  }>;
  /** A process of the drivers' own program that the runtime's launch starts (`murmello-driver <name>`), by name. */
  children?: Record<string, () => Promise<void>>;
};

/**
 * What a runtime is launched with: its program (the person's own, or the copy the drivers hold) and its version, the
 * agent's socket, the drivers' own program (for a runtime that wraps its program in a child of its own), and the
 * engine's access.
 */
export type Launch = {
  program: string;
  version: string;
  socket: string;
  drivers: string;
  /** The engine, for what the drivers give a coding agent of the engine's (its shells, `shells.ts`). */
  engine: EngineAccess;
  /**
   * Set for an agent made sandboxed: the runtime confines its shell commands as far as it can, and keeps them and its
   * file tools out of `hidden` (full paths: the engine's own folder, which holds every agent's access to it).
   */
  sandbox?: { hidden: string[] };
  /** For a copy the drivers hold that isn't the one they were built with: what speaks to its program. */
  library?: string;
  /** Set for the Workspace agent: the runtime gives its coding agent the tools that reach the other agents
   *  (`workspace.ts`). */
  workspace?: true;
};
