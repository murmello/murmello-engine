import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { z } from 'zod';
import type { SessionSetup } from './driver.js';
import { ConversationHost } from './host.js';
import { sanitizeModels } from './models.js';
import type { Runtime } from './runtime.js';
import { runtimeOf, runtimes } from './runtimes/index.js';

const config = z
  .object({
    agent: z.object({ id: z.string().regex(/^agt-[0-9a-f]{12}$/), name: z.string().min(1).max(80) }),
    runtime: z.string().refine((type) => runtimeOf(type) !== undefined, 'a runtime the drivers speak to'),
    program: z.string().startsWith('/'),
    version: z.string(),
    library: z.string().startsWith('/').optional(),
    cwd: z.string().startsWith('/'),
    directory: z.string().startsWith('/'),
    socket: z.string().startsWith('/'),
    environment: z.record(z.string(), z.string()),
    engine: z.object({ file: z.string().startsWith('/'), token: z.string().regex(/^mur_[0-9a-f]{64}$/) }),
    modes: z.array(z.object({ id: z.string(), name: z.string(), description: z.string() })).min(1),
    models: z
      .array(
        z.object({
          id: z.string(),
          name: z.string(),
          description: z.string().optional(),
          efforts: z.array(z.string()).optional(),
        }),
      )
      .optional(),
    defaultMode: z.string(),
    sandbox: z.literal(true).optional(),
    workspace: z.literal(true).optional(),
    computer: z
      .object({ command: z.string(), args: z.array(z.string()), env: z.record(z.string(), z.string()) })
      .optional(),
    start: z.object({ mode: z.string().optional(), model: z.string().optional(), effort: z.string().optional() }),
  })
  .strict();
type Config = z.infer<typeof config>;

function firstChoices(start: Config['start']): SessionSetup {
  const wanted: Record<string, string | undefined> = {
    model: start.model,
    thought_level: start.effort,
    mode: start.mode,
  };
  return {
    choices(offered) {
      const calls: { configId: string; value: string }[] = [];
      const warnings: string[] = [];
      for (const option of offered) {
        const value = wanted[option.category];
        if (!value || value === option.currentValue) continue;
        if (option.options.some((each) => each.value === value)) calls.push({ configId: option.id, value });
        else
          warnings.push(`${value} isn’t offered here, so the agent uses ${option.currentValue || 'its own default'}.`);
      }
      return { calls, warnings };
    },
  };
}

async function host(path: string) {
  const given = config.parse(JSON.parse(readFileSync(path, 'utf8')));
  const runtime = runtimeOf(given.runtime) as Runtime;
  if (given.sandbox && !runtime.sandbox) throw new Error(`${runtime.name} has no sandbox, and this agent is sandboxed`);
  const { argv, environment, make } = await runtime.launch({
    program: given.program,
    version: given.version,
    socket: given.socket,
    drivers: fileURLToPath(import.meta.url),
    engine: { ...given.engine, agent: given.agent.id },
    ...(given.sandbox ? { sandbox: { hidden: [dirname(given.engine.file)] } } : {}),
    ...(given.library ? { library: given.library } : {}),
    ...(given.workspace ? { workspace: true as const } : {}),
    ...(given.computer ? { computer: given.computer } : {}),
  });
  const asked = given.start.mode;
  const initialMode = asked && given.modes.some((mode) => mode.id === asked) ? asked : given.defaultMode;
  const conversation = new ConversationHost(
    {
      socket: given.socket,
      directory: join(given.directory, 'conversation'),
      runtime,
      modes: given.modes,
      ...(given.models ? { models: given.models } : {}),
      initialMode,
      ...(given.start.model ? { initialModel: given.start.model } : {}),
      ...(given.start.effort ? { initialEffort: given.start.effort } : {}),
      driver: {
        argv,
        environment: { ...given.environment, ...environment },
        cwd: given.cwd,
        agent: { id: given.agent.id, name: given.agent.name, modes: null },
        keys: {},
        setup: firstChoices({ ...given.start, mode: initialMode }),
      },
      runtimeOutput: (line) => process.stderr.write(`runtime: ${line}\n`),
    },
    { makeDriver: make },
  );
  await conversation.start();
  process.stdout.write(`driver: serving ${given.agent.id} on ${given.socket}\n`);
  const stop = async () => {
    await conversation.close();
    process.exit(0);
  };
  process.on('SIGTERM', () => void stop());
  process.on('SIGINT', () => void stop());
}

const [command, argument] = process.argv.slice(2);
const child = runtimes.map((runtime) => runtime.children?.[command ?? '']).find((run) => run !== undefined);
async function models(runtimeType: string, program: string, library?: string) {
  const runtime = runtimeOf(runtimeType);
  const offered = await runtime?.listModels?.(program, library).catch((error: unknown) => {
    process.stderr.write(`could not list the models: ${error instanceof Error ? error.message : String(error)}\n`);
    return [];
  });
  process.stdout.write(`${JSON.stringify({ models: sanitizeModels({ models: offered ?? [] })?.models ?? [] })}\n`);
  process.exit(0);
}

function listRuntimes() {
  const said = runtimes.map((runtime) => {
    const { type, name, program, drives, modes, defaultMode, sandbox } = runtime;
    const own = runtime.copy?.();
    return {
      type,
      name,
      program,
      drives,
      modes,
      defaultMode,
      sandbox: sandbox === true,
      ...(runtime.copy ? { ownCopy: true } : {}),
      ...(own ? { own } : {}),
    };
  });
  process.stdout.write(`${JSON.stringify({ runtimes: said })}\n`);
  process.exit(0);
}

function answer(said: unknown, failed = false): never {
  process.stdout.write(`${JSON.stringify(said)}\n`);
  process.exit(failed ? 1 : 0);
}

async function checkCopy(runtimeType: string, program?: string, library?: string) {
  const runtime = runtimeOf(runtimeType);
  const copy = program ? { program, ...(library ? { library } : {}) } : runtime?.copy?.();
  if (!runtime?.check || !copy) answer({ ok: false, reason: 'There is no copy of it to check' }, true);
  const checked = await runtime.check(copy, fileURLToPath(import.meta.url));
  answer(checked, !checked.ok);
}

async function updateCopy(runtimeType: string, folder: string, have: string, skip?: string) {
  const runtime = runtimeOf(runtimeType);
  if (!runtime?.update) answer({ error: 'It has no releases of its own to take' }, true);
  try {
    answer(await runtime.update({ folder, have, drivers: fileURLToPath(import.meta.url), ...(skip ? { skip } : {}) }));
  } catch (error) {
    answer({ error: error instanceof Error ? error.message : String(error) }, true);
  }
}

if (command === 'host' && argument) await host(argument);
else if (command === 'check' && argument) await checkCopy(argument, process.argv[4], process.argv[5]);
else if (command === 'update' && argument && process.argv[4] && process.argv[5])
  await updateCopy(argument, process.argv[4], process.argv[5], process.argv[6]);
else if (command === 'models' && argument && process.argv[4]) await models(argument, process.argv[4], process.argv[5]);
else if (command === 'runtimes') listRuntimes();
else if (child) await child();
else {
  process.stderr.write(
    'usage: murmello-driver host <config.json> | models <runtime> <program> [library] | runtimes | check <runtime> | update <runtime> <folder> <have> [skip] | <a runtime’s child>\n',
  );
  process.exit(2);
}
