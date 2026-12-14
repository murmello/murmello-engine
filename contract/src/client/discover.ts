import type { EngineAnnounced } from '../command.ts';
import { EngineClient, type EngineOptions } from './engine.ts';
import { number, string } from './json.ts';

export class DiscoveryError extends Error {
  override readonly name = 'DiscoveryError';
  readonly code: 'no_engine_file' | 'engine_not_answering';
  readonly file: string;
  constructor(code: 'no_engine_file' | 'engine_not_answering', file: string) {
    super(`${code}: ${file}`);
    this.code = code;
    this.file = file;
  }
}

type Discovered = Pick<EngineAnnounced, 'url' | 'token'> & Partial<Pick<EngineAnnounced, 'pid'>> & { file: string };

export type DiscoverOptions = Omit<EngineOptions, 'url' | 'token' | 'locate'> & {
  folder?: string;
};

export async function engineFolder(): Promise<string> {
  const { homedir } = await import('node:os');
  const { join } = await import('node:path');
  return process.env.MURMELLO_ENGINE_DATA || join(process.env.MURMELLO_HOME || join(homedir(), '.murmello'), 'data');
}

async function read(file: string): Promise<Discovered> {
  const { readFile } = await import('node:fs/promises');
  let said: unknown;
  try {
    said = JSON.parse(await readFile(file, 'utf8'));
  } catch {
    throw new DiscoveryError('no_engine_file', file);
  }
  const url = string(said, 'url'),
    token = string(said, 'token'),
    pid = number(said, 'pid');
  if (!url || !token) throw new DiscoveryError('no_engine_file', file);
  return { url, token, file, ...(pid === undefined ? {} : { pid }) };
}

export async function discover<Client extends EngineClient = EngineClient>(
  options: DiscoverOptions = {},
  make: (options: EngineOptions) => Client = (found) => new EngineClient(found) as Client,
): Promise<Client> {
  const { join } = await import('node:path');
  const { folder, ...rest } = options;
  const file = join(folder ?? (await engineFolder()), 'engine.json');
  const found = await read(file);
  const client = make({ ...rest, url: found.url, token: found.token, locate: () => read(file) });
  try {
    await client.describe();
  } catch {
    throw new DiscoveryError('engine_not_answering', file);
  }
  return client;
}
