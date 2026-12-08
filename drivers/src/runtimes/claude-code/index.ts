import type { Runtime } from '../../runtime.js';
import { engineVariables } from '../../shells.js';
import { check } from './check.js';
import { libraryVariable, runChild, sandboxVariable, workspaceVariable } from './child.js';
import { withheldCommands } from './commands.js';
import { builtIn } from './copy.js';
import { ClaudeDriver } from './driver.js';
import { listModels } from './models.js';
import { update } from './update.js';

/** The code Claude Code's Agent SDK refuses with for every sign-in failure: none, a 401, an expired or revoked token. */
const authRequiredCode = -32000;
const authRequired = /^Authentication required\b/i;

/**
 * Claude Code, driven natively through Anthropic's Agent SDK: a child of the drivers' own program (`claude-child`) runs
 * the SDK's `query()` over an unmodified Claude Code, signed in as the person signed it in. The Claude Code it runs is
 * the copy the drivers hold (`copy.ts`), never one the person installed: the release in use is then one this driver
 * was checked against, whatever their own `claude` updates itself to.
 */
export const claudeCode: Runtime = {
  type: 'claude-code',
  name: 'Claude Code',
  program: 'claude',
  drives: ['2.1.325'],
  modes: [
    { id: 'auto', name: 'Auto', description: 'Claude handles permission decisions' },
    { id: 'manual', name: 'Manual', description: 'Always ask before making changes' },
    { id: 'accept-edits', name: 'Accept edits', description: 'Automatically accept all file edits' },
    { id: 'plan', name: 'Plan', description: 'Create a plan before making changes' },
    {
      id: 'bypass',
      name: 'Bypass permissions',
      description: 'Never asks: runs every command and edit, even deleting files or pushing',
    },
  ],
  defaultMode: 'auto',
  efforts: [
    { id: 'low', name: 'Low' },
    { id: 'medium', name: 'Medium' },
    { id: 'high', name: 'High' },
    { id: 'xhigh', name: 'Extra high' },
    { id: 'max', name: 'Max' },
  ],
  sandbox: true,
  models: [
    { id: 'opus', name: 'Opus' },
    { id: 'sonnet', name: 'Sonnet' },
    { id: 'fable', name: 'Fable' },
  ],
  listModels,
  withheldCommands,
  copy() {
    const copy = builtIn();
    return copy ? { version: copy.version, program: copy.program } : null;
  },
  check,
  update: (given) => update(given, claudeCode.drives),
  signedOut(error) {
    if (!error || typeof error !== 'object') return false;
    const { code, message } = error as { code?: unknown; message?: unknown };
    return code === authRequiredCode || (typeof message === 'string' && authRequired.test(message));
  },
  async launch(given) {
    return {
      argv: [process.execPath, given.drivers, 'claude-child'],
      environment: {
        CLAUDE_CODE_EXECUTABLE: given.program,
        ...engineVariables(given.engine),
        ...(given.sandbox ? { [sandboxVariable]: JSON.stringify(given.sandbox.hidden) } : {}),
        ...(given.library ? { [libraryVariable]: given.library } : {}),
        ...(given.workspace ? { [workspaceVariable]: '1' } : {}),
      },
      make: (config, on) => new ClaudeDriver(config, on),
    };
  },
  children: { 'claude-child': runChild },
};
