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

export interface Socket {
  readonly readyState: number;
  send(data: string): void;
  close(code?: number, reason?: string): void;
  onopen: ((event: Event) => void) | null;
  onmessage: ((event: MessageEvent) => void) | null;
  onclose: ((event: CloseEvent) => void) | null;
  onerror: ((event: Event) => void) | null;
}

export type SocketFactory = (url: string, headers: Record<string, string>) => Socket;

export type EngineOptions = {
  url: string;
  token?: string;
  fetch?: typeof globalThis.fetch;
  WebSocket?: SocketFactory;
  locate?: () => Promise<{ url: string; token?: string }>;
};

const inNode = typeof process !== 'undefined' && typeof process.versions?.node === 'string';

function defaultSocket(url: string, headers: Record<string, string>): Socket {
  const Native = globalThis.WebSocket as unknown as new (url: string, init?: unknown) => Socket;
  if (typeof Native !== 'function') throw new EngineError('websocket_missing');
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

  get url(): string {
    return this.address;
  }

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

  async call<T = unknown>(method: string, route: string, body?: unknown): Promise<T> {
    try {
      return await this.once<T>(method, route, body);
    } catch (error) {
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

  socket(route: string): Socket {
    return this.opener(`${this.address.replace(/^http/, 'ws')}${route}`, this.headers());
  }

  describe(): Promise<EngineDescription> {
    return this.call('GET', '/v1/engine');
  }

  async fit(): Promise<EngineFit> {
    return engineFit((await this.describe()).contract);
  }

  async runtimes(): Promise<Runtime[]> {
    return (await this.call<{ runtimes: Runtime[] }>('GET', '/v1/runtimes')).runtimes;
  }

  async setRuntimeUpdate(type: string, auto: boolean): Promise<Runtime> {
    const path = `/v1/runtimes/${encodeURIComponent(type)}/update`;
    return (await this.call<{ runtime: Runtime }>('PUT', path, { auto })).runtime;
  }

  async lookForRuntimeUpdate(type: string): Promise<Runtime> {
    const path = `/v1/runtimes/${encodeURIComponent(type)}/update`;
    return (await this.call<{ runtime: Runtime }>('POST', path)).runtime;
  }

  findFolders(q: string): Promise<FolderList> {
    return this.call('GET', `/v1/folders?${new URLSearchParams({ q })}`);
  }

  async agents(): Promise<Agent[]> {
    return (await this.call<{ agents: Agent[] }>('GET', '/v1/agents')).agents;
  }

  async agent(id: string): Promise<Agent> {
    return (await this.call<{ agent: Agent }>('GET', path(id))).agent;
  }

  async createAgent(agent: NewAgent): Promise<Agent> {
    return (await this.call<{ agent: Agent }>('POST', '/v1/agents', agent)).agent;
  }

  forkAgent(agent: string, event: number, name?: string): Promise<ForkedAgent> {
    return this.call('POST', path(agent, '/fork'), name === undefined ? { event } : { event, name });
  }

  async startAgent(id: string): Promise<Agent> {
    return (await this.call<{ agent: Agent }>('POST', path(id, '/start'))).agent;
  }

  restartAgent(id: string): Promise<Restart> {
    return this.call('POST', path(id, '/restart'));
  }

  async endAgent(id: string): Promise<Agent> {
    return (await this.call<{ agent: Agent }>('DELETE', path(id))).agent;
  }

  async purgeAgent(id: string): Promise<void> {
    await this.call('POST', path(id, '/purge'));
  }

  sendMessage(agent: string, message: NewMessage): Promise<SentMessage> {
    return this.call('POST', path(agent, '/messages'), message);
  }

  conversationEvents(
    agent: string,
    page: { since?: number; before?: number; limit?: number } = {},
  ): Promise<ConversationPage> {
    const query = new URLSearchParams();
    for (const [key, value] of Object.entries(page)) if (value !== undefined) query.set(key, String(value));
    const asked = query.toString();
    return this.call('GET', path(agent, `/conversation/events${asked ? `?${asked}` : ''}`));
  }

  async remoteAccess(): Promise<RemoteLevel> {
    return (await this.call<{ level: RemoteLevel }>('GET', '/v1/remote')).level;
  }

  async setRemoteAccess(level: RemoteLevel): Promise<RemoteLevel> {
    return (await this.call<{ level: RemoteLevel }>('PUT', '/v1/remote', { level })).level;
  }

  async hooks(): Promise<Hook[]> {
    return (await this.call<{ hooks: Hook[] }>('GET', '/v1/hooks')).hooks;
  }

  async replaceHooks(hooks: HookInput[]): Promise<Hook[]> {
    return (await this.call<{ hooks: Hook[] }>('PUT', '/v1/hooks', { hooks })).hooks;
  }

  async inbox(): Promise<InboxItem[]> {
    return (await this.call<{ items: InboxItem[] }>('GET', '/v1/inbox')).items;
  }

  async boards(): Promise<Board[]> {
    return (await this.call<{ boards: Board[] }>('GET', '/v1/boards')).boards;
  }

  async terminals(agent: string): Promise<Terminal[]> {
    return (await this.call<{ terminals: Terminal[] }>('GET', path(agent, '/terminals'))).terminals;
  }

  terminalText(agent: string, name: string, lines?: number): Promise<TerminalOutput> {
    const query = lines === undefined ? '' : `?lines=${lines}`;
    return this.call('GET', path(agent, `/terminals/${encodeURIComponent(name)}/output${query}`));
  }

  terminalCommands(agent: string, name: string, last?: number, lines?: number): Promise<TerminalCommands> {
    const query = new URLSearchParams();
    if (last !== undefined) query.set('last', String(last));
    if (lines !== undefined) query.set('lines', String(lines));
    const asked = query.size ? `?${query}` : '';
    return this.call('GET', path(agent, `/terminals/${encodeURIComponent(name)}/commands${asked}`));
  }

  events(handlers: EventHandlers, options?: EventOptions): EngineEvents {
    return followEvents(this, handlers, options);
  }
}
