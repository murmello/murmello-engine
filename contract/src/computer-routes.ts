import { z } from 'zod';
import { agentPath, agentRouteSchemas } from './agent-routes.ts';
import { agentId, computerStates } from './agents.ts';
import { eventPingSeconds } from './engine-routes.ts';
import { type Refusal, type Route, route } from './route.ts';

const named = <T extends z.ZodType>(schema: T, id: string, description: string): T => {
  agentRouteSchemas.add(schema, { id, description });
  return schema;
};
const refuse = (status: number, code: string, when: string): Refusal => ({ status, code, when });

export const computerPermissions = ['accessibility', 'screen'] as const;

export const allowedApp = named(
  z.object({
    id: z.string().describe('Its bundle id'),
    name: z.string(),
    until: z.string().nullable().describe('When it is asked about again; null for one always allowed'),
  }),
  'AllowedApp',
  'An app the person lets agents use.',
);

export const computerAgent = named(
  z.object({
    id: agentId,
    on: z.boolean().describe('Whether the person lets it, once agents may at all'),
    able: z.boolean().describe('Whether its program takes the tool, and it doesn’t run in a sandbox'),
    linked: z.boolean().describe('Whether it has the tool now; an agent is given it when it starts'),
  }),
  'ComputerAgent',
  'An agent, and whether it may use this computer’s apps.',
);

export const computerAccess = named(
  z.object({
    on: z.boolean().describe('Whether agents may use this computer’s apps; off until the person turns it on'),
    available: z.boolean().describe('Whether this computer can: a Mac, with the engine’s computer driver beside it'),
    permissions: z
      .object({
        accessibility: z.boolean().describe('Reading windows and pressing what is in them'),
        screen: z.boolean().describe('Seeing windows: the live picture, and an agent’s own when text isn’t enough'),
      })
      .nullable()
      .describe('What the system lets the engine do; null when it isn’t available'),
    apps: z.array(allowedApp),
    agents: z.array(computerAgent).describe('The agents on this computer, those that ended left out'),
  }),
  'ComputerAccess',
  'What agents may do with the apps on this computer.',
);

export const computerChoice = named(
  z.object({ on: z.boolean() }).strict(),
  'ComputerChoice',
  'Whether agents, or one of them, may use this computer’s apps.',
);

export const permissionRequest = named(
  z.object({ permission: z.enum(computerPermissions) }).strict(),
  'ComputerPermissionRequest',
  'The permission to ask the system for.',
);

export const computerStepKinds = [
  'open',
  'look',
  'read',
  'press',
  'open_item',
  'tick',
  'untick',
  'fill',
  'type',
  'key',
  'choose',
  'menu',
  'replace',
  'click',
  'scroll',
  'wait',
  'picture',
  'failed',
  'stopped',
] as const;

export const computerStep = named(
  z.object({
    n: z.number().int().min(1).describe('Counts up for this agent'),
    at: z.string(),
    app: z.string(),
    kind: z.string().describe(`What it did: ${computerStepKinds.map((kind) => `\`${kind}\``).join(', ')}`),
    what: z.string().describe('The control, key, menu or words it was done to; for `failed`, why'),
    value: z.string().nullable().describe('What was typed or chosen'),
  }),
  'ComputerStep',
  'One thing an agent did in an app.',
);
export type ComputerStep = z.infer<typeof computerStep>;

export const computerFrame = named(
  z.discriminatedUnion('type', [
    z.object({
      type: z.literal('state'),
      on: z.boolean().describe('Whether agents may use this computer’s apps'),
      allowed: z.boolean().describe('Whether this one may, once agents may'),
      available: z.boolean(),
      linked: z
        .boolean()
        .describe('Whether it has the tool: false for one started before agents were let, until it is started again'),
      running: z.boolean().describe('A script of it runs now'),
      state: z.enum(computerStates).nullable().describe('As its record says; null before it used an app'),
      window: z
        .object({
          app: z.string(),
          title: z.string(),
          width: z.number(),
          height: z.number(),
          radius: z.number().describe('How round its corners are'),
        })
        .nullable()
        .describe('The window it works in, in points'),
      pointer: z
        .object({ x: z.number(), y: z.number() })
        .nullable()
        .describe('Where in that window it last pointed, from its top left'),
      asking: z
        .object({ id: z.number().int(), app: z.string() })
        .nullable()
        .describe('The app it waits to be let use, which `answerComputerQuestion` answers'),
    }),
    z.object({ type: z.literal('steps'), steps: z.array(computerStep) }),
    z.object({
      type: z.literal('pointer'),
      x: z.number(),
      y: z.number(),
      press: z.boolean().describe('Whether it presses there'),
    }),
    z.object({ type: z.literal('ping') }),
  ]),
  'ComputerFrame',
  'One text frame of an agent’s computer use, live.',
);
export type ComputerFrame = z.infer<typeof computerFrame>;
const computerAppMessage = named(
  z.unknown(),
  'ComputerAppMessage',
  'Anything an app sends only shows it is still there.',
);

export const computerAnswer = named(
  z
    .object({
      id: z.number().int(),
      answer: z.enum(['hour', 'always', 'no']).describe('For an hour, from now on, or not'),
    })
    .strict(),
  'ComputerAnswer',
  'Whether an agent may use the app it asks for.',
);

export const computerActs = ['stop', 'continue', 'pause', 'resume', 'show'] as const;

const group = 'Computer use';

export const computerRoutes: readonly Route[] = [
  route({
    operation: 'readComputerAccess',
    method: 'GET',
    path: '/v1/computer',
    group,
    summary: 'Whether agents may use the apps on this computer, and which',
    answers: { 200: computerAccess },
    refusals: [],
  }),
  route({
    operation: 'setComputerAccess',
    method: 'PUT',
    path: '/v1/computer',
    group,
    summary: 'Lets agents use the apps on this computer, or no longer',
    description:
      'Needs `admin`. Turned off, what runs stops at once and an agent that has the tool sees it no more. Turned on, agents started from then on are given it: those of a coding agent that takes a tool server as it starts. A sandboxed one is never given it.',
    body: computerChoice,
    answers: { 200: computerAccess },
    refusals: [refuse(409, 'computer_unavailable', 'This computer has no driver for it')],
  }),
  route({
    operation: 'requestComputerPermission',
    method: 'POST',
    path: '/v1/computer/permissions',
    group,
    summary: 'Asks the system for a permission computer use needs',
    description:
      'Needs `admin`. The system asks the person on the computer’s own screen, and its settings open where the permission is given.',
    body: permissionRequest,
    answers: { 200: computerAccess },
    refusals: [refuse(409, 'computer_unavailable', 'This computer has no driver for it')],
  }),
  route({
    operation: 'forgetAllowedApp',
    method: 'DELETE',
    path: '/v1/computer/apps/{app}',
    group,
    summary: 'Has agents ask again before they use an app',
    description: 'Needs `admin`.',
    params: z.object({ app: z.string() }).strict(),
    answers: { 204: null },
    refusals: [],
  }),
  route({
    operation: 'watchComputer',
    method: 'GET',
    path: '/v1/agents/{id}/computer',
    group,
    summary: 'What an agent does in the apps on this computer, live',
    description: `A WebSocket, engine to app. First \`state\` as it is and \`steps\` with the newest 200; then each as it changes, \`steps\` with the new ones alone. The window it works in is pictured while a connection is open, also while other windows cover it. A \`ping\` every ${eventPingSeconds} s.`,
    params: agentPath,
    answers: {},
    refusals: [refuse(404, 'agent_not_found', 'No agent has that id')],
    socket: {
      app: computerAppMessage,
      server: computerFrame,
      binary:
        'A picture of the window, a whole JPEG each time it changes; the newest alone to an app that falls behind',
      closes: { 4403: 'The caller may no longer read here' },
    },
  }),
  route({
    operation: 'setAgentComputer',
    method: 'PUT',
    path: '/v1/agents/{id}/computer',
    group,
    summary: 'Lets one agent use the apps on this computer, or not',
    description: 'Needs `admin`. Every agent may, once agents may, until this says otherwise.',
    params: agentPath,
    body: computerChoice,
    answers: { 204: null },
    refusals: [refuse(404, 'agent_not_found', 'No agent has that id')],
  }),
  route({
    operation: 'answerComputerQuestion',
    method: 'POST',
    path: '/v1/agents/{id}/computer/answer',
    group,
    summary: 'Answers an agent that asks to use an app',
    description: 'The same question is on the computer’s own screen: the first answer counts.',
    params: agentPath,
    body: computerAnswer,
    answers: { 204: null },
    refusals: [
      refuse(404, 'agent_not_found', 'No agent has that id'),
      refuse(409, 'question_answered', 'It asks nothing of that id now'),
    ],
  }),
  route({
    operation: 'actOnComputer',
    method: 'POST',
    path: '/v1/agents/{id}/computer/{act}',
    group,
    summary: 'Stops, pauses or shows what an agent does in an app',
    description:
      '`stop` ends what it does at the next step and has it told so; it uses no app again until its next turn, or `continue`. `pause` holds it where it is while the person works in the app, `resume` lets it go on. `show` brings the window it works in to the front.',
    params: z.object({ id: agentId, act: z.enum(computerActs) }).strict(),
    answers: { 204: null },
    refusals: [refuse(404, 'agent_not_found', 'No agent has that id')],
  }),
];
