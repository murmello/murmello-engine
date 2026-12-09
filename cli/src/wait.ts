import { type Agent, type EngineClient, EngineError } from '@murmello/contract/client';

/**
 * Waiting for an agent to reach a state, on the engine's events. The agent is read once at the start (so one already
 * there returns at once) and again each time the stream opens or asks for a resync (so nothing missed between is lost);
 * every `agent` event for it after that is judged as it comes, the newest revision kept.
 */

export const untils = ['idle', 'waiting', 'ended'] as const;
export type Until = (typeof untils)[number];

/** Why the wait returned: `reached` the state asked for; or the agent `ended` or `failed` first, was `removed`, the time
 *  ran out (`timeout`), or the caller stopped waiting (`cancelled`). */
export type Waited = {
  why: 'reached' | 'ended' | 'failed' | 'removed' | 'timeout' | 'cancelled';
  /** The agent as last seen; null when it was removed. */
  agent: Agent | null;
};

/** Whether the agent is where `until` asks: `idle` between turns, `waiting` for the person (an approval, a question or a
 *  shell), or `ended`. */
export function reached(agent: Agent, until: Until): boolean {
  switch (until) {
    case 'idle':
      return agent.state === 'idle';
    case 'waiting':
      return agent.state === 'waiting-user' || agent.waiting !== null || agent.waitingTerminals.length > 0;
    case 'ended':
      return agent.state === 'ended';
  }
}

export function waitFor(
  client: EngineClient,
  id: string,
  until: Until,
  options: { timeoutMs?: number; signal?: AbortSignal } = {},
): Promise<Waited> {
  return new Promise((resolve, reject) => {
    let last: Agent | null = null;
    let done = false;
    let timer: ReturnType<typeof setTimeout> | undefined;

    const stop = () => {
      if (done) return false;
      done = true;
      clearTimeout(timer);
      options.signal?.removeEventListener('abort', cancelled);
      stream.close();
      return true;
    };
    const finish = (why: Waited['why']) => {
      if (stop()) resolve({ why, agent: why === 'removed' ? null : last });
    };
    const fail = (error: unknown) => {
      if (stop()) reject(error);
    };
    const cancelled = () => finish('cancelled');

    const judge = (agent: Agent) => {
      if (done || (last && agent.revision < last.revision)) return;
      last = agent;
      if (reached(agent, until)) finish('reached');
      // An agent that ended never gets anywhere else; one that failed waits for someone to start it again.
      else if (agent.state === 'ended') finish('ended');
      else if (agent.state === 'failed' && until !== 'ended') finish('failed');
    };
    const read = () => {
      client.agent(id).then(judge, (error: unknown) => {
        if (error instanceof EngineError && error.code === 'agent_not_found') finish('removed');
        // Nothing answered: the stream reads it again once the engine is back.
        else if (!(error instanceof EngineError && error.status === 0)) fail(error);
      });
    };

    const stream = client.events({
      onOpen: read,
      onResync: read,
      onEvent: (event) => {
        if (event.type === 'agent' && event.agent.id === id) judge(event.agent);
        else if (event.type === 'agent.removed' && event.id === id) finish('removed');
      },
    });
    if (options.timeoutMs !== undefined) timer = setTimeout(() => finish('timeout'), options.timeoutMs);
    if (options.signal?.aborted) cancelled();
    else options.signal?.addEventListener('abort', cancelled);
    read();
  });
}
