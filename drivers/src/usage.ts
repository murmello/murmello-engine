import type { TurnUsage } from './protocol.js';

/**
 * How full an agent's context is, and what a turn spent, for the app and the log. Each runtime says it its own way; here it becomes one shape. The runtime
 * is the person's own program, so what it says is untrusted: bounded counts, nothing else.
 */

export type ContextUsage = {
  used: number;
  size: number;
  /** What fills it, once asked: its instructions, tools, notes, messages, and the room left. */
  parts?: { name: string; tokens: number; kind: 'used' | 'free' | 'buffer' }[];
  files?: { path: string; tokens: number }[];
  skills?: { name: string; tokens: number }[];
  servers?: { name: string; tokens: number }[];
};

const maximumTokens = 1e9;
const finite = (value: unknown): value is number => typeof value === 'number' && Number.isFinite(value);

/** Tokens in the context and its window, or null when either isn't a sane count. */
export function contextUsage(used: unknown, size: unknown): ContextUsage | null {
  if (!finite(used) || !finite(size) || used < 0 || size <= 0 || used > maximumTokens || size > maximumTokens)
    return null;
  return { used: Math.round(used), size: Math.round(size) };
}

const count = (value: unknown): number | null =>
  finite(value) && value >= 0 && value <= maximumTokens ? Math.round(value) : null;
const words = (value: unknown, most: number): string | null =>
  typeof value === 'string' && value.length > 0 ? value.slice(0, most) : null;
/** Up to `most` rows a runtime said, each with a name (`key`) and a count of tokens, the ones with none left out. */
function rows(said: unknown, key: string, most: number, longest = 200): { name: string; tokens: number }[] {
  if (!Array.isArray(said)) return [];
  const kept: { name: string; tokens: number }[] = [];
  for (const row of said.slice(0, most)) {
    const record = (row ?? {}) as Record<string, unknown>;
    const name = words(record[key], longest);
    const tokens = count(record.tokens);
    if (name && tokens) kept.push({ name, tokens });
  }
  return kept;
}

/** What fills a context, as a runtime said it: its parts in the window (the room left and the reserve too), the notes it
 *  read, its skills, and its MCP servers' tools summed by server; null when its counts aren't sane. */
export function contextParts(said: {
  used: unknown;
  size: unknown;
  parts: unknown;
  files: unknown;
  skills: unknown;
  tools: unknown;
}): ContextUsage | null {
  const usage = contextUsage(said.used, said.size);
  if (!usage) return null;
  const parts: NonNullable<ContextUsage['parts']> = [];
  for (const row of Array.isArray(said.parts) ? said.parts.slice(0, 50) : []) {
    const record = (row ?? {}) as Record<string, unknown>;
    const kind = record.kind;
    const name = words(record.name, 200);
    const tokens = count(record.tokens);
    if (name && tokens && (kind === 'used' || kind === 'free' || kind === 'buffer')) parts.push({ name, tokens, kind });
  }
  const servers = new Map<string, number>();
  for (const tool of rows(said.tools, 'serverName', 2000))
    servers.set(tool.name, (servers.get(tool.name) ?? 0) + tool.tokens);
  const files = rows(said.files, 'path', 200, 4096).map((file) => ({ path: file.name, tokens: file.tokens }));
  const skills = rows(said.skills, 'name', 500);
  return {
    ...usage,
    parts,
    ...(files.length ? { files } : {}),
    ...(skills.length ? { skills } : {}),
    ...(servers.size ? { servers: [...servers].slice(0, 200).map(([name, tokens]) => ({ name, tokens })) } : {}),
  };
}

/** At most this many dollars, and this many milliseconds (about eleven days), in one turn. */
const maximumCost = 1e6;
const maximumDuration = 1e9;
const bounded = (value: unknown, most: number): number | undefined =>
  finite(value) && value >= 0 && value <= most ? value : undefined;
const toMillionths = (value: number) => Math.round(value * 1e6) / 1e6;

/**
 * What one turn spent, from what its runtime said, or null when its token counts aren't sane. Any other value that isn't
 * a sane count is left out.
 */
export function turnUsage(said: {
  inputTokens: unknown;
  outputTokens: unknown;
  cacheReadTokens?: unknown;
  cacheWriteTokens?: unknown;
  costUsd?: unknown;
  durationMs?: unknown;
  model?: unknown;
}): TurnUsage | null {
  const input = bounded(said.inputTokens, maximumTokens),
    output = bounded(said.outputTokens, maximumTokens);
  if (input === undefined || output === undefined) return null;
  const read = bounded(said.cacheReadTokens, maximumTokens),
    write = bounded(said.cacheWriteTokens, maximumTokens),
    cost = bounded(said.costUsd, maximumCost),
    duration = bounded(said.durationMs, maximumDuration);
  const model = typeof said.model === 'string' && /^[\x21-\x7e]{1,200}$/.test(said.model) ? said.model : undefined;
  return {
    inputTokens: Math.round(input),
    outputTokens: Math.round(output),
    ...(read !== undefined ? { cacheReadTokens: Math.round(read) } : {}),
    ...(write !== undefined ? { cacheWriteTokens: Math.round(write) } : {}),
    ...(cost !== undefined ? { costUsd: toMillionths(cost) } : {}),
    ...(duration !== undefined ? { durationMs: Math.round(duration) } : {}),
    ...(model ? { model } : {}),
  };
}

/**
 * Two parts of one turn as one (a turn that took up a message handed to it mid-turn is answered in two parts): the counts
 * added, the latest model. A count only one part has is left out, as the sum would say less than was spent.
 */
export function addUsage(before: TurnUsage | null, after: TurnUsage | null): TurnUsage | null {
  if (!before || !after) return before ?? after;
  const sum = (a: number | undefined, b: number | undefined) =>
    a !== undefined && b !== undefined ? a + b : undefined;
  const read = sum(before.cacheReadTokens, after.cacheReadTokens),
    write = sum(before.cacheWriteTokens, after.cacheWriteTokens),
    cost = sum(before.costUsd, after.costUsd),
    duration = sum(before.durationMs, after.durationMs),
    model = after.model ?? before.model;
  return {
    inputTokens: before.inputTokens + after.inputTokens,
    outputTokens: before.outputTokens + after.outputTokens,
    ...(read !== undefined ? { cacheReadTokens: read } : {}),
    ...(write !== undefined ? { cacheWriteTokens: write } : {}),
    ...(cost !== undefined ? { costUsd: toMillionths(cost) } : {}),
    ...(duration !== undefined ? { durationMs: duration } : {}),
    ...(model ? { model } : {}),
  };
}
