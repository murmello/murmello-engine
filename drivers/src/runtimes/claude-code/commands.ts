import type { Command } from '../../protocol.js';
import type { SdkCommand } from './wire.js';

const notOffered = (name: string) => `/${name} isn’t offered in Murmello.`;
const extraUsage = 'Extra usage is managed on Claude’s site: claude.ai/settings/usage';
export const withheldCommands: Readonly<Record<string, string>> = {
  color: notOffered('color'),
  focus: notOffered('focus'),
  agents: notOffered('agents'),
  'list-agents': notOffered('list-agents'),
  peers: notOffered('peers'),
  heapdump: notOffered('heapdump'),
  '__remote-workflow': notOffered('__remote-workflow'),
  'workflow-launch-exec': notOffered('workflow-launch-exec'),
  'extra-usage': extraUsage,
  'usage-credits': extraUsage,
};

export function listedCommands(said: unknown): Command[] {
  if (!Array.isArray(said)) return [];
  return (said as SdkCommand[]).flatMap((command) => {
    if (!command || typeof command.name !== 'string' || !command.name) return [];
    const aliases = Array.isArray(command.aliases)
      ? command.aliases.filter((alias): alias is string => typeof alias === 'string' && alias !== '')
      : [];
    if (withheldCommands[command.name] !== undefined || aliases.some((alias) => withheldCommands[alias] !== undefined))
      return [];
    return [
      {
        name: command.name,
        description: typeof command.description === 'string' ? command.description : '',
        ...(command.argumentHint ? { hint: command.argumentHint } : {}),
        ...(typeof command.builtin === 'boolean' ? { builtin: command.builtin } : {}),
        ...(aliases.length ? { aliases: aliases.slice(0, 20) } : {}),
      },
    ];
  });
}
