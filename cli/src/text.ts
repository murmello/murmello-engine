import { homedir } from 'node:os';
import { styleText } from 'node:util';
import type { Agent, ConversationEvent, InboxItem } from '@murmello/contract/client';

type Style = Parameters<typeof styleText>[0];

export const paint = (style: Style, text: string) => styleText(style, text, { stream: process.stdout });

export function table(header: string[], rows: string[][]): string {
  const widths = header.map((title, column) =>
    Math.max(title.length, ...rows.map((row) => (row[column] ?? '').length)),
  );
  const line = (cells: string[]) =>
    cells
      .map((cell, column) => (column === cells.length - 1 ? cell : cell.padEnd(widths[column] ?? 0)))
      .join('  ')
      .trimEnd();
  return [paint('dim', line(header)), ...rows.map(line)].join('\n');
}

export function pairs(rows: [string, string][]): string {
  const width = Math.max(0, ...rows.map(([name]) => name.length));
  return rows.map(([name, value]) => `${paint('dim', name.padEnd(width))}  ${value}`).join('\n');
}

export function ago(at: string): string {
  const seconds = Math.max(0, Math.floor((Date.now() - new Date(at).getTime()) / 1000));
  if (Number.isNaN(seconds)) return at;
  if (seconds < 60) return `${seconds}s`;
  if (seconds < 3600) return `${Math.floor(seconds / 60)}m`;
  if (seconds < 86_400) return `${Math.floor(seconds / 3600)}h`;
  return `${Math.floor(seconds / 86_400)}d`;
}

export function tilde(path: string): string {
  const home = homedir();
  return path === home || path.startsWith(`${home}/`) ? `~${path.slice(home.length)}` : path;
}

export function doing(agent: Agent): string {
  if (agent.waiting) return `waits for the person: ${agent.waiting.what}`;
  const [shell] = agent.waitingTerminals;
  if (shell) return `waits for the person: ${shell.session}`;
  if (agent.activity) return agent.activity.step;
  if ((agent.state === 'failed' || agent.state === 'ended') && agent.reason) return agent.reason;
  return '';
}

export function waitsFor(item: InboxItem): string {
  if (item.approval) return item.approval.title;
  if (item.terminal) return item.terminal.status.msg ?? item.terminal.status.title ?? item.terminal.session;
  return '';
}

const clock = (at: string) => {
  const time = new Date(at);
  return Number.isNaN(time.getTime()) ? '     ' : time.toTimeString().slice(0, 5);
};

const toolMark = { pending: '·', running: '…', done: '✓', failed: '✗' } as const;

const firstLine = (text: string) => {
  const [line = '', ...rest] = text.trim().split('\n');
  return rest.length ? `${line} …` : line;
};

export function conversationText(events: ConversationEvent[], options: { styled?: boolean } = {}): string {
  const style = (how: Style, text: string) => (options.styled === false ? text : paint(how, text));
  const tools = new Map<string, { status: keyof typeof toolMark; title: string; summary: string }>();
  const answers = new Map<string, { option: string; by: string }>();
  for (const event of events) {
    if (event.kind === 'tool')
      tools.set(event.id, { status: event.status, title: event.title, summary: event.summary });
    if (event.kind === 'tool.update') {
      const tool = tools.get(event.id);
      if (tool) Object.assign(tool, { status: event.status ?? tool.status, title: event.title ?? tool.title });
    }
    if (event.kind === 'answered') answers.set(event.id, { option: event.option, by: event.by });
  }
  const lines: string[] = [];
  const say = (at: string, who: string, text: string) => {
    const [first = '', ...rest] = text.replace(/\s+$/, '').split('\n');
    lines.push(`${style('dim', clock(at))} ${who} ${first}`);
    for (const more of rest) lines.push(`${' '.repeat(16)}${more}`);
  };
  const who = (word: string, how: Style) => style(how, word.padEnd(9));
  for (const event of events) {
    switch (event.kind) {
      case 'user':
        say(event.at, who(event.from ? event.from.name : 'you', 'cyan'), event.text);
        break;
      case 'message':
        say(event.at, who('agent', 'green'), event.text);
        break;
      case 'tool': {
        const tool = tools.get(event.id) ?? event;
        const summary = tool.summary && tool.summary !== tool.title ? style('dim', ` ${firstLine(tool.summary)}`) : '';
        say(event.at, who('tool', 'dim'), `${toolMark[tool.status]} ${firstLine(tool.title)}${summary}`);
        break;
      }
      case 'approval': {
        const answer = answers.get(event.approval.id);
        const label = answer
          ? (event.approval.options.find((option) => option.id === answer.option)?.label ?? answer.option)
          : undefined;
        const state = answer ? `answered ${label} by ${answer.by}` : 'waits for the person';
        const kind = event.approval.questions ? 'question' : 'approval';
        say(event.at, who(kind, 'yellow'), `? ${firstLine(event.approval.title)} ${style('dim', `(${state})`)}`);
        break;
      }
      case 'notice':
        say(event.at, who('notice', 'magenta'), `! ${event.text} ${style('dim', `(${event.code})`)}`);
        break;
      case 'subagent':
        say(event.at, who('subagent', 'dim'), `${firstLine(event.task)} ${style('dim', `(${event.state})`)}`);
        break;
      case 'cleared':
        say(event.at, who('cleared', 'dim'), '— what came before was cleared');
        break;
      case 'turn':
        if (event.state === 'ended' && event.reason && event.reason !== 'end_turn')
          say(event.at, who('turn', 'dim'), `ended: ${event.reason}`);
        break;
      default:
        break;
    }
  }
  return lines.join('\n');
}
