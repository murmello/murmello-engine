import { z } from 'zod';
import type { SchemaRegistry } from './route.ts';

/**
 * An agent as the engine answers it (`GET /v1/agents`, `GET /v1/agents/{id}`): every agent on this computer, ended
 * ones included, until it is deleted. More fields may follow: an app ignores what it doesn't know.
 */
export const agentSchemas: SchemaRegistry = z.registry();
const named = <T extends z.ZodType>(schema: T, id: string, description: string, examples?: unknown[]): T => {
  agentSchemas.add(schema, { id, description, ...(examples ? { examples } : {}) });
  return schema;
};

export const agentId = z.string().regex(/^agt-[0-9a-f]{12}$/);
export const boardId = z.string().regex(/^brd-[0-9a-f]{12}$/);
export const profileId = z.string().regex(/^prf-[0-9a-f]{12}$/);
/** What the person's own settings folder is named as, where a profile is: no profile the engine keeps. */
export const ownProfile = 'own';
/**
 * The Workspace agent's profile: the engine's own, there from its first start, listed with the others and never renamed
 * or removed. Every agent on it is a Workspace agent (`openWorkspaceAgent`), which an app shows as the person's side
 * chat rather than among their agents.
 */
export const workspaceProfile = 'prf-000000000000';

/**
 * A coding agent's id (`claude-code`), as its driver names it. Which ones the engine drives it learns from its drivers
 * as it starts (`GET /v1/runtimes`); an agent keeps the id of its runtime after that runtime's driver is gone. One id
 * is the engine's own, never a driver's: `terminal`, an agent that is any program in a terminal the engine holds.
 */
export const runtimeType = z.string().regex(/^[a-z][a-z0-9-]{0,31}$/);
export type RuntimeType = z.infer<typeof runtimeType>;

/** The engine's own runtime: an agent that is a program in a terminal, its state as the program reports it. */
export const terminalRuntime = 'terminal';

/**
 * The terminal a terminal agent's program runs in, beside its shells: attached to and read as they are, never opened
 * or closed through the terminal routes (starting and ending the agent do).
 */
export const agentTerminalName = 'agent';

/**
 * A record's revision: every change to what the record shows takes a greater one. An app keeps the copy with the
 * greatest, whichever came first (a list read, an event), compared as an integer.
 */
export const recordRevision = z.number().int().min(0).max(Number.MAX_SAFE_INTEGER);

/**
 * Where an agent stands. `created`: made, not asked to run yet. `idle`: no turn running (asleep or not: opening its
 * conversation wakes it). `waiting-user`: its turn waits for the person. `ended`: stopped for good; its folder stays.
 */
export const agentStates = ['created', 'starting', 'running', 'waiting-user', 'idle', 'failed', 'ended'] as const;

/** What happens when a worktree agent finishes a turn: ask the person, land it, or keep it on its branch. */
export const worktreeFinishes = ['ask', 'turn', 'keep'] as const;

/** A branch's name as git takes it, plainly: letters, digits and `._/-`, no `..`, no leading `-` or `/`. */
export const branchName = z
  .string()
  .min(1)
  .max(200)
  .regex(/^[A-Za-z0-9._][A-Za-z0-9._/-]*$/)
  .refine((name) => !name.includes('..') && !name.endsWith('/') && !name.endsWith('.lock'));

export const agentWorktree = named(
  z.object({
    path: z.string().describe('The worktree’s folder'),
    base: z.union([z.literal('current'), z.literal('default'), z.object({ branch: z.string() })]),
    branch: z.string(),
    adopted: z
      .literal(true)
      .optional()
      .describe(
        'Set for a worktree its coding agent made or entered itself, mid-conversation, which the engine took up; absent for one the engine made with the agent',
      ),
  }),
  'AgentWorktree',
  'The worktree of its folder’s repository an agent works in, and its branch.',
);

/**
 * The words an agent's step is said in: `turn` as a turn starts, else its tool's kind (the conversation's ToolEntry
 * `tool`). Never what the tool was given: a command line, a URL or a pattern can carry a credential.
 */
export const activityStepWords = {
  turn: 'Working',
  execute: 'Running a command',
  edit: 'Editing a file',
  write: 'Editing a file',
  delete: 'Deleting a file',
  move: 'Moving a file',
  read: 'Reading a file',
  search: 'Searching',
  fetch: 'Fetching a page',
  think: 'Thinking…',
  other: 'Using a tool',
} as const;

export const agentActivity = named(
  z.object({
    step: z
      .string()
      .describe(
        `One of ${[...new Set(Object.values(activityStepWords))].map((word) => `"${word}"`).join(', ')}; never what a tool was given. A terminal agent's is its program's own words, the message or title it reports`,
      ),
    since: z.string().describe('When this step began'),
  }),
  'AgentActivity',
  'What an agent is doing now, as its card and rows show it.',
);

/** A terminal of an agent, by name: its shells `shell`, `shell-2`, `shell-3` …, and a terminal agent's `agent`. */
export const terminalNamePattern = /^(agent|shell(-([2-9]|[1-9][0-9]{1,2}))?)$/;

/** What a program in a terminal says it is doing, through the Program Status Protocol (OSC 7501). */
export const programStatus = z.object({
  state: z
    .enum(['idle', 'working', 'done', 'blocked', 'error'])
    .describe("At rest; running; finished something the person hasn't looked at; waiting on the person; failed"),
  kind: z.enum(['permission', 'question', 'auth']).optional().describe('What a blocked program needs from the person'),
  progress: z.number().int().min(0).max(100).optional(),
  app: z.string().optional().describe('A stable name for the program, to match on'),
  title: z.string().optional().describe("A short label, in the program's own words"),
  msg: z.string().optional().describe("One line saying what it is doing or waits for, in the program's own words"),
  since: z.number().int().describe('When its state last changed (Unix ms)'),
});

/**
 * What the engine noticed about an agent's folder that the person should know (the newest twenty, oldest first).
 * `folder_missing_paused`: its folder was moved or deleted, so the agent is paused until it is back.
 * `folder_replaced_paused`: another folder is at its place, so the agent is paused until the person confirms it.
 * An app says a code it doesn't know in general words.
 */
export const agentNotice = named(
  z
    .object({
      code: z.string().describe('What happened, as a code an app has a sentence for'),
      path: z.string().describe('Where in the folder, relative to it; empty for the folder itself'),
      at: z.string().describe('When the engine noticed it'),
    })
    .passthrough(),
  'AgentNotice',
  'What the engine noticed about an agent’s folder.',
);

export const agentRecord = named(
  z.object({
    id: agentId,
    name: z.string(),
    named: z
      .boolean()
      .optional()
      .describe(
        'Whether the person named it (`renameAgent`, or `name` when it was made). One they didn’t takes its name from its coding agent’s session: its title, as its driver says it (`reportTitle`)',
      ),
    runtime: z.object({ type: runtimeType, version: z.string() }),
    state: z.enum(agentStates),
    revision: recordRevision,
    createdAt: z.string(),
    updatedAt: z.string(),
    reason: z
      .string()
      .nullable()
      .describe(
        'Why it is in its state, when that says more (a failure’s code). A terminal agent’s: the message its program reports with `error`, or, once it ended, `exit <code>` or `signal`',
      ),
    folder: z.string().describe('The folder it works in, a full path on this machine'),
    worktree: agentWorktree.nullable().describe('The worktree it works in; null when it works in the folder itself'),
    directory: z
      .string()
      .nullable()
      .describe(
        'Where its coding agent’s session is now, a full path, when it changed its working folder to somewhere other than its worktree or its folder; null while it is there. Its files and git are still read where it works',
      ),
    board: boardId.nullable(),
    activity: agentActivity.nullable().describe('What it is doing now; null between turns'),
    waiting: z
      .object({
        approvalId: z.string().describe('What an `answer` in its conversation names'),
        what: z.enum(['approval', 'question']),
        since: z.string(),
      })
      .nullable()
      .describe('The approval its turn waits for; null when none does. The inbox says it whole'),
    waitingTerminals: z
      .array(z.object({ session: z.string().regex(terminalNamePattern), since: z.string() }))
      .describe("Its terminals whose program says it can't go on without the person, each by its name and since when"),
    notices: z.array(agentNotice),
    sandbox: z
      .boolean()
      .describe('Whether it was made sandboxed: its shell commands confined, the engine’s own files out of its reach'),
    command: z
      .array(z.string())
      .optional()
      .describe(
        'A terminal agent’s program and its arguments, run in its `agent` terminal; absent for any other agent',
      ),
    profile: profileId
      .nullable()
      .optional()
      .describe(
        'The profile it was made on: its coding agent reads its settings, and keeps its conversations and its sign-in, in that profile’s folder. Null or absent: the person’s own',
      ),
    endedAt: z
      .string()
      .nullable()
      .optional()
      .describe(
        'When it ended; null or absent while it hasn’t, and again once it is started. An ended agent is removed, as `deleteAgent` removes it, once it has been ended for the engine’s `endedKeptDays`, unless it is `unlanded`',
      ),
    unlanded: z
      .enum(['changes', 'commits'])
      .nullable()
      .optional()
      .describe(
        'What an ended agent’s worktree holds that removing it would lose, or lose sight of: `changes` never committed, else `commits` its base doesn’t have. Read when it ends and every hour after; one that holds either is kept. Null or absent: nothing, or it hasn’t ended',
      ),
  }),
  'AgentRecord',
  'An agent on this machine.',
);
export type AgentRecord = z.infer<typeof agentRecord>;
