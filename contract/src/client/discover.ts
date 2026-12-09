import type { EngineAnnounced } from '../command.ts';
import { EngineClient, type EngineOptions } from './engine.ts';
import { number, string } from './json.ts';

/**
 * Finding this computer's engine, as an app on it does: the engine writes where it listens and its token to
 * `engine.json` in its data folder as it starts. That folder is `MURMELLO_ENGINE_DATA` where set, else `data` in the
 * engine's own folder (`MURMELLO_HOME`, else `~/.murmello`), as the engine's `places::data` reads it. Node only: a page
 * in a browser can't read the file, and is given `{ url, token }` by its host.
 */

/** No engine was found: `no_engine_file` when its file isn't there (or can't be read), `engine_not_answering` when
 *  nothing answers at the address it names (an engine that stopped leaves its file behind). */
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

/** What `engine.json` says of where the engine is reached, and where the file is. */
type Discovered = Pick<EngineAnnounced, 'url' | 'token'> & Partial<Pick<EngineAnnounced, 'pid'>> & { file: string };

export type DiscoverOptions = Omit<EngineOptions, 'url' | 'token' | 'locate'> & {
  /** The engine's data folder, in place of the one this computer's engine uses. */
  folder?: string;
};

/** The engine's data folder on this computer. */
export async function engineFolder(): Promise<string> {
  const { homedir } = await import('node:os');
  const { join } = await import('node:path');
  return process.env.MURMELLO_ENGINE_DATA || join(process.env.MURMELLO_HOME || join(homedir(), '.murmello'), 'data');
}

/** What `engine.json` says. */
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

/**
 * Reads `engine.json`, and asks the engine there what it is: a client of it, which reads the file again whenever the
 * engine is lost (`locate`), as one that restarted writes a new address and token there. `make` builds the client,
 * for a package that adds to this one's.
 */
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
