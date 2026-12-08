/**
 * The models a coding agent says it offers, for the app's model picker. A report comes from the agent's own program,
 * so it is untrusted: cut to what a picker can show, never refused whole for one bad entry.
 */
export type RuntimeModel = { id: string; name: string; description?: string; efforts?: string[] };
export type ModelsReport = { models: RuntimeModel[]; current?: string };

const maximumModels = 200;
const maximumText = 200;
/** Looked at before the bound: past this many entries a report is cut without reading the rest. */
const maximumEntries = 1000;
// C0, DEL and C1: none belongs in a name, and an escape would reach the person's terminal or the app's text as is.
// biome-ignore lint/suspicious/noControlCharactersInRegex: these are the characters taken out.
const control = /[\u0000-\u001f\u007f-\u009f]/g;
const text = (value: unknown) =>
  typeof value === 'string' ? value.replace(control, '').trim().slice(0, maximumText).trim() : '';

/**
 * A report as stored: at most 200 models, each id, name and description without control characters, trimmed and cut to
 * 200 characters; an entry without an id dropped, as is a second with the same id; the name its id when it has none;
 * `current` only when it is one of the ids. Null when nothing is left: an empty report never replaces a list.
 */
export function sanitizeModels(input: unknown, maximum = maximumModels): ModelsReport | null {
  const given = (input as { models?: unknown; current?: unknown } | null)?.models;
  if (!Array.isArray(given)) return null;
  const current = text((input as { current?: unknown }).current);
  const read = (entry: unknown): RuntimeModel | null => {
    if (typeof entry !== 'object' || entry === null) return null;
    const {
      id: rawId,
      name: rawName,
      description: rawDescription,
      efforts: rawEfforts,
    } = entry as Record<string, unknown>;
    const id = text(rawId);
    if (!id) return null;
    const description = text(rawDescription);
    const efforts = Array.isArray(rawEfforts)
      ? rawEfforts.filter((each): each is string => typeof each === 'string' && /^[A-Za-z0-9._-]{1,40}$/.test(each))
      : [];
    return {
      id,
      name: text(rawName) || id,
      ...(description ? { description } : {}),
      ...(efforts.length ? { efforts } : {}),
    };
  };
  const models: RuntimeModel[] = [];
  const seen = new Set<string>();
  for (const entry of given.slice(0, maximumEntries)) {
    if (models.length >= maximum) break;
    const model = read(entry);
    if (!model || seen.has(model.id)) continue;
    seen.add(model.id);
    models.push(model);
  }
  if (!models.length) return null;
  // The one it runs is kept whatever its place, in the last one shown: a runtime that lists more than the cap (one with
  // OpenRouter, some 380) would otherwise lose it, and say no model at all.
  if (current && !seen.has(current)) {
    const running = given
      .slice(0, maximumEntries)
      .map(read)
      .find((model) => model?.id === current);
    if (running) {
      if (models.length >= maximum) seen.delete(models.pop()!.id);
      models.push(running);
      seen.add(running.id);
    }
  }
  return { models, ...(current && seen.has(current) ? { current } : {}) };
}
