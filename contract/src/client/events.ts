import { eventSilentSeconds } from '../engine-routes.ts';
import type { EngineClient, Socket } from './engine.ts';
import { number, record } from './json.ts';
import type { EngineEvent } from './types.ts';

/**
 * The engine's events (`GET /v1/events`), followed across lost connections. The engine says `hello` first; the app then
 * reads each list it shows once and applies the frames that follow. A stream is lost when it closes or when nothing,
 * not even a ping, came for `eventSilentSeconds`; it is opened again at once when the engine closed it restarting
 * (1012), else after a wait that grows to half a minute.
 *
 * An engine that replays numbers its frames (`seq`): the stream is opened again from the last one seen
 * (`?since=<seq>`), and only what was missed comes. Without numbers, or opened again without them, nothing says what was
 * missed: `onResync` is called, as for the engine's own `resync`, and the app reads every list again.
 */

export type EventHandlers = {
  /** The stream is open (its hello came): on the first, the app reads the lists it shows. */
  onOpen?: () => void;
  /** An agent or a board as it is now, one gone, or a board's tasks to read again. */
  onEvent?: (event: EngineEvent) => void;
  /** More changed than the stream kept, or a lost stream came back without replay: read every list again. */
  onResync?: () => void;
  /** The stream was lost; it is being opened again. */
  onLost?: () => void;
};

export type EventOptions = {
  /** Start after this event, as an app that kept the lists it read and the last `seq` it saw. */
  since?: number;
};

export type EngineEvents = {
  /** The last `seq` seen, for an engine that numbers its frames. */
  readonly seq: number | undefined;
  readonly open: boolean;
  /** Stops following, and closes the stream. */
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

  // Before each new try, where the engine is is read again (`relocate`): one that restarted listens elsewhere.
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
    // At once the first time the engine closes it restarting; otherwise, and after, each try waits longer.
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
    // A connection that never opens is as lost as one gone silent.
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
          // Opened again, and the engine didn't say it replays from where this one was: what was missed is unknown.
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
