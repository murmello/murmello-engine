import { z } from 'zod';
import {
  agentActivity,
  agentId,
  agentNotice,
  agentRecord,
  agentSchemas,
  agentStates,
  agentWorktree,
  boardId,
  branchName,
  ownProfile,
  profileId,
  programStatus,
  runtimeType,
  terminalNamePattern,
  terminalRuntime,
  worktreeFinishes,
} from './agents.ts';
import {
  appMessage,
  approval,
  approvalOption,
  conversationEvent,
  conversationSchemas,
  messageId,
  serverMessage,
} from './conversation.ts';
import { external, type Refusal, type Route, reuse, route, type SchemaRegistry } from './route.ts';

/**
 * Every route an app uses for the agents on this computer: their records and lifecycle, conversation, terminal and
 * ports, files, git and worktree. The engine parses each body with the schema declared here.
 */
export const agentRouteSchemas: SchemaRegistry = z.registry();
const named = <T extends z.ZodType>(schema: T, id: string, description: string): T => {
  agentRouteSchemas.add(schema, { id, description });
  return schema;
};
for (const schema of [agentRecord, agentWorktree, agentActivity, agentNotice])
  reuse(agentRouteSchemas, agentSchemas, schema);
for (const schema of [approval, approvalOption, conversationEvent])
  reuse(agentRouteSchemas, conversationSchemas, schema);

/** A route about one agent: its id in the path. */
export const agentPath = z.object({ id: agentId }).strict();

const refuse = (status: number, code: string, when: string): Refusal => ({ status, code, when });
/** The refusals of several steps a route takes, each once. */
const all = (...lists: (Refusal | readonly Refusal[])[]): Refusal[] => {
  const kept = new Map<string, Refusal>();
  for (const each of lists.flat())
    kept.set(`${each.status} ${each.code}`, kept.get(`${each.status} ${each.code}`) ?? each);
  return [...kept.values()];
};

const agentNotFound = refuse(404, 'agent_not_found', 'No agent on this machine has that id');
const agentNotRunning = refuse(409, 'agent_not_running', "It isn't running");
const agentBusy = refuse(409, 'agent_busy', 'Its turn is running');

// Making and running agents.

const agentName = z
  .string()
  .min(1)
  .max(80)
  .refine((name) => !name.includes('\0'));
const fullPath = z
  .string()
  .min(1)
  .max(4096)
  .refine((path) => path.startsWith('/') || path.startsWith('~/'), 'a full path, or one from ~/')
  .refine((path) => !path.includes('\0'));

export const worktreeRequest = named(
  z
    .object({
      base: z.union([z.literal('current'), z.literal('default'), z.object({ branch: branchName }).strict()]).optional(),
      branch: branchName.optional(),
      finish: z.enum(worktreeFinishes).optional(),
      method: z.enum(['merge', 'squash']).optional(),
    })
    .strict(),
  'WorktreeRequest',
  'The worktree an agent works in: where it starts (by default the current branch), its branch (by default `murmello/<the agent’s name>`), what happens when it finishes a turn, and how its work lands.',
);

/** A terminal agent's program and its arguments, as it is run: the program first, by name or full path. */
const agentCommand = z
  .array(z.string().refine((word) => !word.includes('\0')))
  .min(1)
  .max(64)
  .refine((command) => command[0] !== '', 'the program first, not empty');

export const adoptWorktreeRequest = named(
  z
    .object({
      path: fullPath.describe('The worktree’s folder, on this machine'),
      check: z
        .boolean()
        .optional()
        .describe('true: only says whether it could be taken up, with the same refusals; nothing is recorded'),
    })
    .strict(),
  'AdoptWorktreeRequest',
  'The worktree an agent’s session moved into.',
);

export const reportDirectoryRequest = named(
  z.object({ path: fullPath.describe('The folder its session is in, on this machine') }).strict(),
  'ReportDirectoryRequest',
  'The folder an agent’s session is in.',
);

export const createAgentRequest = named(
  z
    .object({
      runtime: runtimeType,
      folder: fullPath.describe('The folder it works in, on this machine'),
      worktree: z
        .union([worktreeRequest, z.literal(false)])
        .optional()
        .describe('false or absent: in the folder itself'),
      name: agentName
        .optional()
        .describe('The person’s own name for it, which it keeps. Absent: `title`, else its folder’s name'),
      title: agentName
        .optional()
        .describe(
          'What it is called until its coding agent’s session has a title of its own (`reportTitle`), and what its worktree’s branch is named after: the app’s words for what it is first asked. Not used with `name`',
        ),
      mode: z.string().min(1).max(64).optional().describe('Its conversation’s first permission mode'),
      model: z
        .object({ model: z.string().min(1).max(200), effort: z.string().min(1).max(40) })
        .partial()
        .strict()
        .optional()
        .describe('Its first model and effort'),
      board: boardId.optional(),
      sandbox: z
        .boolean()
        .optional()
        .describe(
          'true: its shell commands run in its coding agent’s own sandbox, with no way out of it (they write only in its folder and reach only the hosts the person’s own settings allow), and neither they nor its file tools reach the engine’s own files. Only with a runtime that lists `sandbox`',
        ),
      command: agentCommand
        .optional()
        .describe(
          'With `terminal`, and only with it: the program it runs and its arguments, started in its folder through the person’s login shell (their profile and `PATH` apply). A terminal agent takes no `mode` or `model`',
        ),
      profile: z
        .union([profileId, z.literal(ownProfile)])
        .optional()
        .describe(
          'The profile it is made on (`listProfiles`), for good: only with `claude-code`, and never the Workspace agent’s, which only `openWorkspaceAgent` puts an agent on. Absent or `own`: the person’s own settings',
        ),
    })
    .strict()
    .refine(
      (request) =>
        request.runtime === terminalRuntime
          ? request.command !== undefined &&
            request.mode === undefined &&
            request.model === undefined &&
            request.sandbox !== true
          : request.command === undefined,
      'a command with `terminal`, and only with it; no mode, model or sandbox with it',
    ),
  'CreateAgentRequest',
  'A new agent: the coding agent it runs and the folder it works in. A request that breaks a rule its fields state is refused as `invalid_request`.',
);

export const agentAnswer = named(z.object({ agent: agentRecord }), 'AgentAnswer', 'One agent.');

export const forkAgentRequest = named(
  z
    .object({
      event: z
        .number()
        .int()
        .min(1)
        .describe(
          'The conversation event the fork goes up to: a reply of the agent’s, kept with everything before it; or a message of the person’s, left out with everything after it, its text given back as `draft`',
        ),
      name: agentName.optional().describe('Its name; the source’s name followed by ` fork` when absent'),
    })
    .strict(),
  'ForkAgentRequest',
  'Where an agent’s conversation is forked into a new agent.',
);
export const forkedAgent = named(
  z.object({
    agent: agentRecord,
    draft: z
      .string()
      .optional()
      .describe('The person’s message the fork went up to, for the new agent’s reply box, when it went up to one'),
  }),
  'ForkedAgent',
  'The new agent a fork made, and the message to put back in its reply box.',
);
export const agentList = named(
  z.object({ agents: z.array(agentRecord) }),
  'AgentList',
  'Every agent on this machine, ended ones included, newest first.',
);
export const restartAnswer = named(
  z.object({ agent: agentRecord, when: z.enum(['now', 'after-turn']) }),
  'RestartAnswer',
  'An agent restarting, now or once its turn ends.',
);
const renameAgentRequest = named(
  z.object({ name: agentName }).strict(),
  'RenameAgentRequest',
  'An agent’s name, as the person gives it.',
);
const reportTitleRequest = named(
  z.object({ title: z.string().min(1).max(200) }).strict(),
  'ReportTitleRequest',
  'The title of an agent’s session, as its coding agent has it.',
);
const agentBoardRequest = named(
  z.object({ board: boardId.nullable() }).strict(),
  'AgentBoardRequest',
  'The board an agent goes on, or null to take it off one.',
);
const attachmentQuery = z
  .object({
    name: z
      .string()
      .min(1)
      .max(255)
      .refine((text) => !text.includes('\0'))
      .describe("The file's name"),
  })
  .strict();
const attachment = named(
  z.object({ path: z.string().describe('Where it is: a full path the agent can read'), size: z.number().int() }),
  'Attachment',
  'A file added for an agent to read.',
);

export const inbox = named(
  z.object({
    items: z.array(
      z.object({
        agent: z.object({ id: agentId, name: z.string() }),
        what: z
          .string()
          .describe(
            "`approval`, `question` or `terminal`. More kinds may follow: an app shows one it doesn't know as an agent that needs the person",
          ),
        since: z.string().describe('Since when it has waited'),
        approval: approval
          .optional()
          .describe('With `approval` or `question`: the approval, as its conversation says it'),
        terminal: z
          .object({
            session: z.string().regex(terminalNamePattern),
            status: programStatus.describe('What its program says'),
          })
          .optional()
          .describe("With `terminal`: the terminal whose program says it can't go on without the person"),
      }),
    ),
  }),
  'Inbox',
  'What waits for the person, the longest waiting first. An agent has an item for each thing of its own that waits.',
);

// Live: the conversation, terminals and ports.

const conversationCloses = {
  1000: 'The conversation ended: after a refusal it names, or the agent ended',
  4403: 'The caller may no longer read here: another computer’s, once this machine’s level is lowered to `off`',
  1009: 'A frame over 1 MiB',
  1012: 'The engine is restarting: connect again, at once',
  1013: 'The app read too slowly (over 4 MiB waiting unread): connect again',
  4404: 'No agent on this machine has that id',
};

/** A page of the conversation's log: after an event, before one, or the latest. */
const conversationEventsQuery = z
  .object({
    since: z.coerce.number().int().min(0).optional().describe('The events numbered after this one, the oldest first'),
    before: z.coerce
      .number()
      .int()
      .min(1)
      .optional()
      .describe('The events numbered before this one, the latest of them'),
    limit: z.coerce.number().int().min(1).max(1000).optional().describe('How many events at most; 200 otherwise'),
  })
  .strict()
  .refine((query) => query.since === undefined || query.before === undefined, 'since or before, not both');
export const conversationEvents = named(
  z.object({
    events: z.array(conversationEvent).describe('The page, oldest first, each event as its conversation logged it'),
    last: z.number().int().min(0).describe('The number of the last event in the log; 0 when it has none'),
    more: z
      .boolean()
      .describe(
        'With `since`: events after the last one here are in the log. Otherwise: events before the first one here are',
      ),
  }),
  'ConversationEvents',
  "A page of an agent's conversation log.",
);

// Messages: to an agent from anyone, and from one agent to another along its board's lines.

export const messageText = z.string().min(1).max(100_000);
export const messageWhen = z
  .enum(['now', 'idle'])
  .describe(
    '`now` (the default): handed to the running turn, read at its next step, where the runtime takes a message mid-turn and nothing waits on the person. `idle`: it waits until no turn runs and nothing waits on the person',
  );
export const delivery = z
  .enum(['turn', 'handed', 'held', 'duplicate'])
  .describe(
    '`turn`: the agent was idle, and a turn started for it. `handed`: given to the running turn; if the turn ends without reading it, it waits as `held` does. `held`: it waits in the conversation (`state.held`) until no turn runs and nothing waits on the person, then goes as a turn; Stop drops it, said in a notice. `duplicate`: a message with that id was taken already, and nothing happened',
  );
export const sendMessageRequest = named(
  z
    .object({
      text: messageText,
      id: messageId
        .optional()
        .describe('The sender’s own id for the message: sent again, it is taken once. Made by the engine when absent'),
      when: messageWhen.optional(),
    })
    .strict(),
  'SendMessageRequest',
  'A message for an agent, as if the person typed it.',
);
export const sendAsAgentRequest = named(
  z
    .object({
      to: z
        .string()
        .min(1)
        .max(64)
        .describe('The agent it goes to: its id, or its handle on the board (`PromptSender`)'),
      text: messageText,
      when: messageWhen.optional(),
    })
    .strict(),
  'SendAsAgentRequest',
  'A message from one agent to another on its board.',
);
export const messageSent = named(
  z.object({ id: messageId, delivery }),
  'MessageSent',
  'A message the agent’s conversation took: its id (the `user` event it becomes carries it in `ids`) and what became of it.',
);
const peerList = named(
  z.object({
    peers: z.array(
      z.object({
        agent: agentId,
        name: z.string(),
        handle: z.string().describe('Its handle on the board'),
        state: z.enum(agentStates),
        may: z
          .array(z.enum(['delegate_task', 'send_message']))
          .describe('What the agent may do to it: what the line between them carries, or everything for the lead'),
      }),
    ),
  }),
  'PeerList',
  'The agents on its board an agent may send a message to, in the order they were made; ended ones left out.',
);

/** A shell's place in a terminal route's path: `shell`, `shell-2`, `shell-3` … */
const terminalPath = z.object({ id: agentId, name: z.string().regex(terminalNamePattern) }).strict();
/** The terminal's query, each value as text. A value the engine can't read is its default, never refused. */
const terminalQuery = z
  .object({
    cols: z.string().optional().describe('Its width, 1 to 1000; 80 otherwise'),
    rows: z.string().optional().describe('Its height, 1 to 1000; 24 otherwise'),
    status: z
      .literal('1')
      .optional()
      .describe('The app reads `status` messages: what the terminal’s program says it is doing'),
  })
  .strict();
const terminalOutputQuery = z
  .object({
    lines: z.coerce.number().int().min(1).max(10_000).optional().describe('How many of the last lines; 200 otherwise'),
  })
  .strict();
export const terminalRecord = named(
  z.object({
    name: z.string().regex(terminalNamePattern),
    folder: z.string().describe('Where its shell started'),
    startedAt: z.string(),
    status: programStatus.nullable().describe('What its program says it is doing; null when it has said nothing'),
  }),
  'Terminal',
  'A shell beside an agent, in its folder or worktree.',
);
export const terminalList = named(
  z.object({ terminals: z.array(terminalRecord) }),
  'TerminalList',
  'The shells beside an agent, the first opened first.',
);
export const terminalOutput = named(
  z.object({
    name: z.string(),
    text: z
      .string()
      .describe('Its last lines as plain text, colours and cursor moves taken out: what was typed and what it printed'),
    truncated: z.boolean().describe('Earlier lines were left out'),
  }),
  'TerminalOutput',
  'What a terminal shows: what the person ran in it and what came out, as the agent reads it too.',
);
const terminalCommandsQuery = z
  .object({
    last: z.coerce.number().int().min(1).max(50).optional().describe('How many of the last commands; 10 otherwise'),
    lines: z.coerce
      .number()
      .int()
      .min(1)
      .max(10_000)
      .optional()
      .describe('How many of the last lines of each one’s output; 200 otherwise'),
  })
  .strict();
export const terminalCommand = named(
  z.object({
    line: z.string().nullable().describe('The line as it was typed; null when its shell didn’t say'),
    output: z
      .string()
      .describe(
        'What it printed, as plain text, colours and cursor moves taken out: its last lines, of its last 128 KiB',
      ),
    truncated: z.boolean().describe('Earlier lines of its output were left out'),
    exit: z.number().int().nullable().describe('Its exit code; null while it runs, or when its shell didn’t say'),
    startedAt: z.string(),
    endedAt: z.string().nullable().describe('Null while it runs'),
  }),
  'TerminalCommand',
  'One command a shell ran: its line, what it printed and how it ended, with no prompt or other command around it.',
);
export const terminalCommands = named(
  z.object({
    name: z.string(),
    marked: z
      .boolean()
      .describe(
        'Its shell marks where each command starts and ends, so its commands are kept. False for a shell the engine couldn’t teach to (neither zsh nor bash), for a terminal agent’s program, and for a terminal opened by an engine from before commands were kept: such a terminal has no commands here, and is read as text (`readTerminal`)',
      ),
    commands: z.array(terminalCommand).describe('The oldest first; one still running is the last'),
  }),
  'TerminalCommands',
  'The last commands run in a terminal, as its shell marked them. The terminal keeps its last 50.',
);
const terminalNotFound = refuse(404, 'terminal_not_found', 'The agent has no terminal of that name');

const terminalAppMessage = named(
  z.object({
    type: z.literal('resize'),
    cols: z.number().int().min(1).max(1000),
    rows: z.number().int().min(1).max(1000),
  }),
  'TerminalAppMessage',
  "The terminal's size changed. Anything else an app sends as text is ignored.",
);
const unavailable = z.object({
  type: z.literal('refused'),
  code: z.literal('agent_unavailable'),
  reason: z.string().describe('Why: its state'),
});

const terminalServerMessage = named(
  z.discriminatedUnion('type', [
    z.object({
      type: z.literal('exit'),
      code: z.number().int().nullable().describe("The program's exit code; null where a signal ended it"),
    }),
    unavailable,
  ]),
  'TerminalServerMessage',
  "The program ended, or the terminal couldn't open; the connection closes after either.",
);
const terminalStatusMessage = named(
  z.object({
    type: z.literal('status'),
    status: programStatus.nullable().describe("The program's own record; null when it has said nothing, or ended"),
    records: z
      .record(z.string(), programStatus)
      .describe('Each record it named by an id, a `/` making one a child of another'),
  }),
  'TerminalStatusMessage',
  "What the terminal's program says it is doing: sent as the terminal opens and whenever it changes, to an app that asked with `status=1`.",
);

export const portPath = z
  .object({
    id: agentId,
    port: z
      .string()
      .regex(/^[1-9][0-9]{0,4}$/)
      .describe('1 to 65535'),
  })
  .strict();
const portList = named(
  z.object({ ports: z.array(z.object({ port: z.number().int(), process: z.string().optional() })) }),
  'PortList',
  'The ports an agent’s processes listen on.',
);
const portStreamAppMessage = named(z.never(), 'PortStreamAppMessage', "Nothing: an app's bytes go in binary frames.");
const portStreamServerMessage = named(
  z.discriminatedUnion('type', [z.object({ type: z.literal('connected') }), unavailable]),
  'PortStreamServerMessage',
  "Connected to the port, or couldn't be; the connection closes after a refusal.",
);

// Work: files.

const filesCursor = z
  .string()
  .regex(/^o:\d{1,7}$/)
  .optional()
  .describe('Where the last page ended (its `next`)');
const filesPath = z.string().describe('A path in its folder: at most 4096 bytes; no empty, ., .., or .git part');
const filesListQuery = z
  .object({
    path: filesPath.optional(),
    cursor: filesCursor,
    limit: z.coerce.number().int().min(1).max(500).optional(),
  })
  .strict();
const filesSearchQuery = z
  .object({
    q: z
      .string()
      .min(1)
      .max(200)
      .refine((text) => !text.includes('\0')),
    cursor: filesCursor,
  })
  .strict();
const filesPathQuery = z.object({ path: filesPath }).strict();
/** The most a file written takes, in bytes. */
export const fileWriteLimit = 20 * 1024 * 1024;
const filesWriteQuery = z
  .object({
    path: filesPath.min(1),
    replaces: z.iso
      .datetime()
      .optional()
      .describe(
        "Its modified time as it was read (a preview's `modified`): the file is replaced only while it is still that file. Absent: a new file",
      ),
  })
  .strict();
const filesFolderRequest = named(
  z.object({ path: filesPath.min(1) }).strict(),
  'FilesFolderRequest',
  'A new folder, by its path in the agent’s folder.',
);
const fileEntryKind = z.enum(['file', 'folder', 'link', 'other']);
const fileWritten = named(
  z.object({
    path: z.string(),
    size: z.number().int(),
    modified: z.string().nullable().describe('What `replaces` names to write it again'),
  }),
  'FileWritten',
  'A file as it is once written.',
);
const folderMade = named(z.object({ path: z.string() }), 'FolderMade', 'A new folder.');
const fileList = named(
  z.object({
    path: z.string(),
    total: z.number().int(),
    next: z.string().nullable(),
    entries: z.array(
      z.object({
        name: z.string(),
        kind: fileEntryKind,
        size: z.number().int().nullable(),
        modified: z.string().nullable(),
      }),
    ),
  }),
  'FileList',
  "A folder's entries, a page at a time.",
);
const fileSearch = named(
  z.object({
    query: z.string(),
    total: z.number().int(),
    partial: z.boolean(),
    next: z.string().nullable(),
    matches: z.array(
      z.object({
        path: z.string(),
        kind: fileEntryKind,
        size: z.number().int().nullable(),
        modified: z.string().nullable(),
      }),
    ),
  }),
  'FileSearch',
  'The files whose names match, a page at a time.',
);
const filePreview = named(
  z.object({
    path: z.string(),
    size: z.number().int(),
    modified: z.string().nullable(),
    preview: z.discriminatedUnion('kind', [
      z.object({ kind: z.literal('text'), contentType: z.enum(['text/markdown', 'text/plain']), text: z.string() }),
      z.object({
        kind: z.literal('image'),
        contentType: z.string(),
        width: z.number().int().optional(),
        height: z.number().int().optional(),
        data: z.string().describe('base64'),
      }),
      z.object({
        kind: z.literal('none'),
        contentType: z.literal('application/octet-stream'),
        why: z.enum(['binary', 'too-large']),
      }),
    ]),
  }),
  'FilePreview',
  "A file shown: its text, an image, or why it can't be.",
);

const files = [
  agentNotFound,
  refuse(400, 'files_path_invalid', 'Not a path in its folder'),
  refuse(503, 'files_unavailable', "Its files couldn't be read just now"),
];
const notFile = refuse(409, 'files_not_a_file', 'That is a folder');
const notFolder = refuse(409, 'files_not_a_folder', 'That is a file');
const fileNotFound = refuse(404, 'file_not_found', 'Nothing there');
const filesWriting = [
  ...files,
  refuse(404, 'file_not_found', "The folder it goes in isn't there"),
  notFolder,
  refuse(409, 'files_exists', 'Something there has that name already'),
];

// Work: git.

const repoPath = z
  .string()
  .min(1)
  .max(4096)
  .refine((path) => !path.includes('\0'))
  .describe("A repository's folder, relative to the agent's");
const gitBranch = z
  .string()
  .min(1)
  .max(200)
  .regex(/^[A-Za-z0-9._/-]+$/)
  .refine((name) => !name.startsWith('-') && !name.includes('..'));
const repositoryQuery = z.object({ repository: repoPath }).strict();
const gitChangesQuery = z
  .object({
    repository: repoPath,
    base: gitBranch.optional().describe('The branch compared with; the usual one (`usual` in the answer) when absent'),
    commit: z
      .string()
      .regex(/^[0-9a-f]{7,40}$/)
      .optional()
      .describe('One commit alone; with `since`, the newest of a run of commits'),
    since: z
      .string()
      .regex(/^[0-9a-f]{7,40}$/)
      .optional()
      .describe('With `commit`: the oldest of the run, an ancestor of `commit`; the run is shown as one change'),
    uncommitted: z
      .enum(['true', 'false'])
      .optional()
      .describe('`true`: only what isn’t committed yet, files git doesn’t know yet included'),
    turn: z
      .enum(['true', 'false'])
      .optional()
      .describe(
        '`true`: only what changed in the folder since the agent’s turn in progress, or its last one, began, whatever changed it and committed since or not. Never with `commit`, `since` or `uncommitted`. No files when the answer’s `turn` is null',
      ),
    whitespace: z
      .enum(['show', 'hide'])
      .optional()
      .describe(
        '`hide`: a change that is only of whitespace is left out, whatever else is asked: of each file’s lines and of its counts, and a file with no other change isn’t listed. A file git doesn’t know yet is whole all the same. `show`, or absent: every change',
      ),
  })
  .strict();
const gitBranchQuery = z
  .object({
    repository: repoPath,
    branch: gitBranch.describe("One of the repository's own branches, never the one it is on"),
  })
  .strict();
const commitMessage = z
  .string()
  .trim()
  .min(1)
  .max(5000)
  .refine((text) => !text.includes('\0'));
const gitCommitRequest = named(
  z.object({ repository: repoPath, message: commitMessage }).strict(),
  'GitCommitRequest',
  'Commits what changed in a repository.',
);
const gitRevertRequest = named(
  z
    .object({
      repository: repoPath,
      file: repoPath,
      base: gitBranch
        .optional()
        .describe('The branch its changes were compared with; the usual one, as the changes say it, when absent'),
      hunk: z
        .object({ index: z.number().int().min(0).max(10_000), header: z.string().min(1).max(200) })
        .strict()
        .optional(),
    })
    .strict(),
  'GitRevertRequest',
  'Puts a file, or one hunk of it, back as it was.',
);
const gitSwitchRequest = named(
  z.object({ repository: repoPath, branch: gitBranch }).strict(),
  'GitSwitchRequest',
  "The branch a repository switches to: one only on origin is brought in under its own name, following it. What isn't committed comes along.",
);
const gitCreateBranchRequest = named(
  z.object({ repository: repoPath, name: gitBranch, from: gitBranch }).strict(),
  'GitCreateBranchRequest',
  "A new branch, started from another and switched to. What isn't committed comes along.",
);
const gitRenameBranchRequest = named(
  z.object({ repository: repoPath, branch: gitBranch, name: gitBranch }).strict(),
  'GitRenameBranchRequest',
  "A branch of the repository's and its new name.",
);
const gitMergeRequest = named(
  z.object({ repository: repoPath, from: gitBranch }).strict(),
  'GitMergeRequest',
  'The branch merged into the one the repository is on. Nothing may be uncommitted when it brings anything in; one that stops at a conflict is undone.',
);
const gitRebaseRequest = named(
  z.object({ repository: repoPath, onto: gitBranch }).strict(),
  'GitRebaseRequest',
  'The branch the one the repository is on is rebased onto. Nothing may be uncommitted when it moves anything; one that stops at a conflict is undone.',
);
const gitBranches = named(
  z.object({
    branches: z.object({
      repository: z.string(),
      current: z.string().nullable(),
      defaultBranch: z.string().nullable(),
      branches: z.array(
        z.object({
          name: z.string().describe("Origin's without `origin/`"),
          local: z.boolean().describe('The repository has it'),
          remote: z.boolean().describe('origin has it'),
          upstream: z.string().nullable().describe('The branch it follows, as `origin/main`; null when none'),
          ahead: z.number().int().describe('Commits it has that the one it follows lacks'),
          behind: z.number().int().describe('Commits the one it follows has that it lacks'),
        }),
      ),
    }),
  }),
  'GitBranches',
  "A repository's branches, latest first.",
);
const gitBranchesAfter = named(
  gitBranches.extend({
    changed: z
      .boolean()
      .describe(
        'False when there was nothing to do: a switch to the branch the repository is on, or a merge or rebase of a branch this one already holds',
      ),
  }),
  'GitBranchesAfter',
  "A repository's branches after an operation on them, and whether it changed anything.",
);
const gitRepositoryRequest = named(
  z.object({ repository: repoPath }).strict(),
  'GitRepositoryRequest',
  'The repository asked of.',
);
const gitWorktrees = named(
  z.object({
    worktrees: z.array(
      z.object({
        path: z.string().describe('Its folder, a full path'),
        branch: z.string().nullable().describe('The branch checked out there; null when none'),
        head: z.string().nullable(),
        main: z.boolean().describe("The repository's main folder"),
        here: z.boolean().describe("The one the agent's folder is in"),
        locked: z.boolean(),
        gone: z.boolean().describe('Its folder is gone: git lists it until it is removed'),
        uncommitted: z
          .number()
          .int()
          .min(0)
          .nullable()
          .describe("How many of its files are changed or new and not committed; null where it couldn't be read"),
        changed: z
          .array(z.string())
          .describe('The first of them, at most 20, each as `git status --porcelain` says it'),
        ahead: z
          .number()
          .int()
          .min(0)
          .nullable()
          .describe('Commits it holds that the default branch lacks; null where the repository has none'),
        loose: z
          .number()
          .int()
          .min(0)
          .describe('On no branch: commits it holds that no branch, tag or remote does, which go with it'),
        committedAt: z
          .number()
          .int()
          .nullable()
          .describe('When its last commit was made, in seconds since 1970; null where it has none'),
        agents: z
          .array(z.object({ id: agentId, name: z.string(), state: z.enum(agentStates) }))
          .describe('The agents whose folder, or whose session, is in it'),
        programs: z
          .array(z.string())
          .describe(
            "The programs running in it, by name, at most 6, where this computer says; never the agent's own worktree's",
          ),
      }),
    ),
  }),
  'GitWorktrees',
  "A repository's worktrees, its main folder first, and what each holds.",
);
const gitAddWorktreeRequest = named(
  z.object({ repository: repoPath, branch: gitBranch, from: gitBranch.optional() }).strict(),
  'GitAddWorktreeRequest',
  'A worktree on a branch, made beside the repository (`<repository>.worktrees/<branch>`): a branch the repository has is checked out there, else it is started from `from`.',
);
const gitWorktreeQuery = z
  .object({ repository: repoPath, path: repoPath.describe("The worktree's folder, a full path") })
  .strict();
const gitRemoveWorktreeQuery = z
  .object({
    repository: repoPath,
    path: repoPath.describe("The worktree's folder, a full path"),
    uncommitted: z
      .enum(['commit', 'discard'])
      .optional()
      .describe(
        'What becomes of what it holds uncommitted: committed to its branch first, with `message`, or gone with the folder; the removal is refused when absent',
      ),
    message: z.string().min(1).max(5000).optional().describe("The commit's message, with `uncommitted=commit` only"),
  })
  .strict();
const gitWorktreeSize = named(
  z.object({ bytes: z.number().int().min(0) }),
  'GitWorktreeSize',
  'What a worktree takes on disk.',
);
const pullRequestsReady = named(
  z.object({
    pullRequests: z
      .enum(['ready', 'missing', 'signed-out'])
      .describe("Whether this computer's GitHub CLI (`gh`) is there and signed in"),
  }),
  'PullRequestsReady',
  'Whether pull requests can be opened from here.',
);
const pullRequestRequest = named(
  z
    .object({
      repository: repoPath,
      head: gitBranch.describe('The branch asked to be merged, pushed first'),
      base: gitBranch.describe('The branch it is asked into'),
      title: z.string().trim().min(1).max(300),
      body: z.string().max(60_000).optional(),
      draft: z.boolean().optional(),
    })
    .strict(),
  'PullRequestRequest',
  'A pull request, opened through the GitHub CLI and its sign-in on this computer.',
);
const pullRequestOpened = named(
  z.object({
    pullRequest: z.object({
      url: z.string(),
      existed: z.boolean().describe('One was open already for these branches: this is its address'),
    }),
  }),
  'PullRequestOpened',
  'The pull request opened, or the one open already.',
);
const pullRequestNumber = z
  .number()
  .int()
  .min(1)
  .describe('Its number; the one of the branch the repository is on when absent');
const pullRequestQuery = z
  .object({
    repository: repoPath,
    number: z
      .string()
      .regex(/^[1-9][0-9]{0,9}$/)
      .optional()
      .describe('The number of the pull request asked for; the one of the branch the repository is on when absent'),
  })
  .strict();
const currentPullRequest = named(
  z.object({
    pullRequest: z
      .record(z.string(), z.unknown())
      .nullable()
      .describe(
        'As the GitHub CLI says it (`gh pr view --json`): number, title, url, state, isDraft, baseRefName, headRefName, headRepositoryOwner, mergeable, reviewDecision, statusCheckRollup, reviews, comments, additions, deletions, changedFiles, author, body, createdAt, mergedAt, mergedBy, mergeCommit. Asked with no number, it is the one of the branch the repository is on: one still open before a later one that is merged or closed. Null when the branch has none.',
      ),
    github: z.boolean().describe('The repository is on GitHub: false when no remote of it is'),
    branch: z.string().nullable().describe('The branch the repository is on; null when it is on none'),
    pullRequests: z
      .array(z.record(z.string(), z.unknown()))
      .describe(
        'Every pull request asked from the same branch as the one shown, itself among them, the latest first, as the GitHub CLI says them (`gh pr list --json`): number, title, url, state, isDraft, baseRefName, createdAt. Empty when the branch has none.',
      ),
    runs: z
      .array(z.record(z.string(), z.unknown()))
      .nullable()
      .describe(
        'What the merge of the one shown started: the workflow runs on its merge commit, begun by the push or by what followed it within two hours, the latest first, as the GitHub CLI says them (`gh run list --json`): databaseId, workflowName, displayTitle, event, status, conclusion, url, createdAt, startedAt, updatedAt. Empty when it started none, or none yet. Null unless it is merged, or when they could not be read.',
      ),
  }),
  'CurrentPullRequest',
  'A pull request of a repository, the others of its branch, and what its merge started.',
);
const mergePullRequestRequest = named(
  z
    .object({
      repository: repoPath,
      method: z.enum(['merge', 'squash', 'rebase']),
      number: pullRequestNumber.optional(),
    })
    .strict(),
  'MergePullRequestRequest',
  'How a pull request is merged.',
);
const undraftPullRequestRequest = named(
  z.object({ repository: repoPath, number: pullRequestNumber.optional() }).strict(),
  'UndraftPullRequestRequest',
  'A draft pull request to mark ready for review.',
);
const diffLine = z.object({ kind: z.enum(['context', 'added', 'removed']), text: z.string() });
const gitChanges = named(
  z.object({
    changes: z.object({
      repository: z.string(),
      branch: z.string().nullable(),
      head: z.string().nullable(),
      defaultBranch: z.string().nullable(),
      base: z.string().nullable().describe('The branch compared with: the one asked, else the usual one'),
      usual: z
        .object({
          base: z.string().nullable().describe('Null when the repository has none of them'),
          from: z
            .enum(['pull-request', 'worktree', 'default'])
            .describe(
              '`pull-request`: the base of the open pull request of the branch the repository is on, once the engine has read it (in the background, so an answer soon after a branch is pushed may not have it yet). `worktree`: the branch the agent’s worktree started from. `default`: the repository’s default branch',
            ),
        })
        .describe(
          'What it is compared with when no `base` is asked, the branch the work will land in, and why: the first of the three that names a branch the repository still has, its own or origin’s',
        ),
      mergeBase: z.string().nullable(),
      commit: z.string().nullable(),
      uncommitted: z.boolean(),
      commits: z.array(
        z.object({ sha: z.string(), short: z.string(), author: z.string(), at: z.string(), subject: z.string() }),
      ),
      files: z.array(
        z.object({
          path: z.string(),
          oldPath: z.string().optional(),
          status: z.enum(['added', 'deleted', 'modified', 'renamed']),
          binary: z.boolean(),
          additions: z.number().int(),
          deletions: z.number().int(),
          hunks: z.array(
            z.object({
              header: z.string(),
              oldStart: z.number().int(),
              oldLines: z.number().int(),
              newStart: z.number().int(),
              newLines: z.number().int(),
              lines: z.array(diffLine),
            }),
          ),
          cut: z
            .boolean()
            .describe(
              'Its lines were left out, the diff being too large to show them all: more than 20,000 of its lines changed, or they didn’t fit in the 2,000,000 bytes of a diff the engine reads. `hunks` is empty; the path, the status and the counts are as they would be',
            ),
        }),
      ),
      truncated: z
        .boolean()
        .describe('Some file is `cut`. Every file that changed is in `files` either way, however large the diff'),
      turn: z
        .object({ at: z.string().describe('When that turn began: ISO 8601') })
        .nullable()
        .describe(
          'The turn `turn=true` shows the changes since: the agent’s turn in progress, else its last one. Null when the engine kept nothing as it began: the agent has had no turn since the engine could keep one, its folder wasn’t in a repository then, or it is in another now (it moved into a worktree since)',
        ),
    }),
  }),
  'GitChanges',
  'What changed in a repository: against a base branch, in one commit or a run of them, or since the agent’s turn began.',
);
const gitStat = named(
  z.object({
    stat: z.object({
      repository: z.string(),
      branch: z.string().nullable(),
      base: z.string().nullable().describe('The usual base, as the changes say it'),
      files: z.number().int(),
      additions: z.number().int(),
      deletions: z.number().int(),
      uncommitted: z.boolean(),
    }),
  }),
  'GitStat',
  'How much changed in a repository.',
);
const gitCommitted = named(
  z.object({ commit: z.string().regex(/^[0-9a-f]{40}$/) }),
  'GitCommitted',
  'The commit made.',
);
const gitReverted = named(z.object({ reverted: z.literal(true) }), 'GitReverted', 'Put back.');
const repositories = named(
  z.object({
    repositories: z.array(
      z.object({
        path: z.string(),
        branch: z.string().nullable(),
        dirty: z.boolean(),
        origin: z.string().nullable().describe("Its remote's address"),
        ahead: z.number().int().optional(),
        behind: z.number().int().optional(),
      }),
    ),
  }),
  'Repositories',
  "The repositories in an agent's folder.",
);

const git = [
  agentNotFound,
  refuse(503, 'git_failed', 'Git failed'),
  refuse(404, 'not_a_repository', "That folder isn't a repository"),
];
const gitWriting = [agentBusy];
const branchNotFound = refuse(404, 'git_branch_not_found', 'No such branch');
const branchInUse = refuse(409, 'git_branch_in_use', 'It is checked out in another folder');
const changesInTheWay = refuse(409, 'git_changes_in_the_way', "What isn't committed would be overwritten");
const branchExists = refuse(409, 'git_branch_exists', 'A branch has that name');
const branchNameInvalid = refuse(400, 'git_branch_name_invalid', 'Git takes no branch of that name');
const remoteRefused = [
  refuse(409, 'git_no_remote', 'The repository has no remote'),
  refuse(403, 'git_remote_refused', 'The remote refused who you are, or wanted to be told'),
];
const ghRefused = [
  refuse(412, 'gh_missing', 'No GitHub CLI on this computer'),
  refuse(412, 'gh_signed_out', 'The GitHub CLI is signed in to no one'),
];
const joining = [
  branchNotFound,
  refuse(409, 'git_uncommitted', "Something isn't committed"),
  refuse(409, 'git_conflicts', 'It stopped at a conflict, and was undone'),
  changesInTheWay,
];

// Work: the worktree.

const worktreeMethod = z.enum(['merge', 'squash']);
const worktreeChoice = named(
  z
    .object({ finish: z.enum(worktreeFinishes).optional(), method: worktreeMethod.optional() })
    .strict()
    .refine((choice) => choice.finish !== undefined || choice.method !== undefined),
  'WorktreeChoice',
  'What happens when it finishes a turn, and how its work lands.',
);
const worktreeMergeRequest = named(
  z.object({ method: worktreeMethod.optional(), message: commitMessage.optional() }).strict(),
  'WorktreeMergeRequest',
  "Lands the worktree's branch.",
);
const worktree = named(
  z.object({
    worktree: z.object({
      path: z.string(),
      branch: z.string(),
      base: z.string().optional(),
      ahead: z.number().int(),
      behind: z.number().int(),
      changed: z.number().int(),
      conflicts: z.array(z.string()).optional(),
      outcome: z.enum(['status', 'current', 'merged', 'conflicts', 'landed', 'nothing']),
      commit: z.string().optional(),
      finish: z.enum(worktreeFinishes),
      method: worktreeMethod,
    }),
  }),
  'Worktree',
  "An agent's worktree, and what the last call did.",
);
const worktrees = [
  agentNotFound,
  refuse(404, 'no_worktree', 'It works in no worktree'),
  refuse(409, 'worktree_dirty', 'Its worktree has uncommitted changes'),
  refuse(409, 'no_base', 'Its base branch is gone'),
  refuse(409, 'merge_failed', 'Landing it failed'),
  refuse(409, 'update_failed', 'Updating it from its base failed'),
];

const agents = 'Agents';
const live = 'Live';
const work = 'Work';

export const agentRoutes: readonly Route[] = [
  route({
    operation: 'listAgents',
    method: 'GET',
    path: '/v1/agents',
    group: agents,
    conditional: true,
    summary: 'Every agent on this machine, ended ones included',
    answers: { 200: agentList },
    refusals: [],
  }),
  route({
    operation: 'createAgent',
    method: 'POST',
    path: '/v1/agents',
    group: agents,
    summary: 'Makes an agent; Start runs it',
    body: createAgentRequest,
    answers: { 201: agentAnswer },
    refusals: [
      refuse(404, 'folder_not_found', 'No folder at that path'),
      refuse(404, 'board_not_found', 'No board has that id'),
      refuse(404, 'profile_not_found', 'No profile has that id'),
      refuse(409, 'runtime_missing', "That coding agent isn't installed on this machine, or no driver drives it"),
      refuse(409, 'runtime_too_old', 'That coding agent is older than the release its driver speaks'),
      refuse(409, 'sandbox_unavailable', "A sandbox was asked for, and that coding agent's driver has none"),
      refuse(409, 'not_a_repository', "A worktree was asked for, and the folder isn't a repository"),
    ],
  }),
  route({
    operation: 'forkAgent',
    method: 'POST',
    path: '/v1/agents/{id}/fork',
    group: agents,
    summary: 'Forks an agent’s conversation into a new agent, up to one of its events',
    description:
      'The new agent holds a copy of the conversation up to that event, with a session of its coding agent’s own that remembers it; the source carries on untouched. It is made as `createAgent` makes one, copied from the source: the same coding agent, profile, mode, model and effort, sandboxed if the source is, on no board, and working in the folder the source’s coding agent was started in, as it is (a worktree of the source’s is worked in, not made again). It runs once its conversation is opened. Needs `start`.',
    params: agentPath,
    body: forkAgentRequest,
    answers: { 201: forkedAgent },
    refusals: [
      agentNotFound,
      refuse(409, 'agent_ended', 'It has ended'),
      refuse(
        409,
        'agent_unavailable',
        'It has no conversation, or its conversation couldn’t be started or didn’t answer',
      ),
      refuse(409, 'fork_unavailable', 'Its conversation can’t be forked at that event'),
    ],
  }),
  route({
    operation: 'getAgent',
    method: 'GET',
    path: '/v1/agents/{id}',
    group: agents,
    summary: 'One agent',
    params: agentPath,
    answers: { 200: agentAnswer },
    refusals: [agentNotFound],
  }),
  route({
    operation: 'endAgent',
    method: 'DELETE',
    path: '/v1/agents/{id}',
    group: agents,
    summary:
      'Ends an agent: its processes stop; its folder, worktree and conversation stay, until it has been ended for the engine’s `endedKeptDays`',
    params: agentPath,
    answers: { 200: agentAnswer },
    refusals: [agentNotFound],
  }),
  route({
    operation: 'deleteAgent',
    method: 'POST',
    path: '/v1/agents/{id}/purge',
    group: agents,
    summary:
      'Deletes an ended agent for good: its conversation, and its worktree’s checkout where it has one (its branch stays). Its folder stays. Again is 204',
    params: agentPath,
    answers: { 204: null },
    refusals: [agentNotFound, refuse(409, 'agent_not_ended', "It hasn't ended")],
  }),
  route({
    operation: 'startAgent',
    method: 'POST',
    path: '/v1/agents/{id}/start',
    group: agents,
    summary: 'Asks for an agent to run, or an ended one to run again; answered at once',
    description:
      'A terminal agent’s program starts at once, in its `agent` terminal; from then on its state is what the program reports through the Program Status Protocol: `working` is running, `blocked` waiting on the person (its terminal in `waitingTerminals`), `idle`, `done` or nothing said idle, `error` idle with the message as its reason, and the program’s end ended.',
    params: agentPath,
    answers: { 202: agentAnswer },
    refusals: [
      agentNotFound,
      refuse(409, 'agent_state_conflict', "It is already running, or can't start from where it is"),
      refuse(409, 'runtime_missing', "Its coding agent isn't installed on this machine, or its driver is gone"),
      refuse(404, 'folder_not_found', 'Its folder is gone'),
    ],
  }),
  route({
    operation: 'restartAgent',
    method: 'POST',
    path: '/v1/agents/{id}/restart',
    group: agents,
    summary: 'Restarts an agent in place, its conversation kept; after the running turn if there is one',
    description: 'A terminal agent’s program is ended and started again, now.',
    params: agentPath,
    answers: { 202: restartAnswer },
    refusals: [agentNotFound, refuse(409, 'agent_state_conflict', "It can't restart from where it is")],
  }),
  route({
    operation: 'setAgentBoard',
    method: 'POST',
    path: '/v1/agents/{id}/board',
    group: agents,
    summary: 'Puts an agent on a board, or takes it off one',
    params: agentPath,
    body: agentBoardRequest,
    answers: { 200: agentAnswer },
    refusals: [agentNotFound, refuse(404, 'board_not_found', 'No board has that id')],
  }),
  route({
    operation: 'renameAgent',
    method: 'PUT',
    path: '/v1/agents/{id}/name',
    group: agents,
    summary: 'Names an agent',
    description:
      'The person’s own name for it (`named`), kept from then on: its session’s title no longer names it. Its driver gives its coding agent’s session the same title when it next says one (`reportTitle`).',
    params: agentPath,
    body: renameAgentRequest,
    answers: { 200: agentAnswer },
    refusals: [agentNotFound],
  }),
  route({
    operation: 'reportTitle',
    method: 'PUT',
    path: '/v1/agents/{id}/title',
    group: agents,
    summary: 'Says the title of its session',
    description:
      'Asked by an agent’s own driver (`peer`) when its coding agent’s session has a title: the one its coding agent wrote for it, or what it was first asked, cut short. It becomes the agent’s name, cut to a name’s length, unless the person named it (`named`); the answer says which, so the driver can give the session the person’s name.',
    params: agentPath,
    body: reportTitleRequest,
    answers: { 200: agentAnswer },
    refusals: [agentNotFound],
  }),
  route({
    operation: 'addAttachment',
    method: 'POST',
    path: '/v1/agents/{id}/attachments',
    group: agents,
    summary: 'Adds a file to a message: it lands where the agent can read it, and the answer says where',
    params: agentPath,
    query: attachmentQuery,
    body: { raw: 'application/octet-stream' },
    answers: { 200: attachment },
    refusals: [
      agentNotFound,
      refuse(413, 'attachment_too_large', 'The file is larger than 20 MiB'),
      refuse(400, 'attachment_name_invalid', "The name can't be a file's"),
    ],
  }),
  route({
    operation: 'getInbox',
    method: 'GET',
    path: '/v1/inbox',
    group: agents,
    summary: 'What waits for the person on this machine, with what each says',
    description:
      "An approval is answered in its agent's conversation (`openConversation`), where the first answer wins; a terminal is answered in the terminal itself (`openTerminal`).",
    answers: { 200: inbox },
    refusals: [],
  }),
  route({
    operation: 'openConversation',
    method: 'GET',
    path: '/v1/agents/{id}/conversation',
    group: live,
    summary: "An agent's conversation: what it says as it happens, and what an app asks of it",
    description:
      "A WebSocket, one JSON message per text frame, as conversation.schema.json declares them: the app's hello names the last event it saw, and the engine resends from there. Needs `read`; each frame the app sends is let through as the caller may do it when it comes (an `answer` needs `answer`, the rest `send`). Opening the conversation of an agent never started brings it up, so it needs `start` too from another computer, and is refused `forbidden` before the upgrade without it.",
    params: agentPath,
    answers: {},
    refusals: [],
    socket: {
      app: external('conversation.schema.json#/$defs/AppMessage', appMessage),
      server: external('conversation.schema.json#/$defs/ServerMessage', serverMessage),
      closes: conversationCloses,
    },
  }),
  route({
    operation: 'readConversationEvents',
    method: 'GET',
    path: '/v1/agents/{id}/conversation/events',
    group: live,
    summary: "A page of an agent's conversation log, read without a connection",
    description:
      'With `since`, the first `limit` events after it; with `before`, the last `limit` events before it; with neither, the latest `limit`. At most one of `since` and `before`. Reading never starts or wakes the agent, and an ended agent is read as well.',
    params: agentPath,
    query: conversationEventsQuery,
    answers: { 200: conversationEvents },
    refusals: [agentNotFound],
  }),
  route({
    operation: 'sendMessage',
    method: 'POST',
    path: '/v1/agents/{id}/messages',
    group: live,
    summary: 'Sends an agent a message without a connection; it is never refused for a turn running',
    description:
      'The message goes in now when the agent is idle (a turn starts, waking the agent), is handed to the running turn, or waits until the conversation is idle (`delivery`). A message that waits is kept by the conversation, across restarts, so whoever sent it needn’t stay. Needs `send`, and from another computer `start` too for an agent never started, since the message brings it up (refused `forbidden` without it).',
    params: agentPath,
    body: sendMessageRequest,
    answers: { 202: messageSent },
    refusals: [
      agentNotFound,
      refuse(409, 'agent_ended', 'It has ended'),
      refuse(409, 'agent_unavailable', 'Its conversation couldn’t be started, or didn’t answer'),
    ],
  }),
  route({
    operation: 'sendAsAgent',
    method: 'POST',
    path: '/v1/agents/{id}/send',
    group: live,
    summary: 'This agent sends a message to another agent on its board, along the board’s lines',
    description:
      'Allowed when both are on the same board and a line from this agent to the other carries `send_message`, or one from the other to this agent does (an answer goes back without a line of its own), or either of them leads the board. Delivered as `sendMessage` delivers, the `user` event carrying `from`. Needs `peer`: an agent’s own driver holds it.',
    params: agentPath,
    body: sendAsAgentRequest,
    answers: { 202: messageSent },
    refusals: [
      agentNotFound,
      refuse(403, 'no_line', 'They aren’t on the same board, or no line there lets this agent send to the other'),
      refuse(409, 'agent_ended', 'The agent it goes to has ended'),
      refuse(409, 'agent_unavailable', 'The other agent’s conversation couldn’t be started, or didn’t answer'),
    ],
  }),
  route({
    operation: 'listPeers',
    method: 'GET',
    path: '/v1/agents/{id}/peers',
    group: live,
    summary: 'The agents on its board this agent may send a message to (`sendAsAgent`)',
    params: agentPath,
    answers: { 200: peerList },
    refusals: [agentNotFound],
  }),
  route({
    operation: 'listTerminals',
    method: 'GET',
    path: '/v1/agents/{id}/terminals',
    group: live,
    summary: 'The shells beside an agent',
    params: agentPath,
    answers: { 200: terminalList },
    refusals: [agentNotFound],
  }),
  route({
    operation: 'openTerminal',
    method: 'GET',
    path: '/v1/agents/{id}/terminals/{name}',
    group: live,
    summary: 'A shell beside an agent, opened in its folder when it has none of that name: its bytes both ways',
    description:
      'A WebSocket. The shell and what runs in it carry on when the connection ends, and when the engine restarts or is updated. An app that attaches again is first sent the terminal’s screen as it is, then what follows. A terminal agent’s `agent` terminal is attached to the same way while its holder runs, but never opened here: without one the request is refused before the upgrade.',
    params: terminalPath,
    query: terminalQuery,
    answers: {},
    refusals: [terminalNotFound],
    socket: {
      app: terminalAppMessage,
      server: terminalServerMessage,
      asked: { status: terminalStatusMessage },
      binary: "The terminal's bytes, both ways",
      closes: {
        1000: 'The program ended, or the terminal was refused',
        1012: 'The engine is restarting: attach again, at once; the terminal and its program carry on',
        4403: 'The caller may no longer reach terminals here: another computer’s, once this machine’s level is lowered below `control`; the terminal carries on',
        4404: 'No agent on this machine has that id',
      },
    },
  }),
  route({
    operation: 'readTerminal',
    method: 'GET',
    path: '/v1/agents/{id}/terminals/{name}/output',
    group: live,
    summary: 'What a terminal shows, as text: what was run in it and what came out',
    description:
      'Needs `terminal`, as opening it does: what a shell shows can hold what was typed in it. The agent reads the person’s terminals too, through its driver (`peer`).',
    params: terminalPath,
    query: terminalOutputQuery,
    answers: { 200: terminalOutput },
    refusals: [agentNotFound, terminalNotFound],
  }),
  route({
    operation: 'readTerminalCommands',
    method: 'GET',
    path: '/v1/agents/{id}/terminals/{name}/commands',
    group: live,
    summary: 'The last commands run in a terminal, each with its output and exit code',
    description:
      'A shell the engine starts (zsh or bash) writes a mark where its prompt begins, where a command starts to run and where it ends (operating system command 133), and the terminal keeps each command between them: one command’s own output and exit code, where `readTerminal` gives whatever the screen shows. The person’s own startup files are read as ever and are not changed. Needs `terminal`, as reading its text does; the agent reads them too, through its driver (`peer`).',
    params: terminalPath,
    query: terminalCommandsQuery,
    answers: { 200: terminalCommands },
    refusals: [agentNotFound, terminalNotFound],
  }),
  route({
    operation: 'closeTerminal',
    method: 'DELETE',
    path: '/v1/agents/{id}/terminals/{name}',
    group: live,
    summary: 'Ends a shell and what runs in it',
    params: terminalPath,
    answers: { 204: null },
    refusals: [
      agentNotFound,
      terminalNotFound,
      refuse(409, 'terminal_is_agent', 'It is a terminal agent’s program, which ending the agent ends'),
    ],
  }),
  route({
    operation: 'listPorts',
    method: 'GET',
    path: '/v1/agents/{id}/ports',
    group: live,
    summary: "The ports an agent's processes listen on",
    params: agentPath,
    answers: { 200: portList },
    refusals: [agentNotFound, agentNotRunning],
  }),
  route({
    operation: 'openPortStream',
    method: 'GET',
    path: '/v1/agents/{id}/ports/{port}/stream',
    group: live,
    summary: 'A connection to a port an agent listens on: its bytes both ways',
    description:
      'A WebSocket; closed after 10 minutes with nothing either way. Needs `terminal`: its bytes go both ways to whatever listens there (a dev server, a debugger, a database).',
    params: portPath,
    answers: {},
    refusals: [],
    socket: {
      app: portStreamAppMessage,
      server: portStreamServerMessage,
      binary: "The connection's bytes, both ways",
      closes: {
        1000: 'Refused, ended, or idle for 10 minutes',
        1011: 'The connection to the port failed',
        1012: 'The engine is restarting: connect again, at once',
        4403: 'The caller may no longer reach terminals here: another computer’s, once this machine’s level is lowered below `control`',
        4404: 'No agent on this machine has that id',
      },
    },
  }),
  route({
    operation: 'listFiles',
    method: 'GET',
    path: '/v1/agents/{id}/files',
    group: work,
    summary: "A folder of an agent's files, a page at a time",
    params: agentPath,
    query: filesListQuery,
    answers: { 200: fileList },
    refusals: all(files, fileNotFound, notFolder),
  }),
  route({
    operation: 'previewFile',
    method: 'GET',
    path: '/v1/agents/{id}/files/preview',
    group: work,
    summary: "One of an agent's files, shown",
    params: agentPath,
    query: filesPathQuery,
    answers: { 200: filePreview },
    refusals: all(files, notFile, fileNotFound),
  }),
  route({
    operation: 'searchFiles',
    method: 'GET',
    path: '/v1/agents/{id}/files/search',
    group: work,
    summary: "An agent's files whose names match, a page at a time",
    params: agentPath,
    query: filesSearchQuery,
    answers: { 200: fileSearch },
    refusals: files,
  }),
  route({
    operation: 'readFile',
    method: 'GET',
    path: '/v1/agents/{id}/files/content',
    group: work,
    summary: "One of an agent's files as it is: its bytes",
    description:
      'The whole file, whatever it holds and however large, sent as it is read: what an app on another computer or a phone opens a file with, where a preview shows only text and pictures of 2 MiB at most. `Content-Length` is its size.',
    params: agentPath,
    query: filesPathQuery,
    answers: { 200: { raw: 'application/octet-stream' } },
    refusals: all(files, notFile, fileNotFound),
  }),
  route({
    operation: 'writeFile',
    method: 'PUT',
    path: '/v1/agents/{id}/files/content',
    group: work,
    summary: "Writes one of an agent's files: a new one, or in place of the one read",
    description:
      "The body is the file's bytes, at most 20 MiB. Without `replaces` it is a new file, and refused where anything has its name; with it, the file there is replaced only while its modified time is still that one.",
    params: agentPath,
    query: filesWriteQuery,
    body: { raw: 'application/octet-stream' },
    answers: { 200: fileWritten },
    refusals: all(filesWriting, refuse(409, 'files_changed', 'It changed since it was read'), notFile),
  }),
  route({
    operation: 'makeFolder',
    method: 'POST',
    path: '/v1/agents/{id}/files/folder',
    group: work,
    summary: "Makes a folder among an agent's files",
    params: agentPath,
    body: filesFolderRequest,
    answers: { 201: folderMade },
    refusals: filesWriting,
  }),
  route({
    operation: 'listRepositories',
    method: 'GET',
    path: '/v1/agents/{id}/repositories',
    group: work,
    summary: "The repositories in an agent's folder",
    params: agentPath,
    answers: { 200: repositories },
    refusals: [agentNotFound],
  }),
  route({
    operation: 'listGitBranches',
    method: 'GET',
    path: '/v1/agents/{id}/git/branches',
    group: work,
    summary: "A repository's branches",
    params: agentPath,
    query: repositoryQuery,
    answers: { 200: gitBranches },
    refusals: git,
  }),
  route({
    operation: 'switchGitBranch',
    method: 'POST',
    path: '/v1/agents/{id}/git/switch',
    group: work,
    summary: 'Switches a repository to another branch',
    params: agentPath,
    body: gitSwitchRequest,
    answers: { 200: gitBranchesAfter },
    refusals: all(git, gitWriting, branchNotFound, branchInUse, changesInTheWay),
  }),
  route({
    operation: 'createGitBranch',
    method: 'POST',
    path: '/v1/agents/{id}/git/branches',
    group: work,
    summary: 'Starts a branch from another, and switches to it',
    params: agentPath,
    body: gitCreateBranchRequest,
    answers: { 200: gitBranchesAfter },
    refusals: all(git, gitWriting, branchNameInvalid, branchExists, branchNotFound, changesInTheWay),
  }),
  route({
    operation: 'renameGitBranch',
    method: 'PATCH',
    path: '/v1/agents/{id}/git/branches',
    group: work,
    summary: "Renames one of a repository's branches",
    params: agentPath,
    body: gitRenameBranchRequest,
    answers: { 200: gitBranchesAfter },
    refusals: all(git, gitWriting, branchNotFound, branchNameInvalid, branchExists, branchInUse),
  }),
  route({
    operation: 'deleteGitBranch',
    method: 'DELETE',
    path: '/v1/agents/{id}/git/branches',
    group: work,
    summary: "Deletes one of a repository's branches",
    params: agentPath,
    query: gitBranchQuery,
    answers: { 200: gitBranchesAfter },
    refusals: all(
      git,
      gitWriting,
      branchNotFound,
      refuse(409, 'git_branch_current', 'The repository is on it'),
      branchInUse,
    ),
  }),
  route({
    operation: 'mergeGitBranch',
    method: 'POST',
    path: '/v1/agents/{id}/git/merge',
    group: work,
    summary: 'Merges a branch into the one a repository is on',
    params: agentPath,
    body: gitMergeRequest,
    answers: { 200: gitBranchesAfter },
    refusals: all(git, gitWriting, joining),
  }),
  route({
    operation: 'rebaseGitBranch',
    method: 'POST',
    path: '/v1/agents/{id}/git/rebase',
    group: work,
    summary: 'Rebases the branch a repository is on onto another',
    params: agentPath,
    body: gitRebaseRequest,
    answers: { 200: gitBranchesAfter },
    refusals: all(git, gitWriting, joining),
  }),
  route({
    operation: 'getGitChanges',
    method: 'GET',
    path: '/v1/agents/{id}/git/changes',
    group: work,
    summary:
      'What changed in a repository: against a base, in one commit or a run of them, not committed yet, or since the agent’s turn began',
    params: agentPath,
    query: gitChangesQuery,
    answers: { 200: gitChanges },
    refusals: all(git, branchNotFound, refuse(404, 'git_commit_not_found', 'No such commit')),
  }),
  route({
    operation: 'getGitStat',
    method: 'GET',
    path: '/v1/agents/{id}/git/stat',
    group: work,
    summary: 'How much changed in a repository',
    params: agentPath,
    query: repositoryQuery,
    answers: { 200: gitStat },
    refusals: git,
  }),
  route({
    operation: 'commitGit',
    method: 'POST',
    path: '/v1/agents/{id}/git/commit',
    group: work,
    summary: 'Commits what changed in a repository',
    params: agentPath,
    body: gitCommitRequest,
    answers: { 200: gitCommitted },
    refusals: all(
      git,
      gitWriting,
      refuse(409, 'git_nothing_to_commit', 'Nothing changed'),
      refuse(409, 'git_commit_refused', 'A hook or a conflict refused it'),
    ),
  }),
  route({
    operation: 'revertGit',
    method: 'POST',
    path: '/v1/agents/{id}/git/revert',
    group: work,
    summary: 'Puts a file, or one hunk of it, back as it was',
    params: agentPath,
    body: gitRevertRequest,
    answers: { 200: gitReverted },
    refusals: all(
      git,
      gitWriting,
      branchNotFound,
      refuse(404, 'git_file_not_changed', "That file didn't change"),
      refuse(409, 'git_hunk_changed', 'That hunk changed meanwhile'),
    ),
  }),
  route({
    operation: 'fetchGit',
    method: 'POST',
    path: '/v1/agents/{id}/git/fetch',
    group: work,
    summary: "Fetches a repository's remotes",
    description:
      "With the person's own git and the credentials it already has, never asking for any. The agent's files stay as they are, so it may be asked mid-turn.",
    params: agentPath,
    body: gitRepositoryRequest,
    answers: { 200: gitBranches },
    refusals: all(git, remoteRefused),
  }),
  route({
    operation: 'pullGit',
    method: 'POST',
    path: '/v1/agents/{id}/git/pull',
    group: work,
    summary: 'Pulls the branch a repository is on',
    description:
      'Rebased onto the branch it follows, else origin’s of the same name. Nothing tracked may be uncommitted; one that stops at a conflict is undone.',
    params: agentPath,
    body: gitRepositoryRequest,
    answers: { 200: gitBranches },
    refusals: all(
      git,
      gitWriting,
      remoteRefused,
      refuse(404, 'git_branch_not_found', 'Nothing to pull from'),
      refuse(409, 'git_uncommitted', "Something isn't committed"),
      refuse(409, 'git_conflicts', 'It stopped at a conflict, and was undone'),
      refuse(409, 'git_branch_current', 'The folder is on no branch'),
    ),
  }),
  route({
    operation: 'pushGit',
    method: 'POST',
    path: '/v1/agents/{id}/git/push',
    group: work,
    summary: 'Pushes the branch a repository is on',
    description:
      'To the branch it follows, else to origin’s of the same name, which it then follows. The agent’s files stay as they are, so it may be asked mid-turn.',
    params: agentPath,
    body: gitRepositoryRequest,
    answers: { 200: gitBranches },
    refusals: all(
      git,
      remoteRefused,
      refuse(409, 'git_behind', 'The remote has commits this lacks: pull first'),
      refuse(409, 'git_branch_current', 'The folder is on no branch'),
    ),
  }),
  route({
    operation: 'listGitWorktrees',
    method: 'GET',
    path: '/v1/agents/{id}/git/worktrees',
    group: work,
    summary: "A repository's worktrees",
    params: agentPath,
    query: repositoryQuery,
    answers: { 200: gitWorktrees },
    refusals: git,
  }),
  route({
    operation: 'addGitWorktree',
    method: 'POST',
    path: '/v1/agents/{id}/git/worktrees',
    group: work,
    summary: 'Adds a worktree to a repository',
    params: agentPath,
    body: gitAddWorktreeRequest,
    answers: { 200: gitWorktrees },
    refusals: all(
      git,
      branchNotFound,
      branchInUse,
      branchNameInvalid,
      refuse(409, 'git_branch_exists', 'Its folder is taken'),
    ),
  }),
  route({
    operation: 'removeGitWorktree',
    method: 'DELETE',
    path: '/v1/agents/{id}/git/worktrees',
    group: work,
    summary: 'Removes a worktree of a repository',
    description:
      "Never the main folder, the one the agent's folder is in, nor one an agent that hasn't ended works in. Its branch stays. Nothing in it may be uncommitted, unless `uncommitted` says what becomes of it. One whose folder is gone already is only forgotten.",
    params: agentPath,
    query: gitRemoveWorktreeQuery,
    answers: { 200: gitWorktrees },
    refusals: all(
      git,
      refuse(404, 'git_branch_not_found', 'No such worktree'),
      refuse(409, 'git_uncommitted', "Something in it isn't committed"),
      refuse(409, 'git_commit_refused', 'A hook or a conflict refused the commit, so nothing was removed'),
      refuse(409, 'git_worktree_in_use', "An agent that hasn't ended works in it"),
      refuse(
        409,
        'git_branch_current',
        "It is the main folder or the agent's own, or it is on no branch and was to be committed",
      ),
    ),
  }),
  route({
    operation: 'sizeGitWorktree',
    method: 'GET',
    path: '/v1/agents/{id}/git/worktrees/size',
    group: work,
    summary: 'What a worktree takes on disk',
    params: agentPath,
    query: gitWorktreeQuery,
    answers: { 200: gitWorktreeSize },
    refusals: all(git, refuse(404, 'git_branch_not_found', 'No such worktree')),
  }),
  route({
    operation: 'pullRequestsReady',
    method: 'GET',
    path: '/v1/agents/{id}/git/pull-request',
    group: work,
    summary: 'Whether pull requests can be opened from here',
    params: agentPath,
    query: repositoryQuery,
    answers: { 200: pullRequestsReady },
    refusals: git,
  }),
  route({
    operation: 'openPullRequest',
    method: 'POST',
    path: '/v1/agents/{id}/git/pull-request',
    group: work,
    summary: 'Opens a pull request',
    description:
      'Through the GitHub CLI and its sign-in on this computer. The branch is pushed first; one open already for the same branches is answered with its address.',
    params: agentPath,
    body: pullRequestRequest,
    answers: { 200: pullRequestOpened },
    refusals: all(
      git,
      remoteRefused,
      ghRefused,
      branchNotFound,
      refuse(409, 'git_behind', 'origin has commits this branch lacks: pull first'),
    ),
  }),
  route({
    operation: 'getCurrentPullRequest',
    method: 'GET',
    path: '/v1/agents/{id}/git/pull-request/current',
    group: work,
    summary: 'A pull request: the one of the branch a repository is on, or one by its number',
    description:
      'Read through the GitHub CLI and its sign-in on this computer, with the others asked from the same branch and, once it is merged, the workflow runs its merge started.',
    params: agentPath,
    query: pullRequestQuery,
    answers: { 200: currentPullRequest },
    refusals: all(git, ghRefused),
  }),
  route({
    operation: 'mergePullRequest',
    method: 'POST',
    path: '/v1/agents/{id}/git/pull-request/merge',
    group: work,
    summary: 'Merges a pull request',
    description: 'The one of the branch the repository is on, or one by its number. Answered as it is after.',
    params: agentPath,
    body: mergePullRequestRequest,
    answers: { 200: currentPullRequest },
    refusals: all(git, ghRefused, refuse(409, 'git_merge_refused', 'GitHub refused it: checks, reviews or conflicts')),
  }),
  route({
    operation: 'undraftPullRequest',
    method: 'POST',
    path: '/v1/agents/{id}/git/pull-request/undraft',
    group: work,
    summary: 'Marks a draft pull request ready for review',
    description: 'The one of the branch the repository is on, or one by its number. Answered as it is after.',
    params: agentPath,
    body: undraftPullRequestRequest,
    answers: { 200: currentPullRequest },
    refusals: all(git, ghRefused),
  }),
  route({
    operation: 'getWorktree',
    method: 'GET',
    path: '/v1/agents/{id}/worktree',
    group: work,
    summary: "An agent's worktree",
    params: agentPath,
    answers: { 200: worktree },
    refusals: worktrees,
  }),
  route({
    operation: 'setWorktreeChoice',
    method: 'PATCH',
    path: '/v1/agents/{id}/worktree',
    group: work,
    summary: 'What happens when it finishes a turn, and how its work lands',
    params: agentPath,
    body: worktreeChoice,
    answers: { 200: worktree },
    refusals: [agentNotFound, refuse(404, 'no_worktree', 'It works in no worktree')],
  }),
  route({
    operation: 'adoptWorktree',
    method: 'POST',
    path: '/v1/agents/{id}/worktree',
    group: work,
    summary: 'Takes up the worktree its session moved into as where it works',
    description:
      'Asked by an agent’s own driver when its coding agent enters a worktree by itself, mid-conversation (Claude Code’s own worktree tools). The worktree must be one of a repository in the agent’s folder, or around it. From then on the agent’s record names it (`worktree.adopted`), and its files, git and worktree routes work there; its work lands in the branch the repository’s main checkout is on. An agent that had taken up another moves to this one.',
    params: agentPath,
    body: adoptWorktreeRequest,
    answers: { 200: agentAnswer },
    refusals: [
      agentNotFound,
      refuse(409, 'worktree_exists', 'The engine made it a worktree with the agent, which it keeps'),
      refuse(409, 'not_a_worktree', 'No worktree of a repository, on a branch, is at that path'),
      refuse(409, 'worktree_elsewhere', 'That worktree’s repository is neither in the agent’s folder nor around it'),
      refuse(409, 'worktree_taken', 'Another agent works in that worktree'),
    ],
  }),
  route({
    operation: 'leaveWorktree',
    method: 'DELETE',
    path: '/v1/agents/{id}/worktree',
    group: work,
    summary: 'Lets go of a worktree it took up: it works in its folder again',
    description:
      'Asked by an agent’s own driver when its session leaves the worktree it had moved into. The checkout is left as whoever left it did, kept or removed. Nothing changes for an agent in no worktree.',
    params: agentPath,
    answers: { 200: agentAnswer },
    refusals: [
      agentNotFound,
      refuse(409, 'worktree_not_adopted', 'The engine made its worktree with the agent, which it keeps'),
    ],
  }),
  route({
    operation: 'reportDirectory',
    method: 'PUT',
    path: '/v1/agents/{id}/directory',
    group: work,
    summary: 'Says which folder its session is in now',
    description:
      'Asked by an agent’s own driver each time its coding agent changes its working folder, and as each session opens. The agent’s record names the folder (`directory`) while it is somewhere other than where the agent works.',
    params: agentPath,
    body: reportDirectoryRequest,
    answers: { 200: agentAnswer },
    refusals: [agentNotFound],
  }),
  route({
    operation: 'updateWorktree',
    method: 'POST',
    path: '/v1/agents/{id}/worktree/update',
    group: work,
    summary: "Brings its base's changes into the worktree",
    params: agentPath,
    answers: { 200: worktree },
    refusals: all(worktrees, agentBusy),
  }),
  route({
    operation: 'mergeWorktree',
    method: 'POST',
    path: '/v1/agents/{id}/worktree/merge',
    group: work,
    summary: "Lands the worktree's branch on its base",
    params: agentPath,
    body: worktreeMergeRequest,
    bodyOptional: true,
    answers: { 200: worktree },
    refusals: all(worktrees, agentBusy),
  }),
];
