import { createHash } from 'node:crypto';
import { basename, isAbsolute } from 'node:path';
import { widgetBytes } from './widgets.js';

type ToolCall = {
  kind?: string;
  title?: string;
  content?: unknown[];
  locations?: { path: string }[];
  rawInput?: unknown;
  rawOutput?: unknown;
};
type Diff = { type: 'diff'; path: string; oldText?: string | null; newText: string };

const lines = (text: string | null | undefined) => (text ? text.split('\n') : []);
/** Lines added and removed, counted as what each side has that the other doesn't. */
function changed(diff: Diff): { added: number; removed: number } {
  const before = lines(diff.oldText),
    after = lines(diff.newText);
  const pool = new Map<string, number>();
  for (const line of before) pool.set(line, (pool.get(line) ?? 0) + 1);
  let common = 0;
  for (const line of after) {
    const left = pool.get(line) ?? 0;
    if (left > 0) {
      common++;
      pool.set(line, left - 1);
    }
  }
  return { added: after.length - common, removed: before.length - common };
}
export function commandOf(raw: unknown): string | undefined {
  if (!raw || typeof raw !== 'object') return undefined;
  const command = (raw as { command?: unknown }).command;
  if (typeof command === 'string') return command;
  if (Array.isArray(command) && command.every((part) => typeof part === 'string')) return command.join(' ');
  return undefined;
}

/**
 * What a tool call would do, as a short hash: the whole command for a shell call (its
 * description left out: a runtime words it anew each time), else everything it was given and every diff. Two requests
 * match only when they would do the same thing. A hash, so no command or secret is kept by it.
 */
export function actionMatch(call: ToolCall): string {
  const command = call.kind === 'execute' ? commandOf(call.rawInput) : undefined;
  const action =
    command ??
    JSON.stringify([
      call.rawInput ?? null,
      (call.content ?? []).filter((item) => (item as { type?: unknown })?.type === 'diff'),
    ]);
  return createHash('sha256')
    .update(`${call.kind ?? ''}\n${action}`)
    .digest('hex')
    .slice(0, 32);
}

/** The most a tool's detail holds: it is logged with each change and drawn in the app. */
export const detailLimit = 8_000;
/** Lines beyond which an edit is shown as its old and new text rather than worked out line by line. */
const diffWork = 1_000_000;

/** The agent's own words for what the tool printed: its text content, or its raw output when that is text. */
function outputOf(call: ToolCall): string | undefined {
  const texts = (call.content ?? []).flatMap((item) => {
    const block = item as { type?: unknown; content?: { type?: unknown; text?: unknown } } | null;
    return block?.type === 'content' && block.content?.type === 'text' && typeof block.content.text === 'string'
      ? [block.content.text]
      : [];
  });
  if (texts.length) return texts.join('\n');
  const raw = call.rawOutput;
  if (typeof raw === 'string') return raw || undefined;
  if (raw && typeof raw === 'object') {
    const parts = ['output', 'stdout', 'stderr'].flatMap((key) => {
      const value = (raw as Record<string, unknown>)[key];
      return typeof value === 'string' && value ? [value] : [];
    });
    if (parts.length) return parts.join('\n');
  }
  return undefined;
}

/** A diff as lines kept (two spaces), removed (`- `) and added (`+ `), in order. */
function diffLines(diff: Diff): string[] {
  const before = lines(diff.oldText),
    after = lines(diff.newText);
  let start = 0;
  while (start < before.length && start < after.length && before[start] === after[start]) start++;
  let end = 0;
  while (
    end < before.length - start &&
    end < after.length - start &&
    before[before.length - 1 - end] === after[after.length - 1 - end]
  )
    end++;
  const a = before.slice(start, before.length - end),
    b = after.slice(start, after.length - end);
  const middle: string[] = [];
  if (a.length * b.length > diffWork) {
    middle.push(...a.map((line) => `- ${line}`), ...b.map((line) => `+ ${line}`));
  } else {
    // The longest common subsequence, then walked from the start.
    const table = Array.from({ length: a.length + 1 }, () => new Uint32Array(b.length + 1));
    for (let i = a.length - 1; i >= 0; i--)
      for (let j = b.length - 1; j >= 0; j--)
        table[i]![j] = a[i] === b[j] ? table[i + 1]![j + 1]! + 1 : Math.max(table[i + 1]![j]!, table[i]![j + 1]!);
    let i = 0,
      j = 0;
    while (i < a.length || j < b.length) {
      if (i < a.length && j < b.length && a[i] === b[j]) {
        middle.push(`  ${a[i]}`);
        i++;
        j++;
      }
      // A removal before the addition that replaces it, as diffs read.
      else if (i < a.length && (j === b.length || table[i + 1]![j]! >= table[i]![j + 1]!)) {
        middle.push(`- ${a[i]}`);
        i++;
      } else {
        middle.push(`+ ${b[j]}`);
        j++;
      }
    }
  }
  return [
    ...before.slice(0, start).map((line) => `  ${line}`),
    ...middle,
    ...before.slice(before.length - end).map((line) => `  ${line}`),
  ];
}

const highSurrogate = (code: number) => code >= 0xd800 && code <= 0xdbff;
const lowSurrogate = (code: number) => code >= 0xdc00 && code <= 0xdfff;

/**
 * Cut to the limit: an output keeps its end (where results are), anything else its start. Whole
 * lines are kept while they fit; the line at the boundary keeps as much of itself as fits, from
 * the same side when a line's worth of room is left, so one long line (one-line JSON, a `\r`
 * progress bar, a long command) is cut, not dropped. A cut never splits a character's surrogate pair.
 */
export function capped(text: string, keep: 'start' | 'end', limit = detailLimit): string {
  if (text.length <= limit) return text;
  const all = text.split('\n');
  const kept: string[] = [];
  // Room for the note.
  let size = 40;
  let part: string | null = null;
  for (const line of keep === 'end' ? [...all].reverse() : all) {
    if (size + line.length + 1 > limit) {
      // A sliver of a line says nothing: only a line's worth or more is kept.
      const room = limit - size - 1;
      if (room >= 80) {
        if (keep === 'end') {
          let from = line.length - room;
          if (lowSurrogate(line.charCodeAt(from))) from++;
          part = line.slice(from);
        } else {
          let to = room;
          if (highSurrogate(line.charCodeAt(to - 1))) to--;
          part = line.slice(0, to);
        }
      }
      break;
    }
    kept.push(line);
    size += line.length + 1;
  }
  const hidden = all.length - kept.length;
  const note =
    part === null
      ? `… ${hidden} ${hidden === 1 ? 'line' : 'lines'} not shown`
      : `… ${text.length - kept.reduce((sum, line) => sum + line.length + 1, 0) - part.length} characters not shown`;
  if (part !== null) kept.push(part);
  return keep === 'end' ? [note, ...kept.reverse()].join('\n') : [...kept, note].join('\n');
}

/** The command, then what it printed, within the limit: the command first, the output's end kept. */
function commandAndOutput(command: string | undefined, output: string | undefined): string | undefined {
  if (!output) return command ? capped(command, 'start') : undefined;
  if (!command) return capped(output, 'end');
  const head = capped(command, 'start', detailLimit / 4);
  return `${head}\n\n${capped(output, 'end', detailLimit - head.length - 2)}`;
}

/**
 * A tool call in plain words: "Edited 3 files +48 −12", "Read 41
 * files", or the agent's own title. The detail holds the command
 * and its output, the diff, or the paths, cut to `detailLimit`.
 */
export function toolSummary(call: ToolCall): { summary: string; detail?: string } {
  const title = call.title?.trim() || 'Used a tool';
  const diffs = (call.content ?? []).filter(
    (item): item is Diff =>
      !!item &&
      typeof item === 'object' &&
      (item as { type?: unknown }).type === 'diff' &&
      typeof (item as { path?: unknown }).path === 'string',
  );
  if (call.kind === 'edit' && diffs.length) {
    const totals = diffs
      .map(changed)
      .reduce((sum, item) => ({ added: sum.added + item.added, removed: sum.removed + item.removed }), {
        added: 0,
        removed: 0,
      });
    const what = diffs.length === 1 ? `Edited ${basename(diffs[0]!.path)}` : `Edited ${diffs.length} files`;
    return {
      summary: `${what} +${totals.added} −${totals.removed}`,
      detail: capped(diffs.map((diff) => [diff.path, ...diffLines(diff)].join('\n')).join('\n\n'), 'start'),
    };
  }
  if (call.kind === 'read') {
    return (call.locations?.length ?? 0) > 1
      ? {
          summary: `Read ${call.locations!.length} files`,
          detail: capped(call.locations!.map((location) => location.path).join('\n'), 'start'),
        }
      : { summary: title };
  }
  const detail = commandAndOutput(call.kind === 'execute' ? commandOf(call.rawInput) : undefined, outputOf(call));
  return detail ? { summary: title, detail } : { summary: title };
}

/** The most a tool entry's structured fields hold: each event is one synced line. */
export const toolLimits = { name: 200, paths: 50, path: 4096, command: 4000, inputBytes: 16 * 1024 } as const;

/** `text` cut to `limit` characters from its start, never splitting a character's surrogate pair. */
function cut(text: string, limit: number): string {
  if (text.length <= limit) return text;
  return text.slice(0, highSurrogate(text.charCodeAt(limit - 1)) ? limit - 1 : limit);
}

/** Absolute paths only, each once and of a sane length, at most `toolLimits.paths`; undefined when none is left. */
export function toolPaths(paths: readonly unknown[]): string[] | undefined {
  const kept = [
    ...new Set(
      paths.filter(
        (path): path is string =>
          typeof path === 'string' && path.length <= toolLimits.path && path.length > 0 && isAbsolute(path),
      ),
    ),
  ].slice(0, toolLimits.paths);
  return kept.length ? kept : undefined;
}

/**
 * A tool call's structure for its `tool` entry, bounded: the runtime's name for it, the files it names, an `execute`
 * call's command, and its input while its JSON fits (`inputTruncated` when it doesn't). What a runtime doesn't say is
 * left out.
 */
export function toolFields(said: {
  name?: string | undefined;
  paths?: readonly unknown[] | undefined;
  command?: string | undefined;
  input?: Record<string, unknown> | undefined;
}): { name?: string; paths?: string[]; command?: string; input?: Record<string, unknown>; inputTruncated?: true } {
  const paths = said.paths ? toolPaths(said.paths) : undefined;
  let input: Record<string, unknown> | undefined,
    truncated = false;
  if (said.input) {
    try {
      const json = JSON.stringify(said.input);
      // A widget's drawing is its input, kept whole up to its own limit, so the app can draw it.
      const most = said.name?.endsWith('__show_widget') ? widgetBytes + 1024 : toolLimits.inputBytes;
      if (Buffer.byteLength(json, 'utf8') <= most) input = JSON.parse(json) as Record<string, unknown>;
      else truncated = true;
    } catch {
      truncated = true;
    }
  }
  return {
    ...(said.name ? { name: cut(said.name, toolLimits.name) } : {}),
    ...(paths ? { paths } : {}),
    ...(said.command ? { command: cut(said.command, toolLimits.command) } : {}),
    ...(input ? { input } : {}),
    ...(truncated ? { inputTruncated: true as const } : {}),
  };
}
