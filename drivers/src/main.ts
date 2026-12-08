import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { z } from 'zod';
import type { SessionSetup } from './driver.js';
import { ConversationHost } from './host.js';
import { sanitizeModels } from './models.js';
import type { Runtime } from './runtime.js';
import { runtimeOf, runtimes } from './runtimes/index.js';

/**
 * `murmello-driver host <config.json>`: one agent's conversation host, started by the engine as its own process, so an
 * engine restart or update never stops a turn. It runs the agent's coding agent (the person's own, as installed by
 * them, or the copy the drivers hold; signed in as the person either way) through its runtime's driver, and serves the
 * conversation on the socket the configuration names.
 *
 * `murmello-driver runtimes`: every runtime the drivers speak to, as the engine learns them (`runtimes`).
 *
 * `murmello-driver check <runtime> [program [library]]`: whether a copy of the runtime's program still works with its
 * driver; the copy the drivers were built with when none is named. `murmello-driver update <runtime> <folder> <have>
 * [skip]`: a newer release than `have`, taken into `folder` only if it passes that check.
 *
 * `murmello-driver <child>`: a process a runtime's launch starts (`Runtime.children`), such as Claude Code's SDK child.
 */
const config = z
  .object({
    agent: z.object({ id: z.string().regex(/^agt-[0-9a-f]{12}$/), name: z.string().min(1).max(80) }),
    runtime: z.string().refine((type) => runtimeOf(type) !== undefined, 'a runtime the drivers speak to'),
    /** Its program (the person's own, or the copy the drivers hold), a full path, and its version. */
    program: z.string().startsWith('/'),
    version: z.string(),
    /** For a held copy that isn't the one the drivers were built with: what speaks to its program, a full path. */
    library: z.string().startsWith('/').optional(),
    /** Where the agent works: its folder, or its worktree. */
    cwd: z.string().startsWith('/'),
    /** Where its conversation is kept. */
    directory: z.string().startsWith('/'),
    socket: z.string().startsWith('/'),
    /** The person's environment, as their login shell has it. */
    environment: z.record(z.string(), z.string()),
    /**
     * Where the engine writes its address (`engine.json`, read at each call) and a token that reads this agent and sends
     * as it, for the shells the coding agent may read and the agents it may message (`shells.ts`, `peers.ts`).
     */
    engine: z.object({ file: z.string().startsWith('/'), token: z.string().regex(/^mur_[0-9a-f]{64}$/) }),
    /** The runtime's permission modes and the one it starts in, as the engine lists them: the one list of them. */
    modes: z.array(z.object({ id: z.string(), name: z.string(), description: z.string() })).min(1),
    /** What the installed program offered when the engine asked it (`models`), before any session. */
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
    /** The agent was made sandboxed: its runtime confines it, and one that can't isn't started. */
    sandbox: z.literal(true).optional(),
    /** The agent is the Workspace agent: its runtime gives it the tools that reach the other agents. */
    workspace: z.literal(true).optional(),
    start: z.object({ mode: z.string().optional(), model: z.string().optional(), effort: z.string().optional() }),
  })
  .strict();
type Config = z.infer<typeof config>;

/**
 * The first start's choices among what a session offers: its model, its effort and its mode, each only when the session
 * offers it. One it doesn't offer is said in the conversation, and the runtime's own is used.
 */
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
    // The engine's folder is where it says how to reach it (`engine.json`) and where each agent's access is kept.
    ...(given.sandbox ? { sandbox: { hidden: [dirname(given.engine.file)] } } : {}),
    ...(given.library ? { library: given.library } : {}),
    ...(given.workspace ? { workspace: true as const } : {}),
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
/**
 * `murmello-driver models <runtime> <program> [library]`: what that program offers, as JSON on one line; none when it
 * can't say.
 */
async function models(runtimeType: string, program: string, library?: string) {
  const runtime = runtimeOf(runtimeType);
  const offered = await runtime?.listModels?.(program, library).catch((error: unknown) => {
    process.stderr.write(`could not list the models: ${error instanceof Error ? error.message : String(error)}\n`);
    return [];
  });
  process.stdout.write(`${JSON.stringify({ models: sanitizeModels({ models: offered ?? [] })?.models ?? [] })}\n`);
  process.exit(0);
}

/** `murmello-driver runtimes`: what the engine learns of each runtime, as JSON on one line. */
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

/** One line of JSON, and the process ended: 0, or 1 when `failed`. */
function answer(said: unknown, failed = false): never {
  process.stdout.write(`${JSON.stringify(said)}\n`);
  process.exit(failed ? 1 : 0);
}

/** `murmello-driver check <runtime> [program [library]]`: `{ ok, turn }` or `{ ok: false, reason }`. */
async function checkCopy(runtimeType: string, program?: string, library?: string) {
  const runtime = runtimeOf(runtimeType);
  const copy = program ? { program, ...(library ? { library } : {}) } : runtime?.copy?.();
  if (!runtime?.check || !copy) answer({ ok: false, reason: 'There is no copy of it to check' }, true);
  const checked = await runtime.check(copy, fileURLToPath(import.meta.url));
  answer(checked, !checked.ok);
}

/** `murmello-driver update <runtime> <folder> <have> [skip]`: what became of it (`Updated`), or `{ error }`. */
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
