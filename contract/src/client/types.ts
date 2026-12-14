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

export type Agent = z.infer<typeof agentRecord>;
export type Board = z.infer<typeof boardRecord>;
export type NewAgent = z.input<typeof createAgentRequest>;
export type ForkedAgent = z.infer<typeof forkedAgent>;
export type Approval = z.infer<typeof approval>;
export type ProgramStatus = z.infer<typeof programStatus>;
export type EngineDescription = z.infer<typeof engineDescription>;
export type Caller = z.infer<typeof caller>;
export type Runtime = z.infer<typeof runtime>;
export type FolderList = z.infer<typeof folderList>;
export type InboxItem = z.infer<typeof inbox>['items'][number];
export type Terminal = z.infer<typeof terminalRecord>;
export type TerminalOutput = z.infer<typeof terminalOutput>;
export type TerminalCommands = z.infer<typeof terminalCommands>;
export type Restart = z.infer<typeof restartAnswer>;
export type ConversationEvent = z.infer<typeof conversationEvent>;
export type ConversationPage = z.infer<typeof conversationEvents>;
export type RemoteLevel = (typeof remoteLevels)[number];
export type Hook = z.infer<typeof hook>;
export type HookInput = z.input<typeof hookInput>;

export type EngineEvent = z.infer<typeof engineEvent>;
export type LifecycleEvent = Extract<EngineEvent, { type: (typeof lifecycleEventTypes)[number] }>;

export type NewMessage = z.input<typeof sendMessageRequest>;
export type MessageWhen = NonNullable<NewMessage['when']>;
export type SentMessage = z.infer<typeof messageSent>;
