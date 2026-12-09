import { randomUUID } from 'node:crypto';
import { type CallToolResult, McpServer } from '@modelcontextprotocol/server';
import { serveStdio } from '@modelcontextprotocol/server/stdio';
import type { EngineClient } from '@murmello/contract/client';
import { z } from 'zod';
import packageJson from '../package.json' with { type: 'json' };
import { connect, Failure, failure, findAgent, makeAgent } from './engine.ts';
import { conversationText, doing, waitsFor } from './text.ts';
import { untils, waitFor } from './wait.ts';

/**
 * `murmello mcp`: the engine's agents to an MCP client, on stdio. The engine is found as each tool is called (and kept
 * once found), so a server started before the engine still serves, and a tool says when there is none. Every tool
 * answers text: JSON for lists, a conversation as lines.
 */

const json = (value: unknown): CallToolResult => ({
  content: [{ type: 'text', text: JSON.stringify(value, null, 2) }],
});
const said = (text: string): CallToolResult => ({ content: [{ type: 'text', text }] });

/** A refusal, or no engine, as a tool's error: its code and what it means, for the model to act on. */
function refused(error: unknown): CallToolResult {
  let text: string;
  try {
    const failed = failure(error);
    text = `${failed.code}: ${failed.message}`;
  } catch {
    text = error instanceof Error ? error.message : String(error);
  }
  return { isError: true, content: [{ type: 'text', text }] };
}

const agentInput = z
  .string()
  .min(1)
  .describe('The agent: its id (agt-…), its name, or a prefix of either that matches one agent');

export function server(): McpServer {
  let found: EngineClient | undefined;
  const engine = async () => {
    found ??= await connect();
    return found;
  };
  const server = new McpServer({ name: 'murmello', version: packageJson.version });

  // The tools. None answers an approval or a question, on purpose: a coding agent connected here must never be able to
  // approve what another agent asks the person. Those stay with the person (the app, or the agent's own conversation).

  server.registerTool(
    'list_agents',
    {
      title: 'List agents',
      description:
        'Lists the coding agents on this computer, ended ones included, newest first. Use it to find an agent to read, message or wait for, or to see which are busy. Returns JSON: for each agent its id, name, runtime, state (created, starting, running, waiting-user, idle, failed or ended), what it is doing or waiting for, and its folder.',
      annotations: { readOnlyHint: true, openWorldHint: false },
    },
    async () => {
      try {
        const agents = await (await engine()).agents();
        return json(
          agents.map((agent) => ({
            id: agent.id,
            name: agent.name,
            runtime: agent.runtime.type,
            state: agent.state,
            doing: doing(agent) || null,
            folder: agent.worktree?.path ?? agent.folder,
          })),
        );
      } catch (error) {
        return refused(error);
      }
    },
  );

  server.registerTool(
    'read_agent',
    {
      title: 'Read an agent’s conversation',
      description:
        'Reads the latest entries of an agent’s conversation as text, one line each: what the person or another agent said (`you`), the agent’s replies (`agent`), each tool call with its status (✓ done, ✗ failed, … running), approvals and questions and whether they were answered, and notices. Use it to see what an agent did or answered, for instance after `wait_for_agent`. Reading never starts or wakes the agent.',
      inputSchema: z.object({
        agent: agentInput,
        count: z
          .number()
          .int()
          .min(1)
          .max(500)
          .optional()
          .describe('How many of the latest log events to read (a tool’s updates count too); 40 by default'),
      }),
      annotations: { readOnlyHint: true, openWorldHint: false },
    },
    async ({ agent, count }) => {
      try {
        const client = await engine();
        const found = await findAgent(client, agent);
        const page = await client.conversationEvents(found.id, { limit: count ?? 40 });
        const head = `${found.name} (${found.id}), ${found.state}${page.more ? '; earlier entries left out' : ''}`;
        return said(`${head}\n\n${conversationText(page.events, { styled: false }) || '(nothing said yet)'}`);
      } catch (error) {
        return refused(error);
      }
    },
  );

  server.registerTool(
    'send_message',
    {
      title: 'Send an agent a message',
      description:
        'Sends a message to an agent, as the person would type it in its chat. An idle agent starts a turn on it; with `when: "now"` (the default) an agent mid-turn is handed it in that turn; with `when: "idle"` it waits until the agent is idle. A message the agent can’t take at once is held and delivered later, never lost. Returns how it was delivered: `turn`, `handed`, `held` or `duplicate`. Follow with `wait_for_agent`, then `read_agent`, to get its answer.',
      inputSchema: z.object({
        agent: agentInput,
        text: z.string().min(1).describe('The message'),
        when: z
          .enum(['now', 'idle'])
          .optional()
          .describe('`now` (default): into a running turn if there is one; `idle`: after it'),
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: false },
    },
    async ({ agent, text, when }) => {
      try {
        const client = await engine();
        const found = await findAgent(client, agent);
        const sent = await client.sendMessage(found.id, { text, id: randomUUID(), ...(when ? { when } : {}) });
        return json({ agent: found.id, ...sent });
      } catch (error) {
        return refused(error);
      }
    },
  );

  server.registerTool(
    'wait_for_agent',
    {
      title: 'Wait for an agent',
      description:
        'Waits until an agent is `idle` (its turn is over: the default), `waiting` for the person (an approval, a question, or a shell), or `ended`, and returns at once if it already is. Use it after `send_message` or `create_agent`, before `read_agent`. Returns JSON: `why` it returned (`reached`; or `ended`, `failed` or `removed` first; or `timeout`) and the agent’s state. An agent waiting for the person needs the person: tell them, as no tool here can answer it.',
      inputSchema: z.object({
        agent: agentInput,
        until: z.enum(untils).optional().describe('`idle` (default), `waiting` or `ended`'),
        timeout_seconds: z
          .number()
          .int()
          .min(1)
          .max(600)
          .optional()
          .describe('How long to wait at most, in seconds; 300 by default, 600 at most'),
      }),
      annotations: { readOnlyHint: true, openWorldHint: false },
    },
    async ({ agent, until, timeout_seconds }, ctx) => {
      try {
        const client = await engine();
        const found = await findAgent(client, agent);
        const waited = await waitFor(client, found.id, until ?? 'idle', {
          timeoutMs: (timeout_seconds ?? 300) * 1000,
          signal: ctx.mcpReq.signal,
        });
        const now = waited.agent;
        return json({
          agent: found.id,
          why: waited.why,
          state: now?.state ?? null,
          doing: now ? doing(now) || null : null,
        });
      } catch (error) {
        return refused(error);
      }
    },
  );

  server.registerTool(
    'create_agent',
    {
      title: 'Create an agent',
      description:
        'Creates a coding agent working in a folder on this computer. With `message`, sends it as its first message, which starts it working; without, it waits for one (`send_message`). Returns JSON: the new agent’s id, name and state, and how its message was delivered. Use `wait_for_agent` and `read_agent` to follow it.',
      inputSchema: z.object({
        folder: z.string().min(1).describe('The folder it works in: a full path, or one from ~/'),
        runtime: z
          .string()
          .optional()
          .describe(
            'The coding agent it runs, by its id (claude-code); the first one installed and usable here when left out',
          ),
        name: z.string().min(1).max(80).optional().describe('Its name; one is made when left out'),
        worktree: z
          .boolean()
          .optional()
          .describe(
            'Works in a git worktree and branch of its own rather than in the folder itself; the folder must be a repository',
          ),
        sandbox: z
          .boolean()
          .optional()
          .describe('Its shell commands are confined to its folder and the hosts the person’s settings allow'),
        message: z.string().min(1).optional().describe('Its first message: what it is to do'),
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: false },
    },
    async ({ folder, runtime, name, worktree, sandbox, message }) => {
      try {
        if (!folder.startsWith('/') && !folder.startsWith('~/'))
          throw new Failure(2, 'invalid_request', 'The folder is a full path, or one from ~/');
        const made = await makeAgent(await engine(), { folder, runtime, name, worktree, sandbox, message });
        const { agent } = made;
        return json({
          id: agent.id,
          name: agent.name,
          state: agent.state,
          folder: agent.worktree?.path ?? agent.folder,
          delivery: made.message?.delivery ?? null,
        });
      } catch (error) {
        return refused(error);
      }
    },
  );

  server.registerTool(
    'list_inbox',
    {
      title: 'List what waits for the person',
      description:
        'Lists what waits for the person on this computer, the longest waiting first: approvals and questions agents asked, and shells whose program needs them. Use it to tell the person what needs them; no tool here answers these. Returns JSON: for each, the agent, what kind it is, since when, and what it says.',
      annotations: { readOnlyHint: true, openWorldHint: false },
    },
    async () => {
      try {
        const items = await (await engine()).inbox();
        return json(
          items.map((item) => ({ agent: item.agent, what: item.what, since: item.since, says: waitsFor(item) })),
        );
      } catch (error) {
        return refused(error);
      }
    },
  );

  return server;
}

/** Serves on stdio until the client closes it. */
export async function serve(): Promise<void> {
  serveStdio(server, { onerror: (error) => process.stderr.write(`murmello mcp: ${error.message}\n`) });
}
