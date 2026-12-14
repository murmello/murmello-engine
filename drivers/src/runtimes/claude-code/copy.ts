import { existsSync, readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { pathToFileURL } from 'node:url';
import * as built from '@anthropic-ai/claude-agent-sdk';

export type Copy = {
  version: string;
  sdk: string;
  program: string;
  library: string;
};

export const sdkPackage = '@anthropic-ai/claude-agent-sdk';

function programPackages(): string[] {
  const { platform, arch } = process;
  if (platform !== 'linux') return [`${sdkPackage}-${platform}-${arch}`];
  return [`${sdkPackage}-linux-${arch}`, `${sdkPackage}-linux-${arch}-musl`];
}

export function copyAt(library: string): Copy | null {
  try {
    const folder = dirname(library);
    const said = JSON.parse(readFileSync(join(folder, 'package.json'), 'utf8')) as {
      version?: unknown;
      claudeCodeVersion?: unknown;
    };
    if (typeof said.version !== 'string' || typeof said.claudeCodeVersion !== 'string') return null;
    const name = process.platform === 'win32' ? 'claude.exe' : 'claude';
    const program = programPackages()
      .map((each) => join(folder, '..', '..', each, name))
      .find((path) => existsSync(path));
    return program ? { version: said.claudeCodeVersion, sdk: said.version, program, library } : null;
  } catch {
    return null;
  }
}

export function builtIn(): Copy | null {
  try {
    return copyAt(createRequire(import.meta.url).resolve(sdkPackage));
  } catch {
    return null;
  }
}

export function copyIn(folder: string): Copy | null {
  return copyAt(join(folder, 'node_modules', sdkPackage, 'sdk.mjs'));
}

export async function load(library?: string): Promise<typeof built> {
  if (!library || library === builtIn()?.library) return built;
  return (await import(pathToFileURL(library).href)) as typeof built;
}
