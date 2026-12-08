import { z } from 'zod';
import { agentRouteSchemas } from './agent-routes.ts';
import { agentId, agentRecord, boardId, recordRevision, runtimeType } from './agents.ts';
import { type Refusal, type Route, route } from './route.ts';

/**
 * Boards: canvases of the agents on this computer. An agent is on at most one board; its card's frame is presentation,
 * kept in the board's layout. Lines between agents say what one may do to another (give it a task, send it a message),
 * and the board's own chat is an agent the person talks to about the whole board. Declared in the agents document.
 */
const named = <T extends z.ZodType>(schema: T, id: string, description: string, examples?: unknown[]): T => {
  agentRouteSchemas.add(schema, { id, description, ...(examples ? { examples } : {}) });
  return schema;
};
/** A board's name: trimmed, then 1 to 60 characters, and no NUL. */
const boardName = z
  .string()
  .trim()
  .refine((name) => [...name].length >= 1 && [...name].length <= 60, { message: 'a board name is 1 to 60 characters' })
  .refine((name) => !name.includes('\0'), { message: 'a board name has no NUL' });

/** The block kinds a card may be: each is added here as it is built. */
export const boardCardKinds = ['agent'] as const;
const coordinate = z.number().finite();
const extent = z.number().finite().positive();

export const boardCard = named(
  z
    .object({
      id: z.guid(),
      kind: z.enum(boardCardKinds),
      agent: agentId.optional().describe('An agent’s card: the agent'),
      x: coordinate,
      y: coordinate,
      w: extent,
      h: extent,
    })
    .passthrough()
    .superRefine((card, context) => {
      if (card.kind === 'agent' && card.agent === undefined) {
        context.addIssue({ code: 'custom', message: 'an agent’s card names its agent' });
      }
    }),
  'BoardCard',
  'One card on a board’s canvas, placed by its x, y, w and h.',
  [
    {
      id: '00000000-0000-4000-8000-000000000001',
      kind: 'agent',
      agent: 'agt-0123456789ab',
      x: 0,
      y: 0,
      w: 420,
      h: 540,
    },
  ],
);

/**
 * Which of the app's team colours each joined agent's set wears, numbered from 1. Apps choose them and keep them here,
 * so every app shows a team in the same one.
 */
export const boardTints = named(
  z.record(agentId, z.number().int().min(1).max(16)),
  'BoardTints',
  'Which of the app’s team colours each joined agent’s set wears, by the agent’s id, numbered from 1.',
);

/** The most a layout may hold: cards, and its size as JSON (UTF-8 bytes). */
export const boardLayoutMaxCards = 200;
export const boardLayoutMaxBytes = 64 * 1024;

export const boardLayout = named(
  z
    .object({ v: z.literal(1), cards: z.array(boardCard).max(boardLayoutMaxCards), tints: boardTints.optional() })
    .passthrough()
    .refine((layout) => new TextEncoder().encode(JSON.stringify(layout)).length <= boardLayoutMaxBytes, {
      message: 'a layout is at most 64 KB',
    }),
  'BoardLayout',
  'A board’s canvas: its cards, its team colours, and any field an app keeps there, which a save leaves as it is.',
);

/** What a line from A to B lets A do to B. A new line gets both. B's answers come back without a line. */
export const linePermissions = ['delegate_task', 'send_message'] as const;
export const boardEdgesMax = 400;

export const boardEdge = named(
  z
    .object({
      from: agentId,
      to: agentId,
      may: z
        .array(z.enum(linePermissions))
        .min(1)
        .max(2)
        .refine((list) => new Set(list).size === list.length, { message: 'each permission once' }),
    })
    .strict()
    .refine((edge) => edge.from !== edge.to, { message: 'a line joins two agents' }),
  'BoardEdge',
  'A line from one agent on a board to another: what the first may do to the second. Both ways is two lines.',
);

const version = z.number().int().min(0).max(2_147_483_647);

export const boardRecord = named(
  z.object({
    id: boardId,
    name: z.string().min(1),
    position: z.number().int().min(0),
    revision: recordRevision,
    layout: boardLayout,
    layoutVersion: version,
    edges: z.array(boardEdge),
    edgesVersion: version,
    lead: agentId.nullable().describe('The agent that leads it: it reaches every agent of the board without a line'),
    chat: agentId.nullable().describe('Its own chat, an agent the person talks to about the whole board'),
  }),
  'Board',
  'A board: its name and place among the others, its canvas, its lines, its lead and its chat.',
);

const createBoardRequest = named(z.object({ name: boardName }).strict(), 'CreateBoardRequest', 'A new board’s name.');
const renameBoardRequest = named(z.object({ name: boardName }).strict(), 'RenameBoardRequest', 'A board’s new name.');
const orderBoardsRequest = named(
  z.object({ boards: z.array(boardId).max(200) }).strict(),
  'OrderBoardsRequest',
  'Every board, each once, in the order they are shown.',
);
const saveLayoutRequest = named(
  z
    .object({
      layout: z.unknown().describe("A BoardLayout: one that isn't is board_layout_invalid"),
      layoutVersion: version,
    })
    .strict(),
  'SaveLayoutRequest',
  'A board’s whole canvas, at the layoutVersion it was read at.',
);
const saveEdgesRequest = named(
  z
    .object({ edges: z.array(boardEdge).max(boardEdgesMax), edgesVersion: version })
    .strict()
    .refine((body) => new Set(body.edges.map((edge) => `${edge.from}>${edge.to}`)).size === body.edges.length, {
      message: 'each line once',
    }),
  'SaveEdgesRequest',
  'A board’s whole set of lines, at the edgesVersion it was read at.',
);
const boardLeadRequest = named(
  z.object({ agent: agentId.nullable() }).strict(),
  'BoardLeadRequest',
  'One of the board’s agents to lead it, or null for none; the key is required.',
);
const boardChatRequest = named(
  z
    .object({
      runtime: runtimeType,
      mode: z.string().min(1).max(64).optional().describe('Its conversation’s first mode'),
      model: z
        .object({ model: z.string().min(1).max(200), effort: z.string().min(1).max(40) })
        .partial()
        .strict()
        .optional()
        .describe('Its first model and effort'),
    })
    .strict(),
  'BoardChatRequest',
  'A board’s own chat: the coding agent it runs, and its first mode and model.',
);

export const boardList = named(z.object({ boards: z.array(boardRecord) }), 'BoardList', 'Every board, in its order.');
const boardAnswer = named(z.object({ board: boardRecord }), 'BoardAnswer', 'One board.');
const removedBoard = named(
  z.object({ agents: z.array(agentId).describe('The agents it held, now on no board') }),
  'BoardRemoved',
  'A board deleted.',
);
const boardChat = named(
  z.object({ chat: agentRecord.nullable().describe('null: the board has none, or it ended') }),
  'BoardChat',
  'A board’s own chat: the agent the person talks to about the whole board. It is no card on the board.',
);
const boardTasks = named(
  z.object({
    tasks: z
      .array(
        z.object({
          id: z.string(),
          from: agentId,
          to: agentId,
          title: z.string(),
          state: z.enum(['submitted', 'working', 'input-required']),
          createdAt: z.string(),
        }),
      )
      .describe('Its open tasks, oldest first'),
    waiting: z
      .array(z.object({ agent: agentId, count: z.number().int() }))
      .describe('How much waits to be delivered to each of its agents'),
  }),
  'BoardTasks',
  'What goes down a board’s lines: its open tasks, and what waits for each agent.',
);

const refuse = (status: number, code: string, when: string): Refusal => ({ status, code, when });
const boardNotFound = refuse(404, 'board_not_found', 'No board has that id');
const agentNotFound = refuse(404, 'agent_not_found', 'No agent on this machine has that id');
const boardPath = z.object({ id: boardId }).strict();
const boards = 'Boards';

export const boardRoutes: readonly Route[] = [
  route({
    operation: 'listBoards',
    method: 'GET',
    path: '/v1/boards',
    group: boards,
    conditional: true,
    summary: 'Every board, in its order',
    answers: { 200: boardList },
    refusals: [],
  }),
  route({
    operation: 'createBoard',
    method: 'POST',
    path: '/v1/boards',
    group: boards,
    summary: 'Makes a board, last in the order',
    body: createBoardRequest,
    answers: { 201: boardAnswer },
    refusals: [],
  }),
  route({
    operation: 'orderBoards',
    method: 'PUT',
    path: '/v1/boards/order',
    group: boards,
    summary: 'Puts the boards in an order, all at once',
    body: orderBoardsRequest,
    answers: { 200: boardList },
    refusals: [refuse(400, 'board_order_invalid', "It doesn't name every board, each once")],
  }),
  route({
    operation: 'renameBoard',
    method: 'PATCH',
    path: '/v1/boards/{id}',
    group: boards,
    summary: 'Renames a board',
    params: boardPath,
    body: renameBoardRequest,
    answers: { 200: boardAnswer },
    refusals: [boardNotFound],
  }),
  route({
    operation: 'deleteBoard',
    method: 'DELETE',
    path: '/v1/boards/{id}',
    group: boards,
    summary: 'Deletes a board; its agents go on no board, and keep running',
    params: boardPath,
    answers: { 200: removedBoard },
    refusals: [boardNotFound],
  }),
  route({
    operation: 'saveBoardLayout',
    method: 'PATCH',
    path: '/v1/boards/{id}/layout',
    group: boards,
    summary: "Saves a board's canvas, at the version it was read at",
    params: boardPath,
    body: saveLayoutRequest,
    answers: { 200: boardAnswer },
    refusals: [
      boardNotFound,
      refuse(
        400,
        'board_layout_invalid',
        "The layout isn't a BoardLayout: a card of a kind not declared, over 200 cards, or over 64 KB",
      ),
      refuse(409, 'board_layout_conflict', 'It changed since layoutVersion'),
    ],
  }),
  route({
    operation: 'saveBoardEdges',
    method: 'PUT',
    path: '/v1/boards/{id}/edges',
    group: boards,
    summary: "Saves a board's lines, all of them, at the version they were read at",
    params: boardPath,
    body: saveEdgesRequest,
    answers: { 200: boardAnswer },
    refusals: [
      boardNotFound,
      refuse(409, 'board_edges_conflict', 'They changed since edgesVersion'),
      refuse(400, 'board_edge_agent_elsewhere', "A line names an agent that isn't on the board"),
    ],
  }),
  route({
    operation: 'setBoardLead',
    method: 'PUT',
    path: '/v1/boards/{id}/lead',
    group: boards,
    summary: "One of the board's agents leads it, or none does",
    params: boardPath,
    body: boardLeadRequest,
    answers: { 200: boardAnswer },
    refusals: [boardNotFound, agentNotFound, refuse(400, 'agent_elsewhere', "The agent isn't on the board")],
  }),
  route({
    operation: 'listBoardTasks',
    method: 'GET',
    path: '/v1/boards/{id}/tasks',
    group: boards,
    conditional: true,
    summary: "What goes down a board's lines: its open tasks, and what waits for each agent",
    params: boardPath,
    answers: { 200: boardTasks },
    refusals: [boardNotFound],
  }),
  route({
    operation: 'getBoardChat',
    method: 'GET',
    path: '/v1/boards/{id}/chat',
    group: boards,
    summary: "A board's own chat",
    params: boardPath,
    answers: { 200: boardChat },
    refusals: [boardNotFound],
  }),
  route({
    operation: 'startBoardChat',
    method: 'POST',
    path: '/v1/boards/{id}/chat',
    group: boards,
    summary: "Makes a board's own chat and asks it to run; a board that has one answers it as it is",
    description:
      'It acts on the board as the person can: making agents on it, drawing lines, telling and stopping its agents. It is talked to in its conversation (`openConversation`), by its id.',
    params: boardPath,
    body: boardChatRequest,
    answers: { 200: boardChat, 201: boardChat },
    refusals: [boardNotFound, refuse(409, 'runtime_missing', "That coding agent isn't installed on this machine")],
  }),
  route({
    operation: 'endBoardChat',
    method: 'DELETE',
    path: '/v1/boards/{id}/chat',
    group: boards,
    summary: "Ends a board's own chat; the next one asked for is a new one",
    params: boardPath,
    answers: { 200: boardChat },
    refusals: [boardNotFound],
  }),
];
