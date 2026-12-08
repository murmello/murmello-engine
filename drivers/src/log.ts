import {
  chmodSync,
  closeSync,
  existsSync,
  fstatSync,
  fsyncSync,
  ftruncateSync,
  mkdirSync,
  openSync,
  readFileSync,
  readSync,
  renameSync,
  writeSync,
} from 'node:fs';
import { join } from 'node:path';
import type { ConversationEntry, ConversationEvent } from './protocol.js';

/**
 * A conversation's event log and state, in the agent's folder:
 * `events.jsonl`, one numbered event per line, appended and synced; and
 * `state.json`, replaced whole. A line cut short by a crash is dropped when
 * the log is opened again, and numbering continues after the last whole one.
 * A damaged line (one that isn't an event) is skipped wherever it is, so one
 * bad line never makes the conversation unreadable.
 */
export class ConversationLog {
  private readonly events: string;
  private readonly state: string;
  private handle: number;
  private count = 0;
  /** Each event's number and where its line starts, in order: a read starts where it's asked to. */
  private readonly numbers: number[] = [];
  private readonly offsets: number[] = [];
  private size = 0;

  constructor(readonly directory: string) {
    mkdirSync(directory, { recursive: true, mode: 0o700 });
    chmodSync(directory, 0o700);
    this.events = join(directory, 'events.jsonl');
    this.state = join(directory, 'state.json');
    this.handle = openSync(this.events, 'a+', 0o600);
    chmodSync(this.events, 0o600);
    this.repair();
  }

  /**
   * Drops a partial last line and counts the whole ones. Offsets are counted in the file's own
   * bytes: a damaged line need not be valid UTF-8, and decoding it would move every later offset.
   */
  private repair() {
    const bytes = readFileSync(this.events);
    if (!bytes.length) return;
    const whole = bytes.lastIndexOf(0x0a) + 1;
    if (whole !== bytes.length) {
      ftruncateSync(this.handle, whole);
      fsyncSync(this.handle);
    }
    for (let offset = 0; offset < whole; ) {
      const end = bytes.indexOf(0x0a, offset);
      const event = end > offset ? parsed(bytes.toString('utf8', offset, end)) : null;
      if (event && event.n > this.count) {
        this.numbers.push(event.n);
        this.offsets.push(offset);
        this.count = event.n;
      }
      offset = end + 1;
    }
    this.size = whole;
  }

  get last(): number {
    return this.count;
  }

  /** Logs an entry as the next event, timed now, or at `time` (an event copied from another log keeps its time). */
  append(entry: ConversationEntry, time?: string): ConversationEvent {
    const event = { n: this.count + 1, at: time ?? new Date().toISOString(), ...entry } as ConversationEvent;
    let line = Buffer.from(`${JSON.stringify(event)}\n`);
    let at = fstatSync(this.handle).size;
    if (at !== this.size) {
      // What an earlier failed write left behind (its take-back failed too): taken back now, or,
      // when that fails again, ended with a newline of its own, so this line is never glued onto
      // it and a restart still reads this event, whose number clients already have.
      try {
        if (at > this.size) {
          ftruncateSync(this.handle, this.size);
          at = this.size;
        }
      } catch {
        /* ended below */
      }
      if (at !== this.size) line = Buffer.concat([Buffer.from('\n'), line]);
    }
    try {
      // Whole or not at all: a short write (a full disk) is taken back, so the next line never lands on half of this one.
      for (let written = 0; written < line.length; )
        written += writeSync(this.handle, line, written, line.length - written, at + written);
      fsyncSync(this.handle);
    } catch (error) {
      try {
        ftruncateSync(this.handle, at);
      } catch {
        /* what's left is a damaged line, skipped when read and ended by the next append */
      }
      throw error;
    }
    const start = line[0] === 0x0a ? at + 1 : at;
    this.numbers.push(event.n);
    this.offsets.push(start);
    this.size = at + line.length;
    this.count = event.n;
    return event;
  }

  /** The events numbered after `n`, oldest first, at most `limit`. */
  since(n: number, limit = 2000): ConversationEvent[] {
    // The first event numbered after n.
    let low = 0,
      high = this.numbers.length;
    while (low < high) {
      const middle = (low + high) >> 1;
      if (this.numbers[middle]! > n) high = middle;
      else low = middle + 1;
    }
    if (low >= this.numbers.length) return [];
    const start = this.offsets[low]!;
    const end = low + limit < this.offsets.length ? this.offsets[low + limit]! : this.size;
    const buffer = Buffer.alloc(end - start);
    readSync(this.handle, buffer, 0, buffer.length, start);
    const out: ConversationEvent[] = [];
    for (const line of buffer.toString('utf8').split('\n')) {
      const event = line ? parsed(line) : null;
      if (event && event.n > n) out.push(event);
    }
    return out;
  }

  readState<T>(): T | null {
    if (!existsSync(this.state)) return null;
    try {
      return JSON.parse(readFileSync(this.state, 'utf8')) as T;
    } catch {
      return null;
    }
  }

  /** Written to a temporary file, synced, then renamed over the old one. */
  writeState(state: unknown) {
    const temporary = `${this.state}.tmp`;
    const handle = openSync(temporary, 'w', 0o600);
    try {
      writeSync(handle, JSON.stringify(state));
      fsyncSync(handle);
    } finally {
      closeSync(handle);
    }
    chmodSync(temporary, 0o600);
    renameSync(temporary, this.state);
  }

  close() {
    closeSync(this.handle);
  }
}

/** An event's line, or null for one that isn't. */
function parsed(line: string): ConversationEvent | null {
  try {
    const event = JSON.parse(line) as ConversationEvent;
    return event && typeof event === 'object' && Number.isInteger(event.n) ? event : null;
  } catch {
    return null;
  }
}
