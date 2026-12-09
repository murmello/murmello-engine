import { parseArgs } from 'node:util';
import packageJson from '../package.json' with { type: 'json' };
import { type Answer, type Command, commands } from './commands.ts';
import { Failure, failure, usage } from './engine.ts';

/**
 * `murmello`: the engine from the command line. With `--json` a command prints one JSON document on stdout and nothing
 * else, its failures included (`{ "error": code, "message": … }`). Exit codes: 0 done, 1 the engine refused or what was
 * asked didn't happen, 2 the command was wrong, 3 no engine was found.
 */

function help(name?: string): string {
  if (name) {
    const command = commands[name];
    if (!command) throw usage(`There is no command ${name}`);
    return [`murmello ${command.usage}`, '', command.summary, ...(command.help ? ['', ...command.help] : [])].join(
      '\n',
    );
  }
  const width = Math.max(...Object.keys(commands).map((each) => each.length));
  return [
    'murmello: the Murmello engine on this computer, from the command line',
    '',
    ...Object.entries(commands).map(([each, command]) => `  ${each.padEnd(width)}  ${command.summary}`),
    `  ${'help'.padEnd(width)}  How a command is called: murmello help <command>`,
    `  ${'engine'.padEnd(width)}  The engine itself, where murmello is installed: start, stop, restart, status, update`,
    '',
    'Every command takes --json, and then prints one JSON document. An agent is named by its id, or by a name or id',
    'prefix that matches one agent. MURMELLO_ENGINE_URL with MURMELLO_ENGINE_TOKEN name an engine and token to use in',
    'place of the one engine.json names.',
    '',
    'Exit codes: 0 done, 1 refused or not done, 2 the command was wrong, 3 no engine found.',
  ].join('\n');
}

async function run(argv: string[]): Promise<Answer | null> {
  const [name, ...rest] = argv;
  if (name === undefined) throw usage(help());
  if (name === '--version' || name === '-v')
    return { json: { version: packageJson.version }, text: packageJson.version };
  if (name === 'help' || name === '--help' || name === '-h') {
    const about = rest.find((each) => !each.startsWith('-'));
    return { json: { help: help(about) }, text: help(about) };
  }
  // The engine's own program answers `murmello engine …` before this tool is started; run by itself, this tool has
  // no engine to operate.
  if (name === 'engine')
    throw usage(
      'murmello engine … is answered by the installed murmello, or by the engine’s own program: see engine/README.md',
    );
  const command: Command | undefined = commands[name];
  if (!command) throw usage(`There is no command ${name}; see murmello help`);
  let parsed: ReturnType<typeof parseArgs>;
  try {
    parsed = parseArgs({
      args: rest,
      options: { ...command.options, json: { type: 'boolean' }, help: { type: 'boolean', short: 'h' } },
      allowPositionals: true,
      strict: true,
    });
  } catch (error) {
    throw usage(`${error instanceof Error ? error.message : String(error)}\nmurmello ${command.usage}`);
  }
  if (parsed.values.help) return { json: { help: help(name) }, text: help(name) };
  try {
    return await command.run({ positionals: parsed.positionals, values: parsed.values });
  } catch (error) {
    // A command called wrong says how it is called.
    if (error instanceof Failure && error.code === 'usage') throw usage(`${error.message}\nmurmello ${command.usage}`);
    throw error;
  }
}

const argv = process.argv.slice(2);
// Before the arguments are read: a command that is wrong still answers in JSON when it was asked for.
const asJson = argv.includes('--json');

try {
  const answer = await run(argv);
  if (answer) {
    if (asJson) process.stdout.write(`${JSON.stringify(answer.json, null, 2)}\n`);
    else {
      if (answer.note) process.stderr.write(`${answer.note}\n`);
      if (answer.text) process.stdout.write(`${answer.text}\n`);
    }
    process.exitCode = answer.exit ?? 0;
  }
} catch (error) {
  let failed: Failure;
  try {
    failed = failure(error);
  } catch {
    failed = new Failure(1, 'failed', error instanceof Error ? error.message : String(error));
  }
  if (asJson)
    process.stdout.write(
      `${JSON.stringify({ error: failed.code, message: failed.message, ...failed.details }, null, 2)}\n`,
    );
  else
    process.stderr.write(
      `murmello: ${failed.message}${failed.exit === 1 && !failed.message.includes(failed.code) ? ` (${failed.code})` : ''}\n`,
    );
  process.exitCode = failed.exit;
}
