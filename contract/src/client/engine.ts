import { type EngineFit, engineFit } from '../version.ts';
import { type EngineEvents, type EventHandlers, type EventOptions, followEvents } from './events.ts';
import type {
  Agent,
  Board,
  ConversationPage,
  EngineDescription,
  FolderList,
  ForkedAgent,
  Hook,
  HookInput,
  InboxItem,
  NewAgent,
  NewMessage,
  RemoteLevel,
  Restart,
  Runtime,
  SentMessage,
  Terminal,
  TerminalCommands,
  TerminalOutput,
} from './types.ts';

/**
 * A client of one engine, at its loopback address. Every request carries the engine's token
 * (`Authorization: Bearer <token>`), WebSockets included. A host that adds the token on the way out itself (the desktop
 * app's shell does, so its page never holds it) leaves `token` out.
 */

/** A refusal: the HTTP status and the engine's code for it (`{"error": code}`); `engine_unreachable` when nothing
 *  answered, or what answered wasn't the engine. */
export class EngineError extends Error {
  override readonly name = 'EngineError';
  readonly code: string;
  readonly status: number;
  constructor(code: string, status = 0) {
    super(status ? `${code} (${status})` : code);
    this.code = code;
    this.status = status;
  }
}

/** The part of a WebSocket this package uses: the browser's, and Node's own (undici's), are both one. */
export interface Socket {
  readonly readyState: number;
  send(data: string): void;
  close(code?: number, reason?: string): void;
  onopen: ((event: Event) => void) | null;
  onmessage: ((event: MessageEvent) => void) | null;
  onclose: ((event: CloseEvent) => void) | null;
  onerror: ((event: Event) => void) | null;
}

/** Opens a WebSocket to `url` with these headers on its upgrade request. */
export type SocketFactory = (url: string, headers: Record<string, string>) => Socket;

export type EngineOptions = {
  /** The engine's address, as `engine.json` says it: `http://127.0.0.1:<port>`. */
  url: string;
  /** The engine's token; left out where the host adds it to each request. */
  token?: string;
  fetch?: typeof globalThis.fetch;
  /** How a WebSocket is opened. By default, the global `WebSocket`: in Node (22 and later) with the headers on its
   *  upgrade, which Node's own takes; in a browser without them, which can't set any (its host has to add the token). */
  WebSocket?: SocketFactory;
  /** Where the engine is now, read again when it can't be reached or refuses the token: an engine that restarts (to
   *  update, say) listens at another port with another token. `discover` passes one that reads `engine.json` again. */
  locate?: () => Promise<{ url: string; token?: string }>;
};

const inNode = typeof process !== 'undefined' && typeof process.versions?.node === 'string';

function defaultSocket(url: string, headers: Record<string, string>): Socket {
  const Native = globalThis.WebSocket as unknown as new (url: string, init?: unknown) => Socket;
  if (typeof Native !== 'function') throw new EngineError('websocket_missing');
  // Node's WebSocket (undici's) takes `{ headers }` beside the standard's protocols; a browser's would read that object
  // as a protocol's name.
  return inNode ? new Native(url, { headers }) : new Native(url);
}

const path = (agent: string, rest = '') => `/v1/agents/${encodeURIComponent(agent)}${rest}`;

export class EngineClient {
  private address: string;
  private token: string | undefined;
  private readonly fetcher: typeof globalThis.fetch;
  private readonly opener: SocketFactory;
  private readonly locator: EngineOptions['locate'];
  private locating: Promise<boolean> | undefined;

  constructor(options: EngineOptions) {
    this.address = options.url.replace(/\/+$/, '');
    this.token = options.token;
    this.fetcher = options.fetch ?? ((input, init) => globalThis.fetch(input, init));
    this.opener = options.WebSocket ?? defaultSocket;
    this.locator = options.locate;
  }

  /** The engine's address, as last found. */
  get url(): string {
    return this.address;
  }

  /** Reads where the engine is again, with `locate`: says whether its address or token changed. Calls made at once
   *  share one reading; without `locate`, nothing changes. */
  relocate(): Promise<boolean> {
    const locate = this.locator;
    if (!locate) return Promise.resolve(false);
    this.locating ??= locate()
      .then(
        (found) => {
          const url = found.url.replace(/\/+$/, '');
          const moved = url !== this.address || found.token !== this.token;
          this.address = url;
          this.token = found.token;
          return moved;
        },
        () => false,
      )
      .finally(() => {
        this.locating = undefined;
      });
    return this.locating;
  }

  private headers(): Record<string, string> {
    return this.token ? { authorization: `Bearer ${this.token}` } : {};
  }

  /** A request to any route: its answer's JSON (null for 204), or an `EngineError` with its status and code. A body of
   *  bytes goes as `application/octet-stream`, anything else as JSON. */
  async call<T = unknown>(method: string, route: string, body?: unknown): Promise<T> {
    try {
      return await this.once<T>(method, route, body);
    } catch (error) {
      // Nothing answered, or the token was refused: the engine may have restarted elsewhere. Asked again once if so.
      const lost = error instanceof EngineError && (error.status === 0 || error.status === 401);
      if (lost && (await this.relocate())) return this.once<T>(method, route, body);
      throw error;
    }
  }

  private async once<T>(method: string, route: string, body?: unknown): Promise<T> {
    const bytes = body instanceof Uint8Array || (typeof Blob !== 'undefined' && body instanceof Blob);
    const headers = this.headers();
    if (body !== undefined) headers['content-type'] = bytes ? 'application/octet-stream' : 'application/json';
    let response: Response;
    try {
      response = await this.fetcher(`${this.address}${route}`, {
        method,
        headers,
        ...(body === undefined ? {} : { body: bytes ? (body as BodyInit) : JSON.stringify(body) }),
      });
    } catch {
      throw new EngineError('engine_unreachable');
    }
    if (response.status === 204) return null as T;
    const answer: unknown = await response.json().catch(() => null);
    if (!response.ok) {
      const code = (answer as { error?: unknown } | null)?.error;
      throw new EngineError(typeof code === 'string' ? code : 'engine_unreachable', response.status);
    }
    return answer as T;
  }

  /** A WebSocket to one of the engine's routes, with the token on its upgrade. */
  socket(route: string): Socket {
    return this.opener(`${this.address.replace(/^http/, 'ws')}${route}`, this.headers());
  }

  /** The engine's version, the contract it speaks and the conversation features it offers. */
  describe(): Promise<EngineDescription> {
    return this.call('GET', '/v1/engine');
  }

  /** Whether this engine serves an app built on this contract, or is too old or too new for it (`engineFit`). */
  async fit(): Promise<EngineFit> {
    return engineFit((await this.describe()).contract);
  }

  /** The coding agents the engine drives, and which this machine has. */
  async runtimes(): Promise<Runtime[]> {
    return (await this.call<{ runtimes: Runtime[] }>('GET', '/v1/runtimes')).runtimes;
  }

  /** Whether the engine looks for newer releases of a coding agent it holds a copy of on its own. */
  async setRuntimeUpdate(type: string, auto: boolean): Promise<Runtime> {
    const path = `/v1/runtimes/${encodeURIComponent(type)}/update`;
    return (await this.call<{ runtime: Runtime }>('PUT', path, { auto })).runtime;
  }

  /** Looks for a newer release of a coding agent now; answered at once, and `runtimes()` says how it goes. */
  async lookForRuntimeUpdate(type: string): Promise<Runtime> {
    const path = `/v1/runtimes/${encodeURIComponent(type)}/update`;
    return (await this.call<{ runtime: Runtime }>('POST', path)).runtime;
  }

  /** The folders on the engine's computer what was typed could become: a path read live, a name looked up in the
   *  index of home. While `indexing`, asking again shortly may find more. */
  findFolders(q: string): Promise<FolderList> {
    return this.call('GET', `/v1/folders?${new URLSearchParams({ q })}`);
  }

  /** Every agent on this machine, ended ones included, newest first. */
  async agents(): Promise<Agent[]> {
    return (await this.call<{ agents: Agent[] }>('GET', '/v1/agents')).agents;
  }

  async agent(id: string): Promise<Agent> {
    return (await this.call<{ agent: Agent }>('GET', path(id))).agent;
  }

  /** Makes an agent; it runs once started (`start`), or once its conversation is opened. */
  async createAgent(agent: NewAgent): Promise<Agent> {
    return (await this.call<{ agent: Agent }>('POST', '/v1/agents', agent)).agent;
  }

  /** Forks an agent's conversation into a new agent, up to one of its events: a reply of the agent's, kept, or a
   *  message of the person's, left out and given back as `draft`. The new agent runs once its conversation is opened. */
  forkAgent(agent: string, event: number, name?: string): Promise<ForkedAgent> {
    return this.call('POST', path(agent, '/fork'), name === undefined ? { event } : { event, name });
  }

  /** Asks for an agent to run, or an ended one to run again; answered at once. */
  async startAgent(id: string): Promise<Agent> {
    return (await this.call<{ agent: Agent }>('POST', path(id, '/start'))).agent;
  }

  /** Restarts an agent in place, its conversation kept: now, or once its running turn ends. */
  restartAgent(id: string): Promise<Restart> {
    return this.call('POST', path(id, '/restart'));
  }

  /** Ends an agent: its processes stop, its folder and conversation stay. */
  async endAgent(id: string): Promise<Agent> {
    return (await this.call<{ agent: Agent }>('DELETE', path(id))).agent;
  }

  /** Deletes an ended agent and its conversation for good; its folder stays. */
  async purgeAgent(id: string): Promise<void> {
    await this.call('POST', path(id, '/purge'));
  }

  /** Sends an agent a message: it starts a turn, goes to the running one, or is held until the agent can take it. */
  sendMessage(agent: string, message: NewMessage): Promise<SentMessage> {
    return this.call('POST', path(agent, '/messages'), message);
  }

  /** A page of an agent's conversation log, read without opening it: after `since`, before `before`, or the latest;
   *  `limit` events at most (200 when left out). Reading never starts or wakes the agent. */
  conversationEvents(
    agent: string,
    page: { since?: number; before?: number; limit?: number } = {},
  ): Promise<ConversationPage> {
    const query = new URLSearchParams();
    for (const [key, value] of Object.entries(page)) if (value !== undefined) query.set(key, String(value));
    const asked = query.toString();
    return this.call('GET', path(agent, `/conversation/events${asked ? `?${asked}` : ''}`));
  }

  /** What the person's other computers may do on this engine's machine. */
  async remoteAccess(): Promise<RemoteLevel> {
    return (await this.call<{ level: RemoteLevel }>('GET', '/v1/remote')).level;
  }

  /** Sets it: the owner's alone, so only from an app or the CLI on that machine. */
  async setRemoteAccess(level: RemoteLevel): Promise<RemoteLevel> {
    return (await this.call<{ level: RemoteLevel }>('PUT', '/v1/remote', { level })).level;
  }

  /** The programs the engine runs when something happens to an agent. */
  async hooks(): Promise<Hook[]> {
    return (await this.call<{ hooks: Hook[] }>('GET', '/v1/hooks')).hooks;
  }

  /** Replaces every hook with these; answers them as kept, each with its id. */
  async replaceHooks(hooks: HookInput[]): Promise<Hook[]> {
    return (await this.call<{ hooks: Hook[] }>('PUT', '/v1/hooks', { hooks })).hooks;
  }

  /** What waits for the person, the longest waiting first. */
  async inbox(): Promise<InboxItem[]> {
    return (await this.call<{ items: InboxItem[] }>('GET', '/v1/inbox')).items;
  }

  /** Every board, in its order. */
  async boards(): Promise<Board[]> {
    return (await this.call<{ boards: Board[] }>('GET', '/v1/boards')).boards;
  }

  /** The shells beside an agent, the first opened first. */
  async terminals(agent: string): Promise<Terminal[]> {
    return (await this.call<{ terminals: Terminal[] }>('GET', path(agent, '/terminals'))).terminals;
  }

  /** What a terminal shows, as text: its last `lines` (200 when left out). */
  terminalText(agent: string, name: string, lines?: number): Promise<TerminalOutput> {
    const query = lines === undefined ? '' : `?lines=${lines}`;
    return this.call('GET', path(agent, `/terminals/${encodeURIComponent(name)}/output${query}`));
  }

  /** The last commands run in a terminal: `last` of them (10 when left out), each with its last `lines` (200). */
  terminalCommands(agent: string, name: string, last?: number, lines?: number): Promise<TerminalCommands> {
    const query = new URLSearchParams();
    if (last !== undefined) query.set('last', String(last));
    if (lines !== undefined) query.set('lines', String(lines));
    const asked = query.size ? `?${query}` : '';
    return this.call('GET', path(agent, `/terminals/${encodeURIComponent(name)}/commands${asked}`));
  }

  /** Follows the engine's events (`/v1/events`) until the answer's `close`. */
  events(handlers: EventHandlers, options?: EventOptions): EngineEvents {
    return followEvents(this, handlers, options);
  }
}
