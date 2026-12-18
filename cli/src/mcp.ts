import { randomUUID } from 'node:crypto';
import { type CallToolResult, McpServer } from '@modelcontextprotocol/server';
import { serveStdio } from '@modelcontextprotocol/server/stdio';
import { agentTerminalName, workspaceProfile } from '@murmello/contract';
import type { EngineClient } from '@murmello/contract/client';
import { z } from 'zod';
import packageJson from '../package.json' with { type: 'json' };
import { commandLine, commandWords, connect, Failure, failure, findAgent, makeAgent } from './engine.ts';
import { conversationText, doing, waitsFor } from './text.ts';
import { untils, waitFor } from './wait.ts';

const json = (value: unknown): CallToolResult => ({
  content: [{ type: 'text', text: JSON.stringify(value, null, 2) }],
});
const said = (text: string): CallToolResult => ({ content: [{ type: 'text', text }] });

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

  server.registerTool(
    'list_agents',
    {
      title: 'List agents',
      description:
        'Lists the coding agents on this computer, ended ones included, newest first; the Workspace agent is left out. Use it to find an agent to read, message or wait for, or to see which are busy. Returns JSON: for each agent its id, name, runtime, state (created, starting, running, waiting-user, idle, failed or ended), what it is doing or waiting for, its folder, and for one that runs in a terminal the command it `runs`.',
      annotations: { readOnlyHint: true, openWorldHint: false },
    },
    async () => {
      try {
        const agents = (await (await engine()).agents()).filter((agent) => agent.profile !== workspaceProfile);
        return json(
          agents.map((agent) => ({
            id: agent.id,
            name: agent.name,
            runtime: agent.runtime.type,
            state: agent.state,
            doing: doing(agent) || null,
            folder: agent.worktree?.path ?? agent.folder,
            ...(agent.command ? { runs: commandLine(agent.command) } : {}),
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
      title: 'Read an agent',
      description:
        'Reads what an agent last did, as text. For an agent that runs in a terminal (it has `runs` in `list_agents`): what its terminal shows, its last lines with colours taken out. For any other: the latest entries of its conversation, one line each: what the person or another agent said (`you`), the agent’s replies (`agent`), each tool call with its status (✓ done, ✗ failed, … running), approvals and questions and whether they were answered, and notices. Use it to see what an agent did or answered, for instance after `wait_for_agent`. Reading never starts or wakes the agent.',
      inputSchema: z.object({
        agent: agentInput,
        count: z
          .number()
          .int()
          .min(1)
          .max(500)
          .optional()
          .describe(
            'How many of its terminal’s last lines to read, 120 by default; or how many of the latest log events of its conversation (a tool’s updates count too), 40 by default',
          ),
      }),
      annotations: { readOnlyHint: true, openWorldHint: false },
    },
    async ({ agent, count }) => {
      try {
        const client = await engine();
        const found = await findAgent(client, agent);
        if (found.command) {
          const shown = await client.terminalText(found.id, agentTerminalName, count ?? 120);
          const head = `${found.name} (${found.id}), ${found.state}${shown.truncated ? '; earlier lines left out' : ''}`;
          return said(`${head}\n\n${shown.text.trimEnd() || '(its terminal shows nothing yet)'}`);
        }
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
        'Sends a message to an agent, as the person would type it. An idle agent starts a turn on it; with `when: "now"` (the default) an agent mid-turn is handed it in that turn; with `when: "idle"` it waits until the agent is idle. A message the agent can’t take at once is held and delivered later, never lost. Returns how it was delivered: `turn`, `handed`, `held` or `duplicate`. To an agent that runs in a terminal the text is typed into its program and Return pressed, and nothing is held: it is refused with `terminal_waiting` while its program waits for the person’s answer, which only the person gives. Follow with `wait_for_agent`, then `read_agent`, to get its answer.',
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
        'Creates a coding agent working in a folder on this computer. With `message`, sends it as its first message, which starts it working; without, it waits for one (`send_message`). With `command`, or where the Workspace agent itself runs in a terminal, it runs in a terminal of its own. Returns JSON: the new agent’s id, name and state, and how its message was delivered. Use `wait_for_agent` and `read_agent` to follow it.',
      inputSchema: z.object({
        folder: z.string().min(1).describe('The folder it works in: a full path, or one from ~/'),
        command: z
          .string()
          .min(1)
          .max(4000)
          .optional()
          .describe(
            'What it runs in a terminal of its own, as typed in a shell: a coding agent’s own command. Left out with no `runtime`, it runs what the Workspace agent runs, where that runs in a terminal',
          ),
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
    async ({ folder, command, runtime, name, worktree, sandbox, message }) => {
      try {
        if (!folder.startsWith('/') && !folder.startsWith('~/'))
          throw new Failure(2, 'invalid_request', 'The folder is a full path, or one from ~/');
        const client = await engine();
        const runs = command
          ? commandWords(command)
          : runtime
            ? undefined
            : (await client.agents()).find(
                (agent) => agent.profile === workspaceProfile && agent.state !== 'ended' && agent.command,
              )?.command;
        const made = await makeAgent(client, { folder, command: runs, runtime, name, worktree, sandbox, message });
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

export async function serve(): Promise<void> {
  serveStdio(server, { onerror: (error) => process.stderr.write(`murmello mcp: ${error.message}\n`) });
}
