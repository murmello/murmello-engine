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

export { conversationFailures, protocolVersion, refusedCodes } from '@murmello/contract';

export const clientMessage = z.discriminatedUnion('type', [
  appHello,
  appPrompt,
  appAnswer,
  appCancel,
  appSteer,
  z.object({ type: z.literal('list-models') }).strict(),
  z.object({ type: z.literal('caller'), name: z.string().min(1).max(80) }).strict(),
  z
    .object({
      type: z.literal('deliver'),
      id: messageId,
      text: z.string().min(1).max(100_000),
      when: z.enum(['now', 'idle']),
      from: promptSender.optional(),
    })
    .strict(),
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
export type ConversationEntry = z.infer<typeof conversationEntry>;
export type SubagentState = (typeof subagentStates)[number];
export type SubagentEntry = z.infer<typeof subagentEntry>;
export type RewoundEntry = z.infer<typeof rewoundEntry>;
export type ConversationEvent = z.infer<typeof conversationEvent>;
export type ConversationState = z.infer<typeof conversationState>;
export type RefusedCode = (typeof refusedCodes)[number];
export type Effort = z.infer<typeof effort>;
export type TurnUsage = z.infer<typeof turnUsage>;
export type ModelsReport = {
  models: { id: string; name: string; description?: string | undefined; efforts?: string[] | undefined }[];
  current?: string;
};

export type PromptSender = z.infer<typeof promptSender>;
export type Delivery = 'duplicate' | 'turn' | 'handed' | 'held';

export type HostMessage =
  | ServerMessage
  | { type: 'delivered'; id: string; how: Delivery }
  | { type: 'forked'; event: number; last: number; draft?: string };
