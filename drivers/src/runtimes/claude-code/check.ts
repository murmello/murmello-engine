import { existsSync } from 'node:fs';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { conversationEntry, turnUsage } from '@murmello/contract';
import type { ConversationEntry } from '../../protocol.js';
import type { Checked } from '../../runtime.js';
import { libraryVariable, plainVariable } from './child.js';
import { load } from './copy.js';
import { ClaudeDriver } from './driver.js';
import type { ClaudeSdk } from './wire.js';

class Failed extends Error {}

function within<T>(ms: number, work: Promise<T>, late: string): Promise<T> {
  let timer: NodeJS.Timeout | undefined;
  const limit = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new Failed(late)), ms);
  });
  return Promise.race([work, limit]).finally(() => clearTimeout(timer));
}

async function* nothing(): AsyncGenerator<never> {
  await new Promise<never>(() => {});
}

async function handshake(copy: { version?: string; program: string; library?: string }): Promise<boolean> {
  const sdk = (await load(copy.library)) as unknown as ClaudeSdk;
  const query = sdk.query({
    prompt: nothing(),
    options: { cwd: tmpdir(), pathToClaudeCodeExecutable: copy.program, settingSources: ['user'] },
  });
  try {
    const ready = (await within(40_000, query.initializationResult(), 'It didn’t say what it offers in time')) as {
      [key: string]: unknown;
    };
    const version = ready.claude_code_version;
    if (copy.version && typeof version === 'string' && version !== copy.version)
      throw new Failed(`It says it is ${version}, and the release fetched is ${copy.version}`);
    const models = ready.models;
    const sound =
      Array.isArray(models) &&
      models.length > 0 &&
      models.every((model) => typeof model?.value === 'string' && typeof model?.displayName === 'string');
    if (!sound) throw new Failed('Its models aren’t said as the driver reads them');
    if (!Array.isArray(ready.commands)) throw new Failed('Its commands aren’t said as the driver reads them');
    for (const call of ['setPermissionMode', 'setModel', 'interrupt', 'close'] as const)
      if (typeof (query as unknown as Record<string, unknown>)[call] !== 'function')
        throw new Failed(`Its library has no ${call}`);
    const account = (ready.account ?? {}) as Record<string, unknown>;
    return ['email', 'tokenSource', 'apiKeySource'].some((key) => typeof account[key] === 'string');
  } finally {
    query.close();
  }
}

const marker = 'murmello-check.txt';
const prompt = `Run the shell command \`touch ${marker}\` with the Bash tool, once, then answer with the single word done.`;

async function turn(copy: { program: string; library?: string }, drivers: string) {
  const folder = await mkdtemp(join(tmpdir(), 'murmello-check-'));
  const entries: ConversationEntry[] = [];
  let asked = 0;
  const environment = Object.fromEntries(
    Object.entries(process.env).filter((entry): entry is [string, string] => typeof entry[1] === 'string'),
  );
  const driver = new ClaudeDriver(
    {
      argv: [process.execPath, drivers, 'claude-child'],
      environment: {
        ...environment,
        CLAUDE_CODE_EXECUTABLE: copy.program,
        [plainVariable]: '1',
        ...(copy.library ? { [libraryVariable]: copy.library } : {}),
      },
      cwd: folder,
      agent: { id: 'agt-000000000000', name: 'check', modes: null },
      keys: {},
      setup: { choices: () => ({ calls: [], warnings: [] }) },
    },
    {
      event: (entry) => entries.push(entry),
      delta() {},
      commands() {},
      approval(_approval, answer) {
        asked += 1;
        answer('allow');
      },
      exited() {},
    },
  );
  try {
    await within(60_000, driver.start(null), 'Its session didn’t open in time');
    await driver.setMode('manual').catch(() => {
      throw new Failed('It refused the mode that always asks');
    });
    const cheapest = (await driver.models?.())?.models.find((model) => /haiku/i.test(`${model.id} ${model.name}`));
    if (cheapest) await driver.setModel({ model: cheapest.id }).catch(() => {});
    const result = await within(120_000, driver.prompt(prompt), 'The turn didn’t end in time');

    for (const entry of entries) {
      const parsed = conversationEntry.safeParse(entry);
      if (!parsed.success) {
        const issue = parsed.error.issues[0];
        throw new Failed(
          `An entry of kind ${String((entry as { kind?: unknown }).kind)} isn’t one the conversation takes: ${issue?.path.join('.')} ${issue?.message}`,
        );
      }
    }
    const call = entries.find(
      (entry) => entry.kind === 'tool' && entry.tool === 'execute' && entry.command?.includes(marker),
    );
    if (call?.kind !== 'tool') throw new Failed('The shell command wasn’t said as one, with its command');
    if (asked === 0) throw new Failed('It ran a command without asking, in the mode that always asks');
    const ended = entries.some(
      (entry) => entry.kind === 'tool.update' && entry.id === call.id && entry.status === 'done',
    );
    if (!ended) throw new Failed('The command’s end wasn’t said');
    if (!existsSync(join(folder, marker))) throw new Failed('The command it was allowed didn’t run');
    if (!entries.some((entry) => entry.kind === 'message' && /done/i.test(entry.text)))
      throw new Failed('Its reply wasn’t said');
    if (result.stopReason !== 'end_turn') throw new Failed(`The turn ended with ${result.stopReason}`);
    if (!turnUsage.safeParse(result.usage).success || !result.usage?.outputTokens)
      throw new Failed('What the turn spent wasn’t said');
  } finally {
    await driver.stop().catch(() => {});
    await rm(folder, { recursive: true, force: true });
  }
}

export async function check(
  copy: { version?: string; program: string; library?: string },
  drivers: string,
): Promise<Checked> {
  try {
    const signedIn = await handshake(copy);
    if (signedIn) await turn(copy, drivers);
    return { ok: true, turn: signedIn };
  } catch (error) {
    return { ok: false, reason: error instanceof Error ? error.message : String(error) };
  }
}
