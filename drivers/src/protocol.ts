import {
  appAnswer,
  appAside,
  appCancel,
  appContext,
  appHello,
  appMcp,
  appMcpAct,
  appMode,
  appModel,
  appPanel,
  appPrompt,
  appRewind,
  type approval,
  type approvalOption,
  appSendNow,
  appSteer,
  appTaskStop,
  appTasks,
  appUnqueue,
  type backgroundTask,
  type command,
  type conversationEntry,
  type conversationEvent,
  type conversationFailures,
  type conversationState,
  type effort,
  type mcpActs,
  type mcpServer,
  messageId,
  type noticeCodes,
  type panelNames,
  type panelRow,
  type panelSection,
  type planEntry,
  promptSender,
  type question,
  type refusedCodes,
  type rewoundEntry,
  type ServerMessage,
  type subagentEntry,
  type subagentStates,
  type toolStatus,
  type turnUsage,
} from '@murmello/contract';
import { z } from 'zod';

/**
 * The host's side of the conversation protocol (`contract/src/conversation.ts`): newline-delimited JSON on the host's
 * socket, which the engine relays to each app as it is. What the host takes is an app's messages, and `list-models`,
 * `caller`, `deliver` and `fork`, which only the engine sends.
 */
export { conversationFailures, protocolVersion, refusedCodes } from '@murmello/contract';

export const clientMessage = z.discriminatedUnion('type', [
  appHello,
  appPrompt,
  appAnswer,
  appCancel,
  appSteer,
  // What the runtime offers now: answered with `models`, the runtime started for it when it isn't running.
  z.object({ type: z.literal('list-models') }).strict(),
  // Who the app the engine relays is, as its token names it, said once before its hello: who answers an approval.
  z.object({ type: z.literal('caller'), name: z.string().min(1).max(80) }).strict(),
  // A message the conversation always keeps (`sendMessage`, `sendAsAgent`), before or without a hello: never refused for
  // a turn running, answered at once on its connection with `delivered`. `from`: the agent on the board that sent it.
  z
    .object({
      type: z.literal('deliver'),
      id: messageId,
      text: z.string().min(1).max(100_000),
      when: z.enum(['now', 'idle']),
      from: promptSender.optional(),
    })
    .strict(),
  // A copy of the conversation up to one of its events, for a new agent, written into `directory` (its conversation's
  // folder, empty): sent on a connection of its own after `caller`, before or without a hello, and answered there with
  // `forked`, or `refused` (`agent_unavailable`, with why). A `message` event is kept with everything before it; a
  // `user` event is left out, and its text comes back as the new agent's `draft`.
  z
    .object({
      type: z.literal('fork'),
      event: z.number().int().min(1),
      directory: z.string().startsWith('/').max(4096),
    })
    .strict(),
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
]);
export type ClientMessage = z.infer<typeof clientMessage>;

export type Command = z.infer<typeof command>;
export type McpServer = z.infer<typeof mcpServer>;
export type McpAct = (typeof mcpActs)[number];
export type PanelName = (typeof panelNames)[number];
export type PanelRow = z.infer<typeof panelRow>;
export type PanelSection = z.infer<typeof panelSection>;
export type BackgroundTask = z.infer<typeof backgroundTask>;
export type ApprovalOption = z.infer<typeof approvalOption>;
export type Approval = z.infer<typeof approval>;
export type Question = z.infer<typeof question>;
export type ToolStatus = z.infer<typeof toolStatus>;
export type PlanEntry = z.infer<typeof planEntry>;
export type NoticeCode = (typeof noticeCodes)[number];
export type ConversationFailure = (typeof conversationFailures)[number];
/** What happened, without its number and time: what a driver reports and the log stamps. */
export type ConversationEntry = z.infer<typeof conversationEntry>;
export type SubagentState = (typeof subagentStates)[number];
export type SubagentEntry = z.infer<typeof subagentEntry>;
export type RewoundEntry = z.infer<typeof rewoundEntry>;
/** A logged event: numbered from 1, in order, and timed. */
export type ConversationEvent = z.infer<typeof conversationEvent>;
export type ConversationState = z.infer<typeof conversationState>;
export type RefusedCode = (typeof refusedCodes)[number];
export type Effort = z.infer<typeof effort>;
/** What a turn spent, as a driver says it: bounded counts (`usage.ts`). */
export type TurnUsage = z.infer<typeof turnUsage>;
/** The models a runtime's session offers, as a driver says them: bounded, ids and names only (`models.ts`). */
export type ModelsReport = {
  models: { id: string; name: string; description?: string | undefined; efforts?: string[] | undefined }[];
  current?: string;
};

/** Who sent a message from another agent on a board. */
export type PromptSender = z.infer<typeof promptSender>;
/**
 * What became of a `deliver`. `duplicate`: its id was taken already, and nothing happened. `turn`: a turn started for
 * it. `handed`: given to the running turn, as a steer is; held if the turn ends without reading it. `held`: it waits
 * until no turn runs and nothing waits on the person.
 */
export type Delivery = 'duplicate' | 'turn' | 'handed' | 'held';

/**
 * What the host says: the engine's messages to an app, as the contract declares them, `delivered`, said only to the
 * connection that sent a `deliver`, and `forked`, only to the one that sent a `fork`.
 */
export type HostMessage =
  | ServerMessage
  | { type: 'delivered'; id: string; how: Delivery }
  /** The answer to a `fork`: the copy's last event, and, forked at a `user` event, that message's text. */
  | { type: 'forked'; event: number; last: number; draft?: string };
