/** Reading what the engine sent, which is JSON of any shape until read: a field that isn't what it should be is absent. */

export type Json = Record<string, unknown>;

export const record = (value: unknown): Json | undefined =>
  value && typeof value === 'object' && !Array.isArray(value) ? (value as Json) : undefined;

export const object = (value: unknown, key: string): Json | undefined => record(record(value)?.[key]);

export const objects = (value: unknown, key: string): Json[] => {
  const list = record(value)?.[key];
  return Array.isArray(list)
    ? list.flatMap((each): Json[] => {
        const found = record(each);
        return found ? [found] : [];
      })
    : [];
};

export const string = (value: unknown, key: string): string | undefined => {
  const found = record(value)?.[key];
  return typeof found === 'string' ? found : undefined;
};

export const number = (value: unknown, key: string): number | undefined => {
  const found = record(value)?.[key];
  return typeof found === 'number' && Number.isFinite(found) ? found : undefined;
};

export const strings = (value: unknown, key: string): string[] => {
  const list = record(value)?.[key];
  return Array.isArray(list) ? list.filter((each): each is string => typeof each === 'string') : [];
};
