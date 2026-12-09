#!/usr/bin/env node
// Builds a release of the engine from this repository, for this kind of computer:
//
//   node engine/release/package.mjs [<folder>]
//
// The folder (engine/release/dist when none is named) ends up holding a whole release: release.json, the archive for
// this kind of computer (the engine's program, the drivers and the command line), and install.sh, which installs it.
// That folder is what install.sh and `murmello engine update --from` take, as it is or served at an address.
//
// A release.json already there for the same version keeps its other targets, so builds made on several kinds of
// computer into one folder add up to one release. CARGO names the cargo to build with, when it isn't on PATH.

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
// The contract the engine is built with, as its document says it: `<generation>.<revision>`.
const [generation, revision] = JSON.parse(readFileSync(path.join(root, 'contract', 'openapi.json'), 'utf8'))
  .info.version.split('.')
  .map(Number);
const target = `${process.platform}-${process.arch}`;

run(process.env.CARGO ?? 'cargo', ['build', '--release'], path.join(root, 'engine'));
run('npm', ['run', 'build', '-w', 'drivers'], root);
run('npm', ['run', 'build', '-w', 'cli'], root);

// A release as it is laid out once installed: the engine finds the drivers and the command line beside itself.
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
  // Without the extra files macOS's tar would add for each file's attributes.
  run('tar', ['-czf', path.join(out, file), '-C', staged, '.'], root, { ...process.env, COPYFILE_DISABLE: '1' });
  const sha256 = createHash('sha256')
    .update(readFileSync(path.join(out, file)))
    .digest('hex');

  const list = path.join(out, 'release.json');
  let targets = {};
  try {
    const before = JSON.parse(readFileSync(list, 'utf8'));
    if (before.version === version) targets = before.targets ?? {};
  } catch {
    // No release there yet.
  }
  const release = { version, contract: { generation, revision }, targets: { ...targets, [target]: { file, sha256 } } };
  writeFileSync(list, `${JSON.stringify(release, null, 2)}\n`);
  copyFileSync(path.join(root, 'engine', 'release', 'install.sh'), path.join(out, 'install.sh'));
  console.log(`Release ${version} for ${target} is in ${out}`);
} finally {
  rmSync(staged, { recursive: true, force: true });
}
