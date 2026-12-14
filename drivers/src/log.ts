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

export class ConversationLog {
  private readonly events: string;
  private readonly state: string;
  private handle: number;
  private count = 0;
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

  append(entry: ConversationEntry, time?: string): ConversationEvent {
    const event = { n: this.count + 1, at: time ?? new Date().toISOString(), ...entry } as ConversationEvent;
    let line = Buffer.from(`${JSON.stringify(event)}\n`);
    let at = fstatSync(this.handle).size;
    if (at !== this.size) {
      try {
        if (at > this.size) {
          ftruncateSync(this.handle, this.size);
          at = this.size;
        }
      } catch {}
      if (at !== this.size) line = Buffer.concat([Buffer.from('\n'), line]);
    }
    try {
      for (let written = 0; written < line.length; )
        written += writeSync(this.handle, line, written, line.length - written, at + written);
      fsyncSync(this.handle);
    } catch (error) {
      try {
        ftruncateSync(this.handle, at);
      } catch {}
      throw error;
    }
    const start = line[0] === 0x0a ? at + 1 : at;
    this.numbers.push(event.n);
    this.offsets.push(start);
    this.size = at + line.length;
    this.count = event.n;
    return event;
  }

  since(n: number, limit = 2000): ConversationEvent[] {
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

function parsed(line: string): ConversationEvent | null {
  try {
    const event = JSON.parse(line) as ConversationEvent;
    return event && typeof event === 'object' && Number.isInteger(event.n) ? event : null;
  } catch {
    return null;
  }
}
