import { type EngineAccess, engineUrl } from './shells.js';

/**
 * The other agents on this agent's board, as its coding agent reaches them: which it may message, and a message sent to
 * one, from the engine's own routes (`listPeers`, `sendAsAgent`). The board's lines are the person's permission, so the
 * engine decides who may be reached; nothing here is a runtime's. The engine's address is read at each call, and the
 * token is the agent's own (`shells.ts`), which reads this agent and sends as it.
 */

async function call(access: EngineAccess, path: string, body?: unknown): Promise<unknown> {
  const url = await engineUrl(access);
  if (!url) throw new Error('the engine isn’t running');
  const response = await fetch(`${url}/v1/agents/${access.agent}${path}`, {
    method: body === undefined ? 'GET' : 'POST',
    headers: {
      Authorization: `Bearer ${access.token}`,
      ...(body === undefined ? {} : { 'Content-Type': 'application/json' }),
    },
    ...(body === undefined ? {} : { body: JSON.stringify(body) }),
    signal: AbortSignal.timeout(30_000),
  });
  const said = (await response.json().catch(() => null)) as { error?: string } | null;
  if (!response.ok)
    throw new Error(refusals[said?.error ?? ''] ?? said?.error ?? `the engine answered ${response.status}`);
  return said;
}

/** The engine's refusals, said so the coding agent knows what to do next. */
const refusals: Record<string, string> = {
  no_line:
    'no line on your board lets you message that agent (the person draws the lines between agents). Use list_peers to see whom you can message.',
  agent_not_found: 'no agent on your board has that handle or id. Use list_peers to see whom you can message.',
  agent_ended: 'that agent has ended.',
  agent_unavailable: 'that agent couldn’t be started to take the message. Try again later.',
};

type Peer = { agent: string; name: string; handle: string; state: string; may: string[] };

/** The words for an agent's state, as the coding agent is told them. */
export const stateWords: Record<string, string> = {
  created: 'not started yet; a message starts it',
  starting: 'starting',
  running: 'working on a turn',
  'waiting-user': 'waiting for the person',
  idle: 'idle',
  failed: 'failed to start; a message tries again',
};

/** The agents this one may message, said as a short text for the coding agent. */
export async function listPeers(access: EngineAccess): Promise<string> {
  const { peers } = (await call(access, '/peers')) as { peers: Peer[] };
  if (!peers.length) return 'There is no agent you can message: no line on your board leads from you to another agent.';
  return peers.map((peer) => `${peer.handle}: ${peer.name} — ${stateWords[peer.state] ?? peer.state}`).join('\n');
}

/** What became of a message sent, as the coding agent is told it. */
export const deliveryWords: Record<string, string> = {
  turn: 'It was idle, and started working on your message.',
  handed: 'It is working, and was handed your message to read at its next step.',
  held: 'It is busy, so your message waits and goes to it as soon as it is idle.',
  duplicate: 'It already had this message.',
};

/** A message to another agent on the board, by its handle or id; `idle` waits for it to be idle. */
export async function sendMessage(access: EngineAccess, to: string, text: string, idle: boolean): Promise<string> {
  const { delivery } = (await call(access, '/send', { to, text, ...(idle ? { when: 'idle' } : {}) })) as {
    delivery: string;
  };
  return `Sent to ${to}. ${deliveryWords[delivery] ?? ''} Its answer, if it sends one, comes to you as a message of its own.`.trim();
}

export const peerToolText = {
  list: 'Lists the other agents on your board that you can send a message to, each by its handle, its name and what it is doing now. The person draws the lines between agents that decide this.',
  send: 'Sends a message to another agent on your board, by its handle (as list_peers names it) or its id. It reads your message as a message from you, and can answer with a message of its own, which comes to you as a new message; this tool does not wait for an answer. Use it to ask another agent something, tell it what you did, or hand it information it needs. By default the message reaches it at once (read at its next step when it is working); set wait_for_idle to have it wait until the agent has finished what it is doing.',
};
