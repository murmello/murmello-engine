import { z } from 'zod';
import { agentPath, agentRouteSchemas } from './agent-routes.ts';
import { agentId, agentRecord, boardId, runtimeType } from './agents.ts';
import { boardRecord } from './board-routes.ts';
import { conversationFeatures } from './conversation.ts';
import { type Refusal, type Route, route } from './route.ts';

/**
 * The engine's own routes: what it is, the coding agents installed on this computer, and its events. The engine listens
 * on loopback alone, and a caller opens it with a token the engine gave as it started (`caller`).
 */
const named = <T extends z.ZodType>(schema: T, id: string, description: string): T => {
  agentRouteSchemas.add(schema, { id, description });
  return schema;
};

/**
 * Who may call the engine. Three callers, each by the token it presents: the owner, with the token in `engine.json`,
 * used by the apps and the CLI on this computer, which may do everything; an agent's driver, bound to its agent; and the
 * person's other computers, with the token in `remote.json`, held to this machine's level (`RemoteAccess`) as it is at
 * each request. Both files are written anew, with new tokens, each time the engine starts.
 *
 * What a caller may do; each route needs one. `read`: every GET but a terminal, a terminal's output, a port's stream,
 * the computer's folders (`findFolders`) and the engine's own settings; listening to a conversation and to the events.
 * `send`: a conversation's `prompt`, `steer`, `cancel`, `mode` and `model`, attachments, and a message sent to an agent
 * (`sendMessage`). `answer`: answering an approval or a question. `manage`: boards; writes to an agent's worktree, git
 * and files. `start`: making, starting, restarting, forking, ending and purging agents, bringing up one never started
 * (opening its conversation, or sending it its first message), finding the folder one is made in (`findFolders`), and
 * making, renaming, removing, signing in and signing out the profiles they are made on, and asking for the Workspace
 * agent (`openWorkspaceAgent`).
 * `terminal`: opening, reading or closing a terminal, and a port's stream: bytes both ways to a shell or to whatever
 * listens on the port. `admin`: the engine's own settings (hooks, coding agent releases, `setRemoteAccess`) and the
 * tool servers its agents are given (`replaceToolServers`): the owner's alone. `peer`: acting as this agent: sending to
 * another agent along its board's lines (`sendAsAgent`), saying which worktree its session moved into or out of
 * (`adoptWorktree`, `leaveWorktree`), which folder it is in (`reportDirectory`) and what its session is titled
 * (`reportTitle`), reading the person's terminals beside it (`readTerminal`), taking the tool servers it is given,
 * keys and all (`takeToolServers`), and, for the Workspace agent, reaching the other agents (`workspace-routes.ts`):
 * an agent's own driver's alone, with `read`.
 */
export const callerScopes = ['read', 'send', 'answer', 'manage', 'start', 'terminal', 'admin', 'peer'] as const;
const callerScope = z.enum(callerScopes);

export const caller = named(
  z.object({
    name: z
      .enum(['owner', 'driver', 'remote'])
      .describe('Which caller: the owner, an agent’s driver, or another of the person’s computers'),
    scopes: z.array(callerScope).describe('What it may do as it asks: for another computer, what the level allows now'),
    agent: agentId.nullable().describe('The one agent it reaches: a driver’s own'),
  }),
  'Caller',
  'Who is calling, and what it may do.',
);

export const engineDescription = named(
  z.object({
    version: z.string().describe("The engine's version"),
    contract: z
      .object({
        generation: z.number().int().positive().describe('Changes only with a break an app would notice'),
        revision: z.number().int().min(0).describe('Counts the additions within a generation'),
      })
      .describe(
        'The contract it speaks, which an app checks before it uses this engine (`engineFit`): one of an earlier generation or revision than the app was built on is too old for it, one of a later generation too new',
      ),
    conversationFeatures: z
      .array(z.enum(Object.keys(conversationFeatures) as [keyof typeof conversationFeatures]))
      .describe('What an app may name in a conversation hello’s `features`'),
    endedKeptDays: z
      .number()
      .int()
      .positive()
      .optional()
      .describe(
        'How many days an ended agent is kept before the engine removes it; absent from an engine that never removes one',
      ),
    caller,
  }),
  'EngineDescription',
  'The engine, as it describes itself.',
);

const runtimeMode = z.object({ id: z.string(), name: z.string(), description: z.string() });
export const runtime = named(
  z.object({
    type: runtimeType,
    name: z.string().describe('As the person knows it: Claude Code'),
    installed: z.string().nullable().describe('The version installed on this machine; null when it isn’t'),
    drives: z
      .array(z.string())
      .describe(
        'The first release of each major its driver speaks: one installed that is older, or of another major, is left alone and the person told',
      ),
    modes: z.array(runtimeMode).describe('Its permission modes, as its own app shows them; none for `terminal`'),
    sandbox: z.boolean().describe('Whether an agent of it can be made sandboxed (`sandbox` in a new agent)'),
    update: z
      .object({
        auto: z.boolean().describe('Whether the engine looks for newer releases on its own, every few hours'),
        checking: z.boolean().describe('A newer release is being looked for, fetched or checked now'),
        held: z
          .object({
            version: z.string(),
            reason: z.string().describe('Why its check failed, in words for the person'),
            since: z.string(),
          })
          .nullable()
          .describe(
            'A newer release that failed its check: the one installed stays in use until a Murmello that takes it',
          ),
        checkedAt: z.string().nullable().describe('When newer releases were last looked for'),
        problem: z
          .string()
          .nullable()
          .describe('Why the last look learned nothing (no network, no npm); null once a look does'),
      })
      .nullable()
      .describe(
        'Its releases, for a coding agent the engine holds its own copy of: `installed` is then that copy’s version, whatever the person installed themself. A newer release is taken only once it passes the driver’s check. null for one the person installs',
      ),
    defaultMode: z.string().nullable().describe('The mode it starts in; null for `terminal`, which has none'),
    surface: z
      .enum(['conversation', 'terminal'])
      .describe(
        'What an app shows of its agents: their conversation, or (for `terminal`, the engine’s own runtime, whose version is the engine’s) their `agent` terminal',
      ),
  }),
  'Runtime',
  'A coding agent the engine drives, and whether this machine has it.',
);
export const runtimeAnswer = named(z.object({ runtime }), 'RuntimeAnswer', 'One coding agent the engine drives.');
export const runtimeUpdateRequest = named(
  z.object({ auto: z.boolean() }).strict(),
  'RuntimeUpdateRequest',
  'Whether the engine looks for newer releases of a coding agent on its own.',
);
const runtimePath = z.object({ type: runtimeType }).strict();
export const runtimeList = named(
  z.object({ runtimes: z.array(runtime) }),
  'RuntimeList',
  'The coding agents the engine drives, each with what this machine has of it.',
);

export const eventPingSeconds = 25;
export const eventSilentSeconds = 40;

const seq = z.number().int().min(1).describe('Its sequence number: increasing, never reused by this engine');

/** What happened to an agent: the events a hook runs on. */
export const lifecycleEventTypes = [
  'agent.turn.started',
  'agent.turn.ended',
  'agent.waiting',
  'agent.failed',
  'agent.ended',
] as const;

const happened = {
  seq,
  at: z.string().describe('When, ISO 8601'),
  agent: z.object({ id: agentId, name: z.string() }).describe('The agent it happened to, as it was named then'),
};

export const engineEvent = named(
  z.discriminatedUnion('type', [
    z.object({
      type: z.literal('hello'),
      seq: z.number().int().min(0).describe('The latest sequence number; 0 before the first event'),
    }),
    z.object({ type: z.literal('ping') }),
    z.object({ type: z.literal('agent'), seq, agent: agentRecord }),
    z.object({ type: z.literal('agent.removed'), seq, id: agentId }),
    z.object({ type: z.literal('board'), seq, board: boardRecord }),
    z.object({ type: z.literal('board.removed'), seq, id: boardId }),
    z.object({ type: z.literal('tasks'), board: boardId.describe("Read that board's tasks again") }),
    z.object({ type: z.literal('resync').describe('Read every list again') }),
    z.object({ type: z.literal('agent.turn.started').describe('Its state became running'), ...happened }),
    z.object({
      type: z.literal('agent.turn.ended').describe('Its state became idle from running or waiting-user'),
      ...happened,
    }),
    z.object({
      type: z.literal('agent.waiting').describe('It waits for the person: an approval or question, or a shell'),
      ...happened,
      what: z.enum(['approval', 'question', 'terminal']),
      approvalId: z.string().optional().describe('The approval or question it waits on'),
      session: z.string().optional().describe('The terminal session that waits for input'),
    }),
    z.object({
      type: z.literal('agent.failed'),
      ...happened,
      reason: z.string().nullable().describe('Why, as its record says'),
    }),
    z.object({ type: z.literal('agent.ended'), ...happened }),
  ]),
  'EngineEvent',
  'One frame of the engine’s events: a record as it is now, one gone, what happened to an agent, or a nudge to read something again.',
);
/**
 * What the person's other computers may do here, one level for all of them, each holding the one before it. `off`:
 * nothing but asking what this engine is and what its level is (`describeEngine`, `readRemoteAccess`). `view`: reading
 * the agents, their conversations, files and changes, and the events (`read`); no terminals and no previews. `control`:
 * messages, steering, stopping and answering, writes to their files and git, their terminals and the ports their
 * programs listen on (`send`, `answer`, `manage`, `terminal`). `full`: making, starting, restarting, forking and ending
 * agents too, and bringing up one never started (`start`). Never `admin` or `peer`.
 */
export const remoteLevels = ['off', 'view', 'control', 'full'] as const;
export const remoteAccess = named(
  z.object({ level: z.enum(remoteLevels) }).strict(),
  'RemoteAccess',
  'What the person’s other computers may do here.',
);
const refuse = (status: number, code: string, when: string): Refusal => ({ status, code, when });

const eventsQuery = z
  .object({
    since: z.coerce
      .number()
      .int()
      .min(0)
      .optional()
      .describe('The last sequence number the app saw: it is sent every event after it, then the live ones'),
  })
  .strict();
const eventsAppMessage = named(z.unknown(), 'EventsAppMessage', 'Anything an app sends only shows it is still there.');

const foldersQuery = z
  .object({
    q: z
      .string()
      .max(4096)
      .refine((text) => !text.includes('\0'))
      .optional()
      .describe(
        'What was typed: empty or `~` for home’s own folders; a path (`~/…` or `/…`) for the folders in it, or beside it beginning as its last part does; anything else a name, looked for under home',
      ),
  })
  .strict();
export const folderList = named(
  z.object({
    folders: z
      .array(
        z.object({
          path: z
            .string()
            .describe('As the interface writes a folder: `~` for home, `~/…` inside it, else its full path'),
          repository: z.boolean().describe('It has a `.git`: a folder, or the file a linked worktree has'),
        }),
      )
      .max(50),
    indexing: z
      .boolean()
      .describe('The index of home is still being built for the first time: asking again shortly may find more'),
  }),
  'FolderList',
  'The folders on the engine’s computer what was typed could become, at most 50, best first.',
);

const hookId = z.string().regex(/^hk-[0-9a-f]{12}$/);
const hookFields = {
  on: z
    .union([z.literal('*'), z.array(z.enum(lifecycleEventTypes)).min(1)])
    .describe('The events it runs on: those named, or `*` for every one'),
  agent: agentId.optional().describe('The one agent it runs for; every agent when absent'),
  command: z
    .array(z.string())
    .min(1)
    .describe('A program, a full path or a name found on the person’s PATH, and its arguments'),
};
export const hook = named(
  z.object({ id: hookId, ...hookFields }),
  'Hook',
  'A program the engine runs when something happens to an agent: given the event’s JSON on stdin and `MURMELLO_EVENT` set to its type, in the person’s home. Its output goes to `hooks.log` in the engine’s data folder; it is killed after 30 s, and at most four run at once (another is dropped and logged).',
);
export const hookInput = named(
  z.object({ id: hookId.optional().describe('Made by the engine when absent'), ...hookFields }).strict(),
  'HookInput',
  'A hook as an app sets it.',
);
export const hookList = named(z.object({ hooks: z.array(hook) }), 'HookList', 'Every hook the engine runs.');
export const hookListInput = named(
  z.object({ hooks: z.array(hookInput) }).strict(),
  'HookListInput',
  'Every hook the engine is to run, replacing those it had.',
);

const toolServerFields = {
  name: z
    .string()
    .regex(/^[a-z][a-z0-9_-]{0,31}$/)
    .describe(
      'What its tools are named under in a session: `linear` makes `mcp__linear__…`. Not `murmello`, the engine’s own',
    ),
  url: z
    .string()
    .regex(/^https:\/\/[^\s]+$/)
    .max(2048)
    .describe('Where it is reached, over HTTPS, as an MCP server that answers HTTP'),
};
export const toolServer = named(
  z.object(toolServerFields),
  'ToolServer',
  'An MCP server the engine gives every agent it runs, beside the coding agent’s own: an issue tracker the person connected in the app. Said without what it is reached with.',
);
export const toolServerInput = named(
  z
    .object({
      ...toolServerFields,
      headers: z
        .record(z.string(), z.string())
        .describe('What each request to it carries, the person’s key among them (`Authorization`)'),
    })
    .strict(),
  'ToolServerInput',
  'A tool server with what it is reached with.',
);
export const toolServerList = named(
  z.object({
    servers: z.array(toolServer).nullable().describe('Null until an app has handed any since the engine started'),
  }),
  'ToolServerList',
  'The tool servers the engine gives its agents.',
);
export const toolServerListInput = named(
  z.object({ servers: z.array(toolServerInput).max(8) }).strict(),
  'ToolServerListInput',
  'Every tool server the engine is to give its agents, replacing those it had.',
);
export const takenToolServers = named(
  z.object({
    servers: z
      .array(toolServerInput)
      .nullable()
      .describe('Null until an app has handed any since the engine started: a session keeps the ones it has'),
  }),
  'TakenToolServers',
  'The tool servers an agent is given, with what each is reached with.',
);

const engine = 'Engine';

export const engineRoutes: readonly Route[] = [
  route({
    operation: 'describeEngine',
    method: 'GET',
    path: '/v1/engine',
    group: engine,
    summary: 'The engine: its version, what its conversations offer, and what the caller may do',
    description: 'Any caller may ask it, whatever it may do: another computer while this one’s level is `off` too.',
    answers: { 200: engineDescription },
    refusals: [],
  }),
  route({
    operation: 'listRuntimes',
    method: 'GET',
    path: '/v1/runtimes',
    group: engine,
    summary: 'The coding agents the engine drives, and which this machine has',
    description:
      'Read from this machine as asked: what is installed, at which version. An agent’s models are said in its conversation (`models`), as its runtime lists them.',
    answers: { 200: runtimeList },
    refusals: [],
  }),
  route({
    operation: 'setRuntimeUpdate',
    method: 'PUT',
    path: '/v1/runtimes/{type}/update',
    group: engine,
    summary: 'Whether newer releases of a coding agent are looked for on the engine’s own',
    params: runtimePath,
    body: runtimeUpdateRequest,
    answers: { 200: runtimeAnswer },
    refusals: [
      refuse(404, 'runtime_not_found', 'No driver drives a coding agent of that id'),
      refuse(409, 'updates_unavailable', 'The engine holds no copy of that coding agent: the person installs it'),
    ],
  }),
  route({
    operation: 'lookForRuntimeUpdate',
    method: 'POST',
    path: '/v1/runtimes/{type}/update',
    group: engine,
    summary: 'Looks for a newer release of a coding agent now',
    description:
      'Answered at once. A newer release is fetched and checked by its driver, which takes minutes, and is the one new sessions run only if it passes; one held before is tried again. The runtimes’ list says how it goes (`update.checking`) and what came of it (`installed`, `update.held`).',
    params: runtimePath,
    answers: { 202: runtimeAnswer },
    refusals: [
      refuse(404, 'runtime_not_found', 'No driver drives a coding agent of that id'),
      refuse(409, 'updates_unavailable', 'The engine holds no copy of that coding agent: the person installs it'),
    ],
  }),
  route({
    operation: 'findFolders',
    method: 'GET',
    path: '/v1/folders',
    group: engine,
    summary: 'The folders on this computer what was typed could become, for choosing where an agent works',
    description:
      'Needs `start`, as making an agent does: it names folders anywhere on the computer. A path is read live, the way a shell completes one: the folders inside it when it ends in `/`, else those beside it whose names begin as its last part does, in any case (hidden ones only once a `.` is typed), and then folders deeper under the same one whose names hold that part. A name is looked for in an index of the folders under the person’s home: split on `/`, a folder matches when its own name holds the last part and its path holds each earlier one, in order; those named exactly so come first, then those beginning so, and within each repositories first, then the shallower. The index is made the first time folders are asked for, kept in the engine’s data folder, and kept current by the system’s file events; it leaves out hidden folders, caches and build output, packages, links, other disks, and what is more than 8 levels under home or 3 under a repository’s top.',
    query: foldersQuery,
    answers: { 200: folderList },
    refusals: [],
  }),
  route({
    operation: 'openEvents',
    method: 'GET',
    path: '/v1/events',
    group: engine,
    summary: 'The agents and boards as they change, and what happens to the agents',
    description: `A WebSocket, engine to app, one JSON message per text frame. Each event has a sequence number, \`seq\`, and the engine keeps its newest 10,000. It says \`hello\` first, with the latest \`seq\`: an app that opens without \`since\` then reads each list it shows once, and applies the frames that follow, keeping the copy of a record with the greater revision. To resume, an app opens with \`since\`, the last \`seq\` it saw: after \`hello\` it is sent every event after that one, in order (a record once, as it is now, at its latest change's place; one since removed not at all), then the live ones, none twice. \`resync\`: the engine no longer holds what the app missed (or \`since\` is newer than its latest, its data replaced), or more changed than the connection kept, so every list is read again. A \`ping\` every ${eventPingSeconds} s; nothing for ${eventSilentSeconds} s means the stream is gone.`,
    query: eventsQuery,
    answers: {},
    refusals: [],
    socket: {
      app: eventsAppMessage,
      server: engineEvent,
      closes: {
        1012: 'The engine is restarting: connect again, at once, and read every list',
        4403: 'The caller may no longer read here: another computer’s, once this machine’s level is lowered to `off`',
      },
    },
  }),
  route({
    operation: 'readRemoteAccess',
    method: 'GET',
    path: '/v1/remote',
    group: engine,
    summary: 'What the person’s other computers may do here',
    description:
      'Any caller may ask it. `off` until the owner allows more, or, when none was set yet, what the engine was started with (`MURMELLO_REMOTE`, which the app sets when it puts an engine on another computer itself).',
    answers: { 200: remoteAccess },
    refusals: [],
  }),
  route({
    operation: 'setRemoteAccess',
    method: 'PUT',
    path: '/v1/remote',
    group: engine,
    summary: 'Sets what the person’s other computers may do here',
    description:
      'Needs `admin`: only the owner, on this computer, sets it. Kept across restarts. Another computer is held to it from its next request, and each connection it holds open (a conversation, the events, a terminal, a port’s stream) is closed with 4403 once the new level no longer allows what it was opened for. The owner and the drivers are untouched.',
    body: remoteAccess,
    answers: { 200: remoteAccess },
    refusals: [
      refuse(403, 'forbidden', 'The caller isn’t the owner'),
      refuse(400, 'invalid_request', 'The level isn’t `off`, `view`, `control` or `full`'),
    ],
  }),
  route({
    operation: 'listHooks',
    method: 'GET',
    path: '/v1/hooks',
    group: engine,
    summary: 'The programs the engine runs when something happens to an agent',
    answers: { 200: hookList },
    refusals: [],
  }),
  route({
    operation: 'replaceHooks',
    method: 'PUT',
    path: '/v1/hooks',
    group: engine,
    summary: 'Replaces every hook',
    description:
      'The whole list, kept in the engine’s data folder, readable by the person alone. A hook without an id is given one. A program that is neither a full path nor found on the person’s PATH is `invalid_request`.',
    body: hookListInput,
    answers: { 200: hookList },
    refusals: [],
  }),
  route({
    operation: 'listToolServers',
    method: 'GET',
    path: '/v1/tool-servers',
    group: engine,
    summary: 'The tool servers the engine gives its agents, without their keys',
    description: 'Needs `admin`.',
    answers: { 200: toolServerList },
    refusals: [],
  }),
  route({
    operation: 'replaceToolServers',
    method: 'PUT',
    path: '/v1/tool-servers',
    group: engine,
    summary: 'Replaces the tool servers the engine gives its agents',
    description:
      'Needs `admin`: the app on this computer hands them over, from the trackers the person connected in it, each time it finds the engine and each time they change. The engine holds them in memory alone, never in its store or its log, so an engine started again has none until an app hands them again. Each agent’s session takes them up as it opens and before its next turn; an agent on another computer is never given them. A name given twice, or `murmello`, is `invalid_request`.',
    body: toolServerListInput,
    answers: { 200: toolServerList },
    refusals: [],
  }),
  route({
    operation: 'takeToolServers',
    method: 'GET',
    path: '/v1/agents/{id}/tool-servers',
    group: engine,
    summary: 'The tool servers an agent is given, with their keys',
    description:
      'Needs `peer`: asked by an agent’s own driver, which opens its coding agent’s session with them. No app is answered.',
    params: agentPath,
    answers: { 200: takenToolServers },
    refusals: [refuse(404, 'agent_not_found', 'No agent has that id')],
  }),
];
