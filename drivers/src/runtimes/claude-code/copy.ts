import { existsSync, readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { pathToFileURL } from 'node:url';
import * as built from '@anthropic-ai/claude-agent-sdk';

/**
 * A copy of Claude Code that Murmello holds: Anthropic's Agent SDK and, in the package beside it, the Claude Code
 * program built for this computer. The two are released together under one number, so a copy is taken whole: the
 * library that speaks to the program is always the one made for it. The person's own `claude`, where they have one,
 * is left alone; a copy is signed in as they are, since Claude Code keeps that in their home folder.
 */
export type Copy = {
  /** Claude Code's version (`2.1.336`), which the engine lists as installed. */
  version: string;
  /** The Agent SDK's own version (`0.3.336`): the package's, by which a release is fetched. */
  sdk: string;
  /** The program, a full path. */
  program: string;
  /** The SDK's entry file, a full path: what `load` imports for a copy that isn't the one the drivers were built with. */
  library: string;
};

export const sdkPackage = '@anthropic-ai/claude-agent-sdk';

/** The packages that may hold this computer's program, in the order the SDK itself looks for them. */
function programPackages(): string[] {
  const { platform, arch } = process;
  if (platform !== 'linux') return [`${sdkPackage}-${platform}-${arch}`];
  return [`${sdkPackage}-linux-${arch}`, `${sdkPackage}-linux-${arch}-musl`];
}

/** The copy whose SDK entry file is `library`; none when its program for this computer isn't beside it. */
export function copyAt(library: string): Copy | null {
  try {
    const folder = dirname(library);
    const said = JSON.parse(readFileSync(join(folder, 'package.json'), 'utf8')) as {
      version?: unknown;
      claudeCodeVersion?: unknown;
    };
    if (typeof said.version !== 'string' || typeof said.claudeCodeVersion !== 'string') return null;
    const name = process.platform === 'win32' ? 'claude.exe' : 'claude';
    // The program's package is installed beside the SDK's, under the same scope.
    const program = programPackages()
      .map((each) => join(folder, '..', '..', each, name))
      .find((path) => existsSync(path));
    return program ? { version: said.claudeCodeVersion, sdk: said.version, program, library } : null;
  } catch {
    return null;
  }
}

/** The copy the drivers were built with, found from where this program is; none when its packages aren't there. */
export function builtIn(): Copy | null {
  try {
    return copyAt(createRequire(import.meta.url).resolve(sdkPackage));
  } catch {
    return null;
  }
}

/** A folder of packages (`npm install --prefix`) as a copy. */
export function copyIn(folder: string): Copy | null {
  return copyAt(join(folder, 'node_modules', sdkPackage, 'sdk.mjs'));
}

/** The SDK to speak to a copy's program with: the one the drivers were built with, or the copy's own (`library`). */
export async function load(library?: string): Promise<typeof built> {
  if (!library || library === builtIn()?.library) return built;
  return (await import(pathToFileURL(library).href)) as typeof built;
}
