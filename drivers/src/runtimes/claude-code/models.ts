import { tmpdir } from 'node:os';
import { load } from './copy.js';
import type { ClaudeSdk } from './wire.js';

async function* nothing(): AsyncGenerator<never> {
  await new Promise<never>(() => {});
}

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
