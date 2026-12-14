import { eventSilentSeconds } from '../engine-routes.ts';
import type { EngineClient, Socket } from './engine.ts';
import { number, record } from './json.ts';
import type { EngineEvent } from './types.ts';

export type EventHandlers = {
  onOpen?: () => void;
  onEvent?: (event: EngineEvent) => void;
  onResync?: () => void;
  onLost?: () => void;
};

export type EventOptions = {
  since?: number;
};

export type EngineEvents = {
  readonly seq: number | undefined;
  readonly open: boolean;
  close(): void;
};

export function followEvents(client: EngineClient, handlers: EventHandlers, options: EventOptions = {}): EngineEvents {
  let seq = options.since;
  let socket: Socket | null = null;
  let open = false;
  let closed = false;
  let attempt = 0;
  let opened = false;
  let retry: ReturnType<typeof setTimeout> | undefined;
  let silence: ReturnType<typeof setTimeout> | undefined;

  const later = (wait: number) => {
    clearTimeout(retry);
    retry = setTimeout(() => void client.relocate().then(connect), wait);
  };

  const lost = (code?: number) => {
    clearTimeout(silence);
    socket = null;
    const was = open;
    open = false;
    if (closed) return;
    if (was) handlers.onLost?.();
    const wait = attempt === 0 ? (code === 1012 ? 0 : 300) : Math.min(30, 2 ** Math.min(attempt, 5)) * 1000;
    attempt += 1;
    later(wait);
  };

  const heard = (current: Socket) => {
    clearTimeout(silence);
    silence = setTimeout(() => {
      if (socket !== current) return;
      current.close(4000, 'silent');
      current.onclose = null;
      lost();
    }, eventSilentSeconds * 1000);
  };

  function connect() {
    if (closed) return;
    const asked = seq;
    let current: Socket;
    try {
      current = client.socket(asked === undefined ? '/v1/events' : `/v1/events?since=${asked}`);
    } catch {
      lost();
      return;
    }
    socket = current;
    heard(current);
    current.onopen = () => heard(current);
    current.onerror = () => {};
    current.onclose = (event) => {
      if (socket === current) lost(event.code);
    };
    current.onmessage = (message) => {
      if (socket !== current || typeof message.data !== 'string') return;
      heard(current);
      let frame: Record<string, unknown> | undefined;
      try {
        frame = record(JSON.parse(message.data));
      } catch {
        return;
      }
      if (!frame) return;
      const numbered = number(frame, 'seq');
      if (numbered !== undefined) seq = numbered;
      switch (frame.type) {
        case 'hello': {
          open = true;
          attempt = 0;
          const resumed = opened || options.since !== undefined;
          opened = true;
          handlers.onOpen?.();
          if (resumed && (asked === undefined || numbered === undefined)) handlers.onResync?.();
          return;
        }
        case 'ping':
          return;
        case 'resync':
          handlers.onResync?.();
          return;
        default:
          handlers.onEvent?.(frame as EngineEvent);
      }
    };
  }

  connect();
  return {
    get seq() {
      return seq;
    },
    get open() {
      return open;
    },
    close() {
      closed = true;
      open = false;
      clearTimeout(retry);
      clearTimeout(silence);
      const current = socket;
      socket = null;
      current?.close(1000);
    },
  };
}
