import { z } from 'zod';
import type { SchemaRegistry } from './route.ts';

export const agentSchemas: SchemaRegistry = z.registry();
const named = <T extends z.ZodType>(schema: T, id: string, description: string, examples?: unknown[]): T => {
  agentSchemas.add(schema, { id, description, ...(examples ? { examples } : {}) });
  return schema;
};

export const agentId = z.string().regex(/^agt-[0-9a-f]{12}$/);
export const profileId = z.string().regex(/^prf-[0-9a-f]{12}$/);
export const ownProfile = 'own';
export const workspaceProfile = 'prf-000000000000';

export const runtimeType = z.string().regex(/^[a-z][a-z0-9-]{0,31}$/);
export type RuntimeType = z.infer<typeof runtimeType>;

export const terminalRuntime = 'terminal';

export const agentTerminalName = 'agent';

export const recordRevision = z.number().int().min(0).max(Number.MAX_SAFE_INTEGER);

export const agentStates = ['created', 'starting', 'running', 'waiting-user', 'idle', 'failed', 'ended'] as const;

export const computerStates = ['working', 'asking', 'paused', 'stopped', 'resting'] as const;

export const worktreeFinishes = ['ask', 'turn', 'keep'] as const;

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

export const terminalNamePattern = /^(agent|shell(-([2-9]|[1-9][0-9]{1,2}))?)$/;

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
    computer: z
      .object({
        app: z.string().describe('The app it uses, used last, or asks to use'),
        state: z
          .enum(computerStates)
          .describe(
            'It works in the app; asks the person to be let; waits while they have the app; was stopped by them; or has used it and rests',
          ),
      })
      .nullable()
      .optional()
      .describe('What it does in the apps on this computer; null or absent when it has used none since it started'),
  }),
  'AgentRecord',
  'An agent on this machine.',
);
export type AgentRecord = z.infer<typeof agentRecord>;
