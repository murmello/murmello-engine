#!/usr/bin/env node
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../..', import.meta.url));
const out = path.resolve(process.argv[2] ?? path.join(root, 'engine', 'release', 'dist'));
const run = (program, args, cwd, env = process.env) => execFileSync(program, args, { cwd, env, stdio: 'inherit' });

const version = /^version = "(.+)"$/m.exec(readFileSync(path.join(root, 'engine', 'Cargo.toml'), 'utf8'))?.[1];
if (!version) throw new Error('engine/Cargo.toml names no version');
const [generation, revision] = JSON.parse(readFileSync(path.join(root, 'contract', 'openapi.json'), 'utf8'))
  .info.version.split('.')
  .map(Number);
const target = `${process.platform}-${process.arch}`;

run(process.env.CARGO ?? 'cargo', ['build', '--release'], path.join(root, 'engine'));
run('npm', ['run', 'build', '-w', 'drivers'], root);
run('npm', ['run', 'build', '-w', 'cli'], root);

const staged = mkdtempSync(path.join(tmpdir(), 'murmello-release-'));
try {
  for (const folder of ['drivers', 'cli']) mkdirSync(path.join(staged, folder));
  for (const [from, to] of [
    ['engine/target/release/murmello-engine', 'murmello-engine'],
    ['drivers/dist/main.mjs', 'drivers/main.mjs'],
    ['cli/dist/murmello.mjs', 'cli/murmello.mjs'],
    ['LICENSE', 'LICENSE'],
    ['NOTICE', 'NOTICE'],
  ])
    copyFileSync(path.join(root, from), path.join(staged, to));

  mkdirSync(out, { recursive: true });
  const file = `murmello-engine-${version}-${target}.tar.gz`;
  run('tar', ['-czf', path.join(out, file), '-C', staged, '.'], root, { ...process.env, COPYFILE_DISABLE: '1' });
  const sha256 = createHash('sha256')
    .update(readFileSync(path.join(out, file)))
    .digest('hex');

  const list = path.join(out, 'release.json');
  let targets = {};
  try {
    const before = JSON.parse(readFileSync(list, 'utf8'));
    if (before.version === version) targets = before.targets ?? {};
  } catch {}
  const release = { version, contract: { generation, revision }, targets: { ...targets, [target]: { file, sha256 } } };
  writeFileSync(list, `${JSON.stringify(release, null, 2)}\n`);
  copyFileSync(path.join(root, 'engine', 'release', 'install.sh'), path.join(out, 'install.sh'));
  console.log(`Release ${version} for ${target} is in ${out}`);
} finally {
  rmSync(staged, { recursive: true, force: true });
}
