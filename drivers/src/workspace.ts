import { type EngineAccess, engineUrl } from './shells.js';

async function call(access: EngineAccess, method: 'GET' | 'POST', path: string, body?: unknown): Promise<unknown> {
  const url = await engineUrl(access);
  if (!url) throw new Error('the engine isn’t running');
  const response = await fetch(`${url}/v1/agents/${access.agent}/workspace${path}`, {
    method,
    headers: {
      Authorization: `Bearer ${access.token}`,
      ...(body === undefined ? {} : { 'Content-Type': 'application/json' }),
    },
    ...(body === undefined ? {} : { body: JSON.stringify(body) }),
    signal: AbortSignal.timeout(90_000),
  });
  const said = (await response.json().catch(() => null)) as { error?: string } | null;
  if (!response.ok)
    throw new Error(refusals[said?.error ?? ''] ?? said?.error ?? `the engine answered ${response.status}`);
  return said;
}

const stateWords: Record<string, string> = {
  created: 'not started yet; a message starts it',
  starting: 'starting',
  running: 'working on a turn',
  'waiting-user': 'waiting for the person',
  idle: 'idle',
  failed: 'failed to start; a message tries again',
};

const deliveryWords: Record<string, string> = {
  turn: 'It was idle, and started working on your message.',
  handed: 'It is working, and was handed your message to read at its next step.',
  held: 'It is busy, so your message waits and goes to it as soon as it is idle.',
  duplicate: 'It already had this message.',
};

const refusals: Record<string, string> = {
  agent_not_found: 'no agent has that id. Use list_agents to see the agents there are.',
  agent_ended: 'that agent has ended.',
  agent_unavailable: 'that agent couldn’t be started to take the message. Try again later.',
  folder_not_found: 'there is no folder at that path.',
  profile_not_found: 'no profile has that id. list_agents names the profiles there are.',
  not_a_repository: 'that folder isn’t a git repository, so it has no worktrees. Start the agent without one.',
  worktree_failed: 'the worktree couldn’t be made.',
  runtime_missing: 'Claude Code isn’t installed on this computer.',
  forbidden: 'only the Workspace agent has this tool.',
  invalid_request:
    'the engine didn’t take that. Check the folder (a full path, or ~/…), the name (1 to 80 characters) and the profile.',
};

type Seen = {
  id: string;
  name: string;
  state: string;
  folder: string;
  worktree: { path: string; branch: string } | null;
  profile?: string | null;
  activity: { step: string } | null;
  waiting: { what: string } | null;
};
type Listed = { agents: Seen[]; ended: number; profiles: { id: string; name: string }[] };
type Entry = { kind: 'user' | 'message' | 'tool'; at: string; text: string; from: string | null };

function doing(agent: Seen): string {
  const state = stateWords[agent.state] ?? agent.state;
  if (agent.waiting) return `${state}: ${agent.waiting.what}`;
  return agent.activity ? `${state}: ${agent.activity.step}` : state;
}

const place = (agent: Seen) =>
  agent.worktree ? `${agent.worktree.path} (a worktree of ${agent.folder}, on ${agent.worktree.branch})` : agent.folder;

export async function listAgents(access: EngineAccess): Promise<string> {
  const { agents, ended, profiles } = (await call(access, 'GET', '/agents')) as Listed;
  const named = new Map(profiles.map((profile) => [profile.id, profile.name]));
  const lines = agents.map((agent) => {
    const on = agent.profile ? `\n  profile: ${named.get(agent.profile) ?? agent.profile}` : '';
    return `${agent.id}: ${agent.name}\n  ${doing(agent)}\n  works in ${place(agent)}${on}`;
  });
  const none = 'No agent is running or idle on this computer.';
  const more = ended ? `\n\n${ended} more ${ended === 1 ? 'has' : 'have'} ended.` : '';
  const offered = profiles.length
    ? `\n\nProfiles an agent can be started on, beside the person’s own: ${profiles.map((profile) => `${profile.name} (${profile.id})`).join(', ')}.`
    : '';
  return `${lines.length ? lines.join('\n\n') : none}${more}${offered}`;
}

const entryWords = (entry: Entry) => {
  if (entry.kind === 'user')
    return `${entry.from ? `${entry.from} said to it` : 'The person said to it'}: ${entry.text}`;
  return entry.kind === 'message' ? `It replied: ${entry.text}` : `It used a tool: ${entry.text}`;
};

export async function readAgent(access: EngineAccess, id: string, entries: number): Promise<string> {
  const query = new URLSearchParams({ limit: String(entries) });
  const read = (await call(access, 'GET', `/agents/${id}?${query}`)) as { agent: Seen; entries: Entry[] };
  const head = `${read.agent.name} (${read.agent.id}) — ${doing(read.agent)}\nworks in ${place(read.agent)}`;
  if (!read.entries.length) return `${head}\n\nNothing has been said in its conversation yet.`;
  const said = read.entries.map((entry) => `[${entry.at}] ${entryWords(entry)}`).join('\n\n');
  return `${head}\n\nThe latest of its conversation:\n\n${said}`;
}

const afterSending = 'It does not answer you here: read it later with read_agent to see what it did.';

export async function sendToAgent(access: EngineAccess, id: string, text: string, idle: boolean): Promise<string> {
  const { delivery } = (await call(access, 'POST', `/agents/${id}/messages`, {
    text,
    ...(idle ? { when: 'idle' } : {}),
  })) as { delivery: string };
  return `Sent to ${id}. ${deliveryWords[delivery] ?? ''} ${afterSending}`.replace(/ +/g, ' ');
}

export async function startAgent(
  access: EngineAccess,
  asked: { folder: string; text: string; name?: string; worktree?: boolean; profile?: string },
): Promise<string> {
  const { agent, delivery } = (await call(access, 'POST', '/agents', asked)) as {
    agent: Seen;
    delivery: string | null;
  };
  const started = delivery
    ? `It is working on its first message. ${afterSending}`
    : 'Its first message didn’t reach it: send it again with send_to_agent.';
  return `Started ${agent.name} (${agent.id}), which works in ${place(agent)}. ${started}`;
}

export async function stopAgent(access: EngineAccess, id: string): Promise<string> {
  const { inTurn, stopped } = (await call(access, 'POST', `/agents/${id}/stop`, {})) as {
    inTurn: boolean;
    stopped: boolean;
  };
  if (!inTurn) return 'It was in no turn, so there was nothing to stop.';
  return stopped
    ? 'Its turn was stopped.'
    : 'It was told to stop and hadn’t yet when this answered. Read it again to see.';
}

export const workspaceToolText = {
  list: 'Lists every agent on this computer that hasn’t ended: its id, its name, what it is doing now (its state, and its step or what it waits on the person for), where it works and the profile it is on. Also names the profiles a new agent can be started on. Use it before you say what the agents are doing or act on one.',
  read: 'Reads one agent, by its id: what it is doing, and the latest of its conversation, the oldest first (what was said to it, what it replied, the tools it used). Use it to see what an agent did, whether it finished, and what it answered to a message you sent. It never starts or wakes the agent.',
  send: 'Sends a message to an agent, by its id. The agent reads it as a message from the Workspace agent: an idle agent starts working on it, and one that is working reads it at its next step (set wait_for_idle to have it wait until the agent has finished). This tool does not wait for an answer and the agent cannot message you back: use read_agent later. The agent knows nothing of your conversation, so put everything it needs in the message.',
  start:
    'Starts a new agent in a folder on a first message, which it begins working on at once. Put the whole task in the message. Set worktree to have it work in a git worktree of the folder’s repository on a branch of its own, which keeps it apart from other agents in the same folder. Only start an agent the person asked for.',
  stop: 'Stops the turn an agent is in, by its id, as the person’s own Stop does. The agent stays, idle, with its conversation and its changes as they are. Only stop an agent the person asked you to stop.',
};
