import { execFile } from 'node:child_process';
import { existsSync } from 'node:fs';
import { rm } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { promisify } from 'node:util';
import type { Updated } from '../../runtime.js';
import { check } from './check.js';
import { copyIn, sdkPackage } from './copy.js';

const run = promisify(execFile);

const parts = (version: string) => version.split('.').map((part) => Number.parseInt(part, 10) || 0);
function newer(version: string, than: string) {
  const [a, b] = [parts(version), parts(than)];
  for (let at = 0; at < Math.max(a.length, b.length); at += 1)
    if ((a[at] ?? 0) !== (b[at] ?? 0)) return (a[at] ?? 0) > (b[at] ?? 0);
  return false;
}

function npm() {
  const beside = join(dirname(process.execPath), process.platform === 'win32' ? 'npm.cmd' : 'npm');
  return existsSync(beside) ? beside : 'npm';
}

export async function update(
  given: { folder: string; have: string; skip?: string; drivers: string },
  drives: string[],
): Promise<Updated> {
  const asked = await run(npm(), ['view', `${sdkPackage}@latest`, 'version', 'claudeCodeVersion', '--json'], {
    timeout: 60_000,
  });
  const said = JSON.parse(asked.stdout) as unknown;
  const latest = ((Array.isArray(said) ? said[0] : said) ?? {}) as { version?: unknown; claudeCodeVersion?: unknown };
  if (typeof latest.version !== 'string' || typeof latest.claudeCodeVersion !== 'string')
    throw new Error('the registry didn’t say the latest release');
  const version = latest.claudeCodeVersion;
  if (!newer(version, given.have)) return { outcome: 'current' };
  if (version === given.skip) return { outcome: 'skipped', version };
  if (!drives.some((first) => parts(first)[0] === parts(version)[0]))
    return { outcome: 'held', version, reason: 'It is a new major release, which needs a newer Murmello' };

  const target = join(given.folder, version);
  await rm(target, { recursive: true, force: true });
  try {
    await run(
      npm(),
      [
        'install',
        '--prefix',
        target,
        '--no-audit',
        '--no-fund',
        '--ignore-scripts',
        '--loglevel=error',
        `${sdkPackage}@${latest.version}`,
      ],
      { timeout: 20 * 60_000, maxBuffer: 16 << 20 },
    );
  } catch (error) {
    await rm(target, { recursive: true, force: true });
    throw new Error(
      `the release couldn’t be fetched: ${error instanceof Error ? error.message.split('\n')[0] : String(error)}`,
    );
  }
  const copy = copyIn(target);
  if (!copy || copy.version !== version) {
    await rm(target, { recursive: true, force: true });
    return { outcome: 'held', version, reason: 'The release has no program for this computer' };
  }
  const checked = await check(copy, given.drivers);
  if (!checked.ok) {
    await rm(target, { recursive: true, force: true });
    return { outcome: 'held', version, reason: checked.reason };
  }
  return { outcome: 'updated', copy: { version: copy.version, program: copy.program, library: copy.library } };
}
