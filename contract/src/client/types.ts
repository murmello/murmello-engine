import type { z } from 'zod';
import type {
  agentRecord,
  approval,
  boardRecord,
  caller,
  conversationEvent,
  conversationEvents,
  createAgentRequest,
  engineDescription,
  engineEvent,
  folderList,
  forkedAgent,
  hook,
  hookInput,
  inbox,
  lifecycleEventTypes,
  messageSent,
  programStatus,
  remoteLevels,
  restartAnswer,
  runtime,
  sendMessageRequest,
  terminalCommands,
  terminalOutput,
  terminalRecord,
} from '../index.ts';

/** What the engine's routes take and answer: each the type of the contract's own schema. */

export type Agent = z.infer<typeof agentRecord>;
export type Board = z.infer<typeof boardRecord>;
/** A new agent, as `createAgent` takes it. */
export type NewAgent = z.input<typeof createAgentRequest>;
/** A new agent a fork made, and the person's message to put back in its reply box when the fork went up to one. */
export type ForkedAgent = z.infer<typeof forkedAgent>;
export type Approval = z.infer<typeof approval>;
export type ProgramStatus = z.infer<typeof programStatus>;
export type EngineDescription = z.infer<typeof engineDescription>;
/** Who is calling (the owner, an agent's driver, or another of the person's computers), and what it may do. */
export type Caller = z.infer<typeof caller>;
export type Runtime = z.infer<typeof runtime>;
/** The folders what was typed could become, and whether the index they are looked up in is still being built. */
export type FolderList = z.infer<typeof folderList>;
/** One of the inbox's items. */
export type InboxItem = z.infer<typeof inbox>['items'][number];
export type Terminal = z.infer<typeof terminalRecord>;
export type TerminalOutput = z.infer<typeof terminalOutput>;
export type TerminalCommands = z.infer<typeof terminalCommands>;
export type Restart = z.infer<typeof restartAnswer>;
/** One event of an agent's conversation log, as the read route and the conversation's `event` message carry it. */
export type ConversationEvent = z.infer<typeof conversationEvent>;
/** A page of an agent's conversation log. */
export type ConversationPage = z.infer<typeof conversationEvents>;
/** What the person's other computers may do on a machine. */
export type RemoteLevel = (typeof remoteLevels)[number];
export type Hook = z.infer<typeof hook>;
/** A hook as an app sets it: one without an id is given one. */
export type HookInput = z.input<typeof hookInput>;

/**
 * One frame of the engine's events: a record as it is now, one gone, what happened to an agent (the lifecycle events),
 * or a nudge to read something again. Every one but `ping`, `tasks` and `resync` is numbered (`seq`).
 */
export type EngineEvent = z.infer<typeof engineEvent>;
/** What happened to an agent: `agent.turn.started`, `agent.waiting`, `agent.ended` … */
export type LifecycleEvent = Extract<EngineEvent, { type: (typeof lifecycleEventTypes)[number] }>;

/** A message for an agent, as `POST /v1/agents/{id}/messages` takes it. */
export type NewMessage = z.input<typeof sendMessageRequest>;
/** When a message is delivered: `now` hands it to a running turn where it can, `idle` waits for the agent to be idle. */
export type MessageWhen = NonNullable<NewMessage['when']>;
/**
 * How a message was delivered: `turn` started a turn with it, `handed` gave it to the running turn, `held` keeps it
 * until the agent can take it, `duplicate` had come before by its id.
 */
export type SentMessage = z.infer<typeof messageSent>;
