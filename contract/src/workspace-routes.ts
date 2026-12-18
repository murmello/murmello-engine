import { z } from 'zod';
import {
  agentAnswer,
  agentCommand,
  agentPath,
  agentRouteSchemas,
  delivery,
  messageSent,
  messageText,
  messageWhen,
} from './agent-routes.ts';
import { agentId, agentRecord, ownProfile, profileId } from './agents.ts';
import { type Refusal, type Route, route } from './route.ts';

const named = <T extends z.ZodType>(schema: T, id: string, description: string): T => {
  agentRouteSchemas.add(schema, { id, description });
  return schema;
};
const refuse = (status: number, code: string, when: string): Refusal => ({ status, code, when });

const otherPath = z.object({ id: agentId, other: agentId }).strict();

export const workspaceAgents = named(
  z.object({
    agents: z.array(agentRecord).describe('Every agent that hasn’t ended, but the Workspace agents'),
    ended: z.number().int().min(0).describe('How many more have ended'),
    profiles: z
      .array(z.object({ id: profileId, name: z.string() }))
      .describe('The profiles an agent can be started on, beside the person’s own'),
  }),
  'WorkspaceAgents',
  'The agents on this machine, as the Workspace agent sees them.',
);

export const workspaceAgentQuery = z
  .object({
    limit: z.coerce
      .number()
      .int()
      .min(1)
      .max(200)
      .optional()
      .describe('How many of its latest entries; 30 when absent'),
  })
  .strict();

export const workspaceAgentRead = named(
  z.object({
    agent: agentRecord,
    entries: z
      .array(
        z.object({
          kind: z
            .enum(['user', 'message', 'tool'])
            .describe('`user`: said to the agent. `message`: its reply. `tool`: a tool it used, by its title'),
          at: z.string().describe('When, as the conversation logged it'),
          text: z.string().describe('Its words, cut to 4,000 characters'),
          from: z.string().nullable().describe('For `user`, the agent it came from, by name; null from the person'),
        }),
      )
      .describe('The latest of its conversation, the oldest first'),
  }),
  'WorkspaceAgentRead',
  'One agent and the latest of its conversation, as the Workspace agent reads it.',
);

export const workspaceSendRequest = named(
  z.object({ text: messageText, when: messageWhen.optional() }).strict(),
  'WorkspaceSendRequest',
  'A message from the Workspace agent to another agent.',
);

export const workspaceStartRequest = named(
  z
    .object({
      folder: z.string().min(1).max(4096).describe('Where it works: a full path, `~`, or a path from it (`~/…`)'),
      text: messageText.describe('Its first message, which starts it working'),
      name: z.string().optional().describe('1 to 80 characters; the folder’s name when absent'),
      worktree: z
        .boolean()
        .optional()
        .describe('In a worktree of the folder’s repository, on a branch of its own, rather than in the folder'),
      profile: z
        .union([profileId, z.literal(ownProfile)])
        .optional()
        .describe('The profile it is made on, never the Workspace agent’s. Absent or `own`: the person’s own'),
    })
    .strict(),
  'WorkspaceStartRequest',
  'A new agent the Workspace agent starts.',
);

export const workspaceStarted = named(
  z.object({
    agent: agentRecord,
    delivery: delivery.nullable().describe('What became of its first message; null when it didn’t reach the agent'),
  }),
  'WorkspaceStarted',
  'An agent the Workspace agent started.',
);

export const workspaceStopped = named(
  z.object({
    inTurn: z.boolean().describe('Whether it was in a turn'),
    stopped: z.boolean().describe('Whether its conversation went idle in time'),
  }),
  'WorkspaceStopped',
  'What became of stopping an agent’s turn.',
);

export const openWorkspaceAgentRequest = named(
  z
    .object({
      command: agentCommand
        .optional()
        .describe(
          'What it runs, in a terminal of its own: the program, then its arguments. Left out, it is a conversation on the Workspace agent’s profile',
        ),
    })
    .strict(),
  'OpenWorkspaceAgentRequest',
  'How the Workspace agent runs. The body may be left out whole.',
);

const agentNotFound = refuse(404, 'agent_not_found', 'No agent on this machine has that id');
const otherNotFound = refuse(404, 'agent_not_found', 'No agent has either id, or the other is a Workspace agent');

const workspace = 'Workspace agent';

export const workspaceRoutes: readonly Route[] = [
  route({
    operation: 'openWorkspaceAgent',
    method: 'POST',
    path: '/v1/workspace-agent',
    group: workspace,
    summary: 'The Workspace agent: the one there is, or a new one',
    description:
      'Answers the newest agent on the Workspace agent’s profile that hasn’t ended (200), or makes one (201), in a folder of its own in the engine’s data. Without a `command` it is a conversation, which runs once it is opened or a message is sent to it. With a `command` it is a terminal agent running that command, started at once: the engine keeps in its folder the instructions it follows and a file naming the engine’s own tool server, as programs read them from the folder they start in, and one running another command is ended first. Needs `start`.',
    body: openWorkspaceAgentRequest,
    answers: { 200: agentAnswer, 201: agentAnswer },
    refusals: [
      refuse(
        409,
        'profile_failed',
        'Its profile’s folder, or its own, or what the engine keeps in it, couldn’t be made',
      ),
      refuse(409, 'runtime_missing', "Claude Code isn't installed on this machine, or no driver drives it"),
      refuse(409, 'runtime_too_old', 'Claude Code is older than the release its driver speaks'),
    ],
  }),
  route({
    operation: 'workspaceListAgents',
    method: 'GET',
    path: '/v1/agents/{id}/workspace/agents',
    group: workspace,
    summary: 'The agents on this machine, for the Workspace agent',
    description: 'Needs `peer`, as every route under `/v1/agents/{id}/workspace/` does.',
    params: agentPath,
    answers: { 200: workspaceAgents },
    refusals: [agentNotFound],
  }),
  route({
    operation: 'workspaceStartAgent',
    method: 'POST',
    path: '/v1/agents/{id}/workspace/agents',
    group: workspace,
    summary: 'The Workspace agent starts a new agent on a first message',
    description:
      'Made as `createAgent` makes one, on Claude Code, then sent `text` as a message from the Workspace agent (`PromptSender.workspace`). The agent stays when the message didn’t reach it.',
    params: agentPath,
    body: workspaceStartRequest,
    answers: { 201: workspaceStarted },
    refusals: [
      agentNotFound,
      refuse(404, 'folder_not_found', 'No folder at that path'),
      refuse(404, 'profile_not_found', 'No profile has that id'),
      refuse(409, 'runtime_missing', "Claude Code isn't installed on this machine, or no driver drives it"),
      refuse(409, 'runtime_too_old', 'Claude Code is older than the release its driver speaks'),
      refuse(409, 'not_a_repository', "A worktree was asked for, and the folder isn't a repository"),
      refuse(409, 'worktree_failed', 'The worktree couldn’t be made'),
    ],
  }),
  route({
    operation: 'workspaceReadAgent',
    method: 'GET',
    path: '/v1/agents/{id}/workspace/agents/{other}',
    group: workspace,
    summary: 'One agent and the latest of its conversation, for the Workspace agent',
    description: 'Read from the conversation’s log: it never starts or wakes the agent.',
    params: otherPath,
    query: workspaceAgentQuery,
    answers: { 200: workspaceAgentRead },
    refusals: [otherNotFound],
  }),
  route({
    operation: 'workspaceSendMessage',
    method: 'POST',
    path: '/v1/agents/{id}/workspace/agents/{other}/messages',
    group: workspace,
    summary: 'The Workspace agent sends another agent a message',
    description: 'Delivered as `sendMessage` delivers, the `user` event carrying `from` with `workspace` set.',
    params: otherPath,
    body: workspaceSendRequest,
    answers: { 202: messageSent },
    refusals: [
      otherNotFound,
      refuse(409, 'agent_ended', 'The agent it goes to has ended'),
      refuse(409, 'agent_unavailable', 'The other agent’s conversation couldn’t be started, or didn’t answer'),
    ],
  }),
  route({
    operation: 'workspaceStopAgent',
    method: 'POST',
    path: '/v1/agents/{id}/workspace/agents/{other}/stop',
    group: workspace,
    summary: 'The Workspace agent stops the turn another agent is in',
    description: 'As the person’s Stop does. An agent in no turn is left as it is.',
    params: otherPath,
    answers: { 200: workspaceStopped },
    refusals: [otherNotFound],
  }),
];
