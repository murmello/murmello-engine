import { z } from 'zod';
import type { SchemaRegistry } from './route.ts';

/**
 * The conversation: what an app and the engine say to each other about one agent's chat. One WebSocket per agent at
 * `GET /v1/agents/{id}/conversation`, one JSON object per text frame each way.
 *
 * How it goes:
 * - The app says `hello` first, with the number of the last event it has (`since`, 0 for none). The engine answers
 *   with the conversation's `state`, every event after `since`, then `progress` (what is streaming now), and from then
 *   on says what happens as it happens.
 * - Looking never wakes an agent. A hello to an agent that is asleep is answered with nothing, and the link stays open
 *   and quiet. The first prompt or answer wakes it, and the conversation then starts from the hello's `since` as above.
 * - `event`s are the conversation's log: numbered from 1, in order, each sent once to a connection. A `message` or
 *   `thought` entry lands whole and is what counts; the `delta`s before it are the same words as they stream, never
 *   logged, and `progress` is what has streamed of the turn so far.
 * - A `tool` entry is followed by `tool.update`s with its id, each changing only the fields it has. A `subagent` entry
 *   is said again with its id each time it changes: the latest is what it is now.
 * - What the app can't do now is answered `refused`, with a code (and, for `agent_unavailable`, why).
 * - A message sent mid-turn (`steer`) waits in the runtime's own queue until the turn reads it at its next step: the
 *   state lists it (`queued`) until then, and the app can take it back (`unqueue`) or have the turn make way for it
 *   (`send-now`).
 * - `rewind` takes the conversation back to just before one of the person's messages, its files too when asked. The log
 *   is append-only: a `rewound` entry says which events before it are no longer part of the conversation, and an app
 *   drops what it drew of them.
 * - Messages also come without a connection (`sendMessage`, and `sendAsAgent` from another agent on a board). One that
 *   can't be taken now waits in the conversation (`state.held`) until no turn runs and nothing waits on the person, and
 *   then goes as a turn; it becomes a `user` event like any message, with `from` when another agent sent it.
 *
 * Compatibility within protocol 1: an app ignores fields it doesn't know and skips entry kinds it doesn't know. A new
 * entry kind is sent only to apps whose hello names its feature (`conversationFeatures`).
 */
export const protocolVersion = 1;

/** Why the agent starts again in place while an app is there (`starting`). */
export const startingReasons = ['update', 'sign-in'] as const;

/** What an app names in its hello's `features`, to be sent what protocol 1's first apps don't read. */
export const conversationFeatures = {
  subagent: 'Sent `subagent` entries: each subagent the runtime starts, said again by its id as it changes.',
  starting:
    "Sent `starting` when the agent starts again in place while the app is there (an update, a sign-in): what the person types meanwhile waits for it, and the conversation's state follows once it is back.",
} as const;
export type ConversationFeature = keyof typeof conversationFeatures;

/** The entry kinds sent only to an app whose hello names their feature, by kind. */
export const gatedKinds: Readonly<Record<string, ConversationFeature>> = { subagent: 'subagent' };

/** The conversation's schemas, by the name each has in the document. */
export const conversationSchemas: SchemaRegistry = z.registry();
const named = <T extends z.ZodType>(schema: T, id: string, description: string, examples?: unknown[]): T => {
  conversationSchemas.add(schema, { id, description, ...(examples ? { examples } : {}) });
  return schema;
};

const timestamp = z.string().max(40).describe('An ISO 8601 time, in UTC');
const text = z.string();
/** The runtime's own id for a point of its session (Claude Code's message uuid). */
const mark = z
  .string()
  .max(64)
  .optional()
  .describe(
    'The runtime’s own id for this point of its session: present where the conversation can be forked or rewound here',
  );
const agentId = z.string().regex(/^agt-[0-9a-f]{12}$/);

/**
 * Who a turn delivered from another agent on a board is from: the agent, its name and its handle on the board.
 *
 * An agent's handle is made from its name: lowercased, each run of characters other than a-z and 0-9 written as one
 * `-`, a `-` at either end left out, and cut to 48 characters (`agent` when nothing is left). Agents on the same board
 * whose names make the same handle are told apart by `-2`, `-3` … in the order they were made, the first keeping it as
 * it is. It is the board's: an agent's handle can change as agents join or leave the board, or are renamed.
 */
export const promptSender = named(
  z.object({
    agent: agentId,
    name: z.string().min(1).max(80),
    handle: z
      .string()
      .regex(/^[a-z0-9-]{1,48}$/)
      .describe(
        'Its handle on the board: from its name, made unique on the board. `workspace` for the Workspace agent, which is on none',
      ),
    workspace: z
      .literal(true)
      .optional()
      .describe(
        'Set when it is the Workspace agent (`workspaceSendMessage`): no line leads back to it, and it reads the answer in the conversation',
      ),
  }),
  'PromptSender',
  'Who a turn delivered from another agent is from: one on its board, or the Workspace agent.',
);

export const command = named(
  z.object({
    name: z.string(),
    description: z.string(),
    hint: z.string().optional(),
    builtin: z.boolean().optional().describe('The runtime’s own command, not one a skill or plugin adds'),
    aliases: z.array(z.string()).max(20).optional().describe('Other names it answers to, typed the same way'),
  }),
  'Command',
  'A slash command the runtime offers, as the chat box completes it.',
);

export const mcpServer = named(
  z.object({
    name: z.string(),
    status: z.string().describe('`connected`, `failed`, `needs-auth`, `pending` or `disabled`, as the runtime says it'),
    tools: z.number().int().min(0).optional().describe('How many tools it gives the agent, where the runtime says'),
    version: z.string().optional(),
    error: z.string().optional().describe('Why it failed, in the runtime’s words'),
    type: z.string().max(40).optional().describe('How it is reached: `stdio`, `http`, `sse`, `sdk` …'),
    scope: z
      .string()
      .max(40)
      .optional()
      .describe('Where it is set: `user`, `project`, `local`, `plugin` …, as the runtime names it'),
  }),
  'McpServer',
  'One of the MCP servers an agent’s session has, and how it is.',
);

export const approvalOption = named(
  z.object({
    id: z.string(),
    label: z.string(),
    kind: z.enum(['allow_once', 'allow_always', 'reject_once', 'reject_always', 'other']),
  }),
  'ApprovalOption',
  'One answer to an approval.',
);

export const questionChoice = named(
  z.object({ label: z.string(), description: z.string().optional() }),
  'QuestionChoice',
  'One choice a question offers, answered by its label.',
);

export const question = named(
  z.object({
    id: z.string(),
    header: z.string().optional().describe('A word or two that name it'),
    text: z.string(),
    choices: z.array(questionChoice).describe('What it offers; none where only the person’s own words answer it'),
    multiple: z.boolean().describe('Several choices may be picked'),
    typed: z.boolean().describe('The person’s own words are an answer too, beside the choices or alone'),
    secret: z
      .literal(true)
      .optional()
      .describe('What is typed is a secret: shown as one while it is typed, and never said again in the conversation'),
  }),
  'Question',
  'Something the agent asks the person: answered with the labels of its choices, or the person’s own words.',
);

/** The answers to an approval's questions: each question's, by its id. */
export const questionAnswers = named(
  z.record(z.string().min(1).max(200), z.array(z.string().min(1).max(4000)).min(1).max(20)),
  'QuestionAnswers',
  'The answers to an approval’s questions, by each question’s id: the labels picked, or the person’s own words.',
);
export type QuestionAnswers = z.infer<typeof questionAnswers>;

/** The option of a question's approval that leaves the answer to the person's next message. */
export const answerInChat = 'in-chat';

export const approval = named(
  z.object({
    id: z.string(),
    title: z.string(),
    detail: z.string().optional(),
    match: z
      .string()
      .optional()
      .describe('What the action is, by a hash of it: the same action asked again (after a restart) has the same one'),
    options: z.array(approvalOption),
    questions: z
      .array(question)
      .min(1)
      .optional()
      .describe(
        'Set when the agent asks the person something rather than leave to do something. An app that reads them answers them all at once (`answer` with `answers`, where `state.accepts` lists `answer.answers`). The `options` are for an app that doesn’t: each choice of a single question that takes one, and `in-chat`, which leaves the answer to the person’s next message',
      ),
  }),
  'Approval',
  'Something that waits for the person: what the agent wants to do, answered with one of its options (`answer`), or what it asks them (`questions`).',
);

export const toolStatus = z.enum(['pending', 'running', 'done', 'failed']);

export const planEntry = named(
  z.object({ text: z.string(), status: z.enum(['pending', 'in_progress', 'completed']) }),
  'PlanEntry',
  'One step of the agent’s plan.',
);

/**
 * Failures the conversation says with a notice code of their own in place of `agent_failed`.
 * `runtime_not_signed_in`: the runtime refused because it has no usable sign-in; its notice also names the `runtime`.
 *
 * A restart during a turn is said by two codes. `turn_interrupted`: the turn can't go on now (a `turn` entry then
 * ends it, `interrupted`). `turn_resumed`: it goes on.
 */
export const conversationFailures = ['runtime_not_signed_in', 'agent_unhealthy'] as const;
/**
 * `messages_dropped`: Stop dropped the messages that were waiting for the conversation to be idle (`state.held`).
 * `compacted`: the runtime summed up the conversation so far to free its context (asked, or on its own).
 */
export const noticeCodes = [
  'agent_stopped',
  'resume_refused',
  'agent_failed',
  'agent_retrying',
  'turn_interrupted',
  'turn_resumed',
  'approval_declined',
  'servers_restarted',
  'settings_changed',
  'setting_left_out',
  'review_stopped',
  'messages_dropped',
  'model_unusable',
  'runtime_updated',
  'compacted',
  ...conversationFailures,
] as const;

export const subagentStates = ['running', 'done', 'failed', 'stopped'] as const;

export const userEntry = named(
  z.object({
    kind: z.literal('user'),
    text,
    ids: z
      .array(z.string())
      .optional()
      .describe(
        'The ids their apps gave the messages this is (a prompt’s or a steer’s `id`; several when messages were read as one): how an app knows its message was taken',
      ),
    from: promptSender.optional().describe('Set when the turn was delivered from another agent'),
    mark,
  }),
  'UserEntry',
  'What the person (or, with `from`, another agent) said.',
);
export const messageEntry = named(
  z.object({ kind: z.literal('message'), text, mark }),
  'MessageEntry',
  'The agent’s reply, whole.',
);
export const commandEntry = named(
  z.object({
    kind: z.literal('command'),
    name: z.string().max(200).describe('The command as typed, up to its first space: `/usage`'),
    text,
  }),
  'CommandEntry',
  'What one of the runtime’s commands said back, which no model wrote: in place of a reply, in the turn the command was typed in.',
);
export const thoughtEntry = named(
  z.object({ kind: z.literal('thought'), text }),
  'ThoughtEntry',
  'The agent’s reasoning, whole, where its runtime shows it.',
);
const toolPaths = z.array(z.string().min(1).max(4096)).max(50);
export const toolEntry = named(
  z.object({
    kind: z.literal('tool'),
    id: z.string(),
    tool: z
      .string()
      .describe('How it is drawn: read, edit, delete, move, search, execute, think, fetch, switch_mode or other'),
    title: z.string(),
    status: toolStatus,
    summary: z.string(),
    detail: z.string().optional().describe('Its input or output, bounded'),
    name: z
      .string()
      .max(200)
      .optional()
      .describe('The runtime’s own name for the tool (`Bash`, `Edit`, `mcp__server__tool`)'),
    paths: toolPaths
      .optional()
      .describe('The files it reads or changes, as absolute paths, where the runtime names them'),
    command: z.string().max(4000).optional().describe('For an `execute` tool, the command it runs, cut to its start'),
    input: z
      .record(z.string(), z.unknown())
      .optional()
      .describe('What it was given, as the runtime said it; left out when its JSON is over 16 KB'),
    inputTruncated: z.literal(true).optional().describe('Its `input` was left out for its size'),
  }),
  'ToolEntry',
  'A tool call the agent made; `tool.update`s with its id follow.',
);
export const toolUpdateEntry = named(
  z.object({
    kind: z.literal('tool.update'),
    id: z.string(),
    status: toolStatus.optional(),
    title: z.string().optional(),
    summary: z.string().optional(),
    detail: z.string().optional(),
    paths: toolPaths
      .optional()
      .describe('The files it turned out to read or change (a search’s matches), as absolute paths'),
    exitCode: z.number().int().optional().describe('For an `execute` tool that ended, the exit code its command said'),
    durationMs: z
      .number()
      .int()
      .min(0)
      .optional()
      .describe('How long it ran, in milliseconds: from its call, or the person’s yes to it, to its result'),
    published: z
      .array(z.string().max(2048))
      .max(8)
      .optional()
      .describe('The pages on the web it published, by address, where its result names them'),
  }),
  'ToolUpdateEntry',
  'A change to the tool call with this id: only the fields it has change.',
);
export const planUpdate = named(
  z.object({ kind: z.literal('plan'), entries: z.array(planEntry) }),
  'PlanUpdate',
  'The agent’s plan as it is now, whole.',
);
export const approvalEntry = named(
  z.object({ kind: z.literal('approval'), approval }),
  'ApprovalEntry',
  'The agent asked the person something; `state.approval` is the one waiting.',
);
export const answeredEntry = named(
  z.object({
    kind: z.literal('answered'),
    id: z.string(),
    option: z.string().describe('The option’s id; or, answered another way, words for it (a question’s answer)'),
    by: z
      .string()
      .describe(
        'Who answered: the caller the app opened the conversation as (`owner`, or `remote` for another of the person’s computers), else the connection’s id; `log` or `runtime` when it was answered elsewhere',
      ),
    answers: questionAnswers
      .optional()
      .describe('What its questions were answered, each by its id; a secret question’s answer is never here'),
  }),
  'AnsweredEntry',
  'The approval with this id was answered.',
);
export const turnUsage = named(
  z.object({
    inputTokens: z.number().int().min(0).describe('Tokens the model read, outside the cache'),
    outputTokens: z.number().int().min(0).describe('Tokens the model wrote'),
    cacheReadTokens: z.number().int().min(0).optional().describe('Tokens the model read from the cache'),
    cacheWriteTokens: z.number().int().min(0).optional().describe('Tokens written to the cache'),
    costUsd: z
      .number()
      .min(0)
      .optional()
      .describe('What the turn cost, in US dollars, as the runtime estimates it; left out where it can’t say'),
    durationMs: z.number().int().min(0).optional().describe('How long the turn took, in milliseconds'),
    model: z.string().max(200).optional().describe('The model that answered last, as the runtime names it'),
  }),
  'TurnUsage',
  'What a turn spent, as its runtime says it: the tokens are the conversation’s own; the cost includes its subagents.',
);
export const turnEntry = named(
  z.object({
    kind: z.literal('turn'),
    state: z.enum(['started', 'ended']),
    reason: z.string().optional(),
    usage: turnUsage.optional().describe('Set on a turn that ended, where its runtime said what it spent'),
  }),
  'TurnEntry',
  'A turn started or ended.',
);
export const clearedEntry = named(
  z.object({ kind: z.literal('cleared') }),
  'ClearedEntry',
  'The conversation was cleared; what came before stays above it.',
);
export const rewoundEntry = named(
  z.object({
    kind: z.literal('rewound'),
    after: z
      .number()
      .int()
      .min(0)
      .describe(
        'The number of the last event still part of the conversation: the events after it and before this one are no longer part of it',
      ),
    files: z
      .enum(['restored', 'kept', 'unavailable'])
      .describe(
        'restored: the files went back to what they were when the message was sent; kept: they were left as they are; unavailable: they were asked back and could not be',
      ),
    changed: z.number().int().min(0).optional().describe('How many files went back, where the runtime says'),
  }),
  'RewoundEntry',
  'The conversation was taken back to just before one of the person’s messages (`rewind`). Nothing is taken out of the log: what this entry drops stays above it, and an app leaves it out.',
);
export const noticeEntry = named(
  z.object({
    kind: z.literal('notice'),
    code: z.enum(noticeCodes),
    text,
    runtime: z.string().optional().describe('The runtime a sign-in notice is about'),
  }),
  'NoticeEntry',
  'Something to tell the person, in the engine’s words, with a code for the app’s own.',
);
export const subagentEntry = named(
  z.object({
    kind: z.literal('subagent'),
    id: z.string(),
    tool: z.string().optional().describe('The id of the tool call that started it'),
    parent: z.string().optional().describe('The subagent that started it, when one did'),
    task: z.string().describe('What it was asked to do, in a line'),
    type: z.string().optional().describe('Its kind, as the runtime names it'),
    state: z.enum(subagentStates),
    startedAt: timestamp,
    endedAt: timestamp.optional(),
    step: z.string().optional().describe('What it is doing now, in a few words'),
    result: z.string().optional().describe('The first line of its answer, or of its error'),
  }),
  'SubagentEntry',
  'A subagent the runtime started, said again with its id each time it changes. Its own messages and tools are never entries of their own. Sent only to apps whose hello names `subagent`.',
);

export const conversationEntry = named(
  z.discriminatedUnion('kind', [
    userEntry,
    messageEntry,
    commandEntry,
    thoughtEntry,
    toolEntry,
    toolUpdateEntry,
    planUpdate,
    approvalEntry,
    answeredEntry,
    turnEntry,
    clearedEntry,
    noticeEntry,
    subagentEntry,
    rewoundEntry,
  ]),
  'Entry',
  'One thing that happened in the conversation.',
);
export const conversationEvent = named(
  z
    .object({ n: z.number().int().min(1).describe('Its number in the log, from 1'), at: timestamp })
    .and(conversationEntry),
  'Event',
  'A logged entry: its number and time, with the entry’s fields.',
);

/**
 * An app's own id for a message it sends, so it can send the message again after a connection it lost without the
 * message being taken twice. Only to an agent whose state `accepts` `prompt.id`.
 */
export const messageId = z
  .string()
  .regex(/^[A-Za-z0-9_-]{1,64}$/)
  .describe(
    'The app’s own id for this message, new for each message. The `user` event the message becomes carries it (`ids`): until that event shows, the app keeps the message, and sends it again after a connection it lost. A message whose id was already taken starts nothing: its event is in the log',
  );

export const conversationState = named(
  z.object({
    protocol: z.number().int(),
    agent: z.object({ id: z.string(), name: z.string() }),
    turn: z.enum(['idle', 'running']),
    turnStartedAt: timestamp
      .optional()
      .describe(
        'When the running turn started: the time of the `turn` event that started it, so an app shows how long it has run without holding that event. Absent when no turn runs',
      ),
    approval: approval.nullable().describe('The approval waiting for the person, if any'),
    commands: z.array(command),
    last: z.number().int().min(0).describe('The number of the last event in the log'),
    accepts: z
      .array(z.string())
      .optional()
      .describe(
        'What the agent takes beyond protocol 1’s first messages: `steer` (a message mid-turn), `mode`, `model`, `prompt.id` (an `id` on a prompt or a steer), `answer.answers` (an `answer` to an approval’s questions), `queue` (`unqueue` and `send-now` for the messages `queued` lists), `rewind`, `mcp`, `mcp.act` (an `mcp.act` on one of its MCP servers), `panel` (a `panel` ask), `aside` (a side question), `tasks` (`tasks` and `task.stop`)',
      ),
    held: z
      .number()
      .int()
      .min(1)
      .optional()
      .describe(
        'How many messages wait for the conversation to be idle (sent with `sendMessage` or `sendAsAgent`, or a steer the turn ended without reading): they go as turns of their own, in the order they came. Absent when none wait; Stop drops them, and a `messages_dropped` notice says so',
      ),
    queued: z
      .array(z.object({ id: messageId, text }))
      .max(50)
      .optional()
      .describe(
        'The messages handed to the running turn that it has not read yet, oldest first, each by its id (the app’s, or one the engine gave it): the app draws them as waiting, and can take one back (`unqueue`) or send it now (`send-now`). Absent when none wait',
      ),
  }),
  'State',
  'The conversation as it is now.',
);

const tokenCount = z.number().int().min(0);
export const contextUsage = named(
  z.object({
    used: tokenCount,
    size: z.number().int().min(1),
    parts: z
      .array(z.object({ name: z.string().max(200), tokens: tokenCount, kind: z.enum(['used', 'free', 'buffer']) }))
      .max(50)
      .optional()
      .describe(
        'What fills it, as its runtime says it, once asked (`context`): its instructions, tools, notes, messages',
      ),
    files: z
      .array(z.object({ path: z.string().max(4096), tokens: tokenCount }))
      .max(200)
      .optional()
      .describe('The notes it read in (CLAUDE.md and the like), each with its tokens'),
    skills: z
      .array(z.object({ name: z.string().max(200), tokens: tokenCount }))
      .max(500)
      .optional(),
    servers: z
      .array(z.object({ name: z.string().max(200), tokens: tokenCount }))
      .max(200)
      .optional()
      .describe('The tools of each MCP server it has, their tokens'),
  }),
  'ContextUsage',
  'How full the agent’s context is, in tokens.',
);
export const conversationTask = named(
  z.object({ name: z.string(), summary: z.string() }),
  'Task',
  'What the agent is working on, in a name and a line.',
);
export const effort = named(
  z.object({ id: z.string(), name: z.string() }),
  'Effort',
  'A reasoning effort the model offers.',
);
export const runtimeModel = named(
  z.object({
    id: z.string(),
    name: z.string(),
    description: z.string().optional(),
    efforts: z
      .array(z.string().regex(/^[A-Za-z0-9._-]{1,40}$/))
      .optional()
      .describe('The efforts it offers, where its runtime says them; its own default when none is chosen'),
  }),
  'RuntimeModel',
  'A model the runtime offers.',
);

export const refusedCodes = [
  'protocol_unsupported',
  'turn_running',
  'approval_answered',
  'approval_unknown',
  'agent_unavailable',
  'invalid_message',
  'mode_invalid',
  'model_invalid',
  'forbidden',
  'rewind_unavailable',
  'panel_unavailable',
  'mcp_failed',
  'aside_unavailable',
  'task_failed',
] as const;

/** The panels an app can ask for (`panel`): what the runtime's own dialogs of those names show. */
export const panelNames = [
  'usage',
  'status',
  'memory',
  'hooks',
  'skills',
  'permissions',
  'plugins',
  'sandbox',
  'output-styles',
] as const;
const panelWords = z.string().max(500);
export const panelRow = named(
  z.object({
    label: panelWords,
    value: panelWords.optional(),
    note: panelWords.optional().describe('A word more, drawn smaller: where it is set, when it resets'),
    meter: z.number().min(0).max(1).optional().describe('How full it is, from 0 to 1, drawn as a bar'),
    tone: z.enum(['good', 'warn', 'bad']).optional(),
  }),
  'PanelRow',
  'One line of a panel, in plain words.',
);
export const panelSection = named(
  z.object({ title: panelWords.optional(), rows: z.array(panelRow).max(200) }),
  'PanelSection',
  'A group of a panel’s lines, under a title.',
);
export const backgroundTask = named(
  z.object({
    id: z.string().max(200),
    kind: z.string().max(40).describe('`shell`, `agent`, or the runtime’s own word for it'),
    title: z.string().max(300).describe('The command it runs, or what a subagent was asked'),
    status: z.enum(['running', 'done', 'failed', 'stopped']),
    startedAt: timestamp.optional(),
    endedAt: timestamp.optional(),
    output: z.string().max(4000).optional().describe('Its last lines, where the runtime says them'),
  }),
  'BackgroundTask',
  'Something the runtime runs in the background of the session: a shell command, a subagent.',
);
/** The actions on an MCP server an app can ask for (`mcp.act`). */
export const mcpActs = ['reconnect', 'enable', 'disable'] as const;

const later = z.boolean().optional().describe('Kept, and the runtime takes it as it next starts, not now');

const serverMessages = [
  named(
    z.object({ type: z.literal('state'), state: conversationState }),
    'StateMessage',
    'The conversation’s state: after each hello, and as it changes.',
  ),
  named(z.object({ type: z.literal('event'), event: conversationEvent }), 'EventMessage', 'An event of the log.'),
  named(
    z.object({ type: z.literal('delta'), kind: z.enum(['message', 'thought']), text }),
    'DeltaMessage',
    'More words of the reply or the thought streaming now; never logged.',
  ),
  named(
    z.object({ type: z.literal('progress'), message: z.string(), thought: z.string() }),
    'ProgressMessage',
    'Once after a hello’s events: what has streamed of the turn so far (empty when nothing has), which later deltas continue.',
  ),
  named(
    z.object({ type: z.literal('mcp'), servers: z.array(mcpServer) }),
    'McpMessage',
    'The MCP servers the agent’s session has and how each is, answering an `mcp` ask, to every app there. Never logged.',
  ),
  named(
    z.object({ type: z.literal('usage'), context: contextUsage }),
    'UsageMessage',
    'How full the agent’s context is: after each hello, and as the runtime says it. Never logged.',
  ),
  named(
    z.object({ type: z.literal('task'), task: conversationTask.nullable() }),
    'TaskMessage',
    'What the agent is working on: after each hello, and as it changes; null once cleared.',
  ),
  named(
    z.object({
      type: z.literal('mode'),
      mode: z.string(),
      modes: z.array(z.object({ id: z.string(), name: z.string(), description: z.string() })),
      later,
    }),
    'ModeMessage',
    'The conversation’s permission mode and the runtime’s modes: after each hello, and as it changes.',
  ),
  named(
    z.object({
      type: z.literal('model'),
      model: z.string().nullable(),
      effort: z.string().nullable(),
      efforts: z.array(effort),
      fast: z
        .boolean()
        .nullable()
        .optional()
        .describe('Whether it answers in fast mode; null or absent where its runtime has none'),
      later,
    }),
    'ModelMessage',
    'The conversation’s model and effort, and the efforts its model offers: after each hello, and as they change.',
  ),
  named(
    z.object({ type: z.literal('models'), models: z.array(runtimeModel), current: z.string().optional() }),
    'ModelsMessage',
    'The models the runtime offers, and the one the agent runs now.',
  ),
  named(
    z.object({
      type: z.literal('starting'),
      why: z
        .enum(startingReasons)
        .optional()
        .describe('update: the runtime was updated; sign-in: the runtime needed its sign-in again'),
    }),
    'StartingMessage',
    'The agent is starting again in place: what the person types meanwhile is held and delivered once it is back. Sent only to an app whose hello names `starting`.',
  ),
  named(
    z.object({ type: z.literal('unqueued'), id: messageId, withdrawn: z.boolean() }),
    'UnqueuedMessage',
    'The answer to an `unqueue`, to the app that asked: `withdrawn` when the message was taken back before the turn read it (it is not logged); false when the turn already read it, or it is unknown.',
  ),
  named(
    z.object({
      type: z.literal('refused'),
      code: z.enum(refusedCodes),
      reason: z
        .string()
        .optional()
        .describe(
          'With `agent_unavailable`: why (starting, ended, `terminal` for a terminal agent, which has none, …); with `mcp_failed`, the runtime’s words',
        ),
    }),
    'RefusedMessage',
    'What the app asked can’t be done now.',
  ),
  named(
    z.object({ type: z.literal('panel'), name: z.enum(panelNames), sections: z.array(panelSection).max(20) }),
    'PanelMessage',
    'The answer to a `panel` ask, to the app that asked only: what the runtime’s dialog of that name shows, in sections of lines. Never logged.',
  ),
  named(
    z.object({ type: z.literal('aside'), id: messageId, text: z.string().describe('The answer, as Markdown') }),
    'AsideMessage',
    'The answer to an `aside`, by its id, to the app that asked only. Never logged: the conversation is left as it was.',
  ),
  named(
    z.object({ type: z.literal('tasks'), tasks: z.array(backgroundTask).max(100).describe('The newest first') }),
    'TasksMessage',
    'What runs in the background of the session, and what ran there: to the app that asked (`tasks`), and to every app there whenever a task starts, ends or is stopped. Never logged.',
  ),
] as const;

/** What the engine says to an app. */
export const serverMessage = named(
  z.discriminatedUnion('type', serverMessages),
  'ServerMessage',
  'What the engine says to an app.',
  [
    {
      type: 'state',
      state: {
        protocol: 1,
        agent: { id: 'agt-0123456789ab', name: 'Docs' },
        turn: 'idle',
        approval: null,
        commands: [{ name: 'compact', description: 'Compact the conversation' }],
        last: 2,
        accepts: ['steer', 'mode', 'model'],
      },
    },
    {
      type: 'event',
      event: { n: 1, at: '2026-01-01T00:00:00.000Z', kind: 'user', text: 'Which tests cover sign-in?' },
    },
    { type: 'delta', kind: 'message', text: 'Two ' },
    { type: 'progress', message: 'Two ', thought: '' },
    { type: 'usage', context: { used: 84000, size: 200000 } },
    { type: 'refused', code: 'agent_unavailable', reason: 'starting' },
  ],
);
export type ServerMessage = z.infer<typeof serverMessage>;

export const appHello = named(
  z
    .object({
      type: z.literal('hello'),
      protocol: z.number().int(),
      since: z.number().int().min(0),
      features: z
        .array(z.string().min(1).max(40))
        .max(32)
        .optional()
        .describe('What the app reads beyond protocol 1’s first kinds (`conversationFeatures`)'),
    })
    .strict(),
  'Hello',
  'First on every connection: the protocol, the number of the last event the app has, and what it reads.',
);
export const appPrompt = named(
  z.object({ type: z.literal('prompt'), text: z.string().min(1).max(100_000), id: messageId.optional() }).strict(),
  'Prompt',
  'The person’s message: a turn, or (with a turn running) refused `turn_running`.',
);
export const appSteer = named(
  z.object({ type: z.literal('steer'), text: z.string().min(1).max(100_000), id: messageId.optional() }).strict(),
  'Steer',
  'A message for the running turn, read at its next step; with no turn running, a prompt. Only to an agent whose state `accepts` `steer`.',
);
export const appAnswer = named(
  z
    .object({
      type: z.literal('answer'),
      approval: z.string().min(1).max(200),
      option: z.string().min(1).max(200).optional(),
      answers: questionAnswers
        .optional()
        .describe('For an approval with `questions`: an answer to each of them, in place of `option`'),
    })
    .strict(),
  'Answer',
  'The person’s answer to an approval, by its id: one of its options, or, where it asks questions, an answer to each (`answers`). One of the two, never both.',
);
export const appContext = named(
  z.object({ type: z.literal('context') }).strict(),
  'ContextAsk',
  'What fills the context: answered with a `usage` message carrying its parts, where the runtime says them.',
);
export const appMcp = named(
  z.object({ type: z.literal('mcp') }).strict(),
  'McpAsk',
  'The MCP servers the session has: answered with an `mcp` message, where the runtime says them. Only to an agent whose state `accepts` `mcp`.',
);
export const appPanel = named(
  z.object({ type: z.literal('panel'), name: z.enum(panelNames) }).strict(),
  'PanelAsk',
  'What one of the runtime’s dialogs shows (its usage, status, memory …): answered with a `panel` message to this app only, or refused `panel_unavailable`. The runtime is started for it when it isn’t running. Only to an agent whose state `accepts` `panel`.',
);
export const appMcpAct = named(
  z.object({ type: z.literal('mcp.act'), server: z.string().min(1).max(200), act: z.enum(mcpActs) }).strict(),
  'McpAct',
  'Reconnects, enables or disables one of the session’s MCP servers, by its name: the fresh list follows as an `mcp` message to every app there, or it is refused `mcp_failed` with the runtime’s words. Only to an agent whose state `accepts` `mcp.act`.',
);
export const appAside = named(
  z.object({ type: z.literal('aside'), id: messageId, text: z.string().min(1).max(10_000) }).strict(),
  'AsideAsk',
  'A side question about the conversation, answered apart from it (`aside`, to this app only) and never part of it; asked while a turn runs or with none. Refused `aside_unavailable` when it can’t be answered. Only to an agent whose state `accepts` `aside`.',
);
export const appTasks = named(
  z.object({ type: z.literal('tasks') }).strict(),
  'TasksAsk',
  'What runs in the background of the session: answered with a `tasks` message. Only to an agent whose state `accepts` `tasks`.',
);
export const appTaskStop = named(
  z.object({ type: z.literal('task.stop'), id: z.string().min(1).max(200) }).strict(),
  'TaskStop',
  'Stops a background task, by its id: the fresh list follows as a `tasks` message, or it is refused `task_failed`. Only to an agent whose state `accepts` `tasks`.',
);
export const appCancel = named(
  z.object({ type: z.literal('cancel') }).strict(),
  'Cancel',
  'Stop: the running turn ends, and what waits for it is dropped.',
);
export const appMode = named(
  z.object({ type: z.literal('mode'), mode: z.string().regex(/^[a-z][a-z-]{0,31}$/) }).strict(),
  'ModeChoice',
  'The conversation’s permission mode, one of the runtime’s (`mode`); one it doesn’t have is refused `mode_invalid`.',
);
export const appModel = named(
  z
    .object({
      type: z.literal('model'),
      model: z.string().min(1).max(200).optional(),
      effort: z
        .string()
        .regex(/^[A-Za-z0-9._-]{1,40}$/)
        .optional(),
      fast: z.boolean().optional().describe('Fast mode on or off, where its runtime has it'),
    })
    .strict()
    .refine((message) => message.model !== undefined || message.effort !== undefined || message.fast !== undefined, {
      message: 'a model, an effort or fast mode',
    }),
  'ModelChoice',
  'The conversation’s model, its effort, fast mode, or several; one the runtime doesn’t offer is refused `model_invalid`.',
);

export const appUnqueue = named(
  z.object({ type: z.literal('unqueue'), id: messageId }).strict(),
  'Unqueue',
  'Takes back a message `state.queued` lists, before the turn reads it: answered `unqueued`, to this app only. Only to an agent whose state `accepts` `queue`.',
);
export const appSendNow = named(
  z.object({ type: z.literal('send-now'), id: messageId }).strict(),
  'SendNow',
  'The running turn makes way for a message `state.queued` lists, which then runs: its `user` event follows. Nothing is cancelled, and nothing is answered. Not while an approval waits. Only to an agent whose state `accepts` `queue`.',
);
export const appRewind = named(
  z
    .object({
      type: z.literal('rewind'),
      event: z.number().int().min(1).describe('The `user` event to go back to just before; one with a `mark`'),
      files: z.boolean().describe('Its files go back to what they were when that message was sent'),
    })
    .strict(),
  'Rewind',
  'Takes the conversation back to just before one of the person’s messages: a `rewound` event says so. Refused `turn_running` while a turn runs or an approval waits, and `rewind_unavailable` when the event is not a `user` event with a `mark` still part of the conversation, or the runtime can’t go back there. Only to an agent whose state `accepts` `rewind`.',
);

/** What an app says to the engine. The engine refuses (`invalid_message`) a message or field it doesn't know. */
export const appMessage = named(
  z.discriminatedUnion('type', [
    appHello,
    appPrompt,
    appSteer,
    appAnswer,
    appCancel,
    appMode,
    appModel,
    appContext,
    appMcp,
    appMcpAct,
    appPanel,
    appAside,
    appTasks,
    appTaskStop,
    appUnqueue,
    appSendNow,
    appRewind,
  ]),
  'AppMessage',
  'What an app says to the engine.',
  [
    { type: 'hello', protocol: 1, since: 0, features: ['subagent'] },
    { type: 'prompt', text: 'Which tests cover sign-in?' },
    { type: 'answer', approval: 'toolu_03', option: 'allow' },
    { type: 'cancel' },
    { type: 'model', model: 'opus', effort: 'high' },
  ],
);
export type AppMessage = z.infer<typeof appMessage>;
