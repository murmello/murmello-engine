import { tmpdir } from 'node:os';
import { load } from './copy.js';
import type { ClaudeSdk } from './wire.js';

/** A prompt that never sends anything: Claude Code starts and says what it offers, and no turn is taken. */
async function* nothing(): AsyncGenerator<never> {
  await new Promise<never>(() => {});
}

/**
 * The models a copy of Claude Code offers, as it says them when it starts (no message is sent, so nothing is spent):
 * signed in as the person signed it in, in a folder of no project.
 */
export async function listModels(program: string, library?: string) {
  const sdk = (await load(library)) as unknown as ClaudeSdk;
  const query = sdk.query({
    prompt: nothing(),
    options: { cwd: tmpdir(), pathToClaudeCodeExecutable: program, settingSources: ['user'] },
  });
  try {
    const ready = await query.initializationResult();
    return (ready.models ?? []).map((model) => ({
      id: model.value,
      name: model.displayName,
      description: model.description,
      ...(model.supportedEffortLevels?.length ? { efforts: model.supportedEffortLevels } : {}),
    }));
  } finally {
    query.close();
  }
}
