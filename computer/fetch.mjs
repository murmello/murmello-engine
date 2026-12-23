import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const { repository, tag, commit, folders } = JSON.parse(readFileSync(path.join(here, 'source.json'), 'utf8'));
const into = path.join(here, 'upstream');
const git = (...args) => execFileSync('git', ['-C', into, ...args], { encoding: 'utf8' }).trim();

if (!existsSync(into)) {
  mkdirSync(into);
  git('init', '--quiet');
  git('remote', 'add', 'origin', repository);
  git('sparse-checkout', 'set', '--no-cone', ...folders);
}
if (existsSync(path.join(into, '.git'))) {
  git('fetch', '--quiet', '--depth', '1', '--filter=blob:none', 'origin', `refs/tags/${tag}`);
  git('-c', 'advice.detachedHead=false', 'checkout', '--quiet', 'FETCH_HEAD');
}
const got = git('rev-parse', 'HEAD');
if (got !== commit) throw new Error(`${tag} is ${got}, not ${commit}`);
process.stdout.write(`${tag} at ${commit}\n`);
