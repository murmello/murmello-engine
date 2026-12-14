export type ToolKind =
  | 'read'
  | 'edit'
  | 'delete'
  | 'move'
  | 'search'
  | 'execute'
  | 'think'
  | 'fetch'
  | 'switch_mode'
  | 'other';
export type ToolContent =
  | { type: 'diff'; path: string; oldText: string | null; newText: string }
  | { type: 'content'; content: { type: 'text'; text: string } };

export function toolKind(name: string): ToolKind {
  if (name === 'Bash' || name === 'BashOutput' || name === 'KillShell' || name === 'PowerShell') return 'execute';
  if (name === 'Read' || name === 'NotebookRead') return 'read';
  if (name === 'Edit' || name === 'MultiEdit' || name === 'Write' || name === 'NotebookEdit') return 'edit';
  if (name === 'Glob' || name === 'Grep' || name === 'LS' || name === 'ToolSearch') return 'search';
  if (name === 'WebFetch' || name === 'WebSearch') return 'fetch';
  if (name === 'TodoWrite' || name === 'Task' || name === 'Agent') return 'think';
  if (name === 'ExitPlanMode' || name === 'EnterPlanMode') return 'switch_mode';
  return 'other';
}

const text = (value: unknown) => (typeof value === 'string' ? value : '');

export function toolTitle(name: string, input: Record<string, unknown>): string {
  const path = text(input.file_path) || text(input.notebook_path) || text(input.path);
  switch (name) {
    case 'Bash':
      return text(input.description) || text(input.command) || 'Run a command';
    case 'Read':
      return path ? `Read ${path}` : 'Read a file';
    case 'Edit':
    case 'MultiEdit':
      return path ? `Edit ${path}` : 'Edit a file';
    case 'Write':
      return path ? `Write ${path}` : 'Write a file';
    case 'Glob':
      return `Find ${text(input.pattern)}`.trim();
    case 'Grep':
      return `Search for ${text(input.pattern)}`.trim();
    case 'WebFetch':
      return text(input.url) ? `Fetch ${text(input.url)}` : 'Fetch a page';
    case 'WebSearch':
      return text(input.query) ? `Search the web for ${text(input.query)}` : 'Search the web';
    case 'TodoWrite':
      return 'Update the plan';
    case 'Task':
    case 'Agent':
      return text(input.description) || 'Run a sub-agent';
    default: {
      const mcp = /^mcp__(.+?)__(.+)$/.exec(name);
      return mcp ? `${mcp[1]}: ${mcp[2]}` : name;
    }
  }
}

export const startsSubagent = (name: string) => name === 'Task' || name === 'Agent';

export function toolContent(
  name: string,
  input: Record<string, unknown>,
): { content: ToolContent[]; locations: { path: string }[] } {
  const path = text(input.file_path) || text(input.notebook_path);
  const locations = path ? [{ path }] : [];
  if (name === 'Edit' && path)
    return {
      content: [{ type: 'diff', path, oldText: text(input.old_string), newText: text(input.new_string) }],
      locations,
    };
  if (name === 'Write' && path)
    return { content: [{ type: 'diff', path, oldText: null, newText: text(input.content) }], locations };
  return { content: [], locations };
}

const fileTools = new Set(['Read', 'Edit', 'MultiEdit', 'Write', 'NotebookRead', 'NotebookEdit']);

export function inputPaths(name: string, input: Record<string, unknown>): string[] {
  if (!fileTools.has(name)) return [];
  const path = text(input.file_path) || text(input.notebook_path);
  return path ? [path] : [];
}

export function resultPaths(name: string, raw: unknown): unknown[] {
  if ((name !== 'Glob' && name !== 'Grep') || !raw || typeof raw !== 'object') return [];
  const filenames = (raw as { filenames?: unknown }).filenames;
  return Array.isArray(filenames) ? filenames : [];
}

export function exitCodeOf(name: string, output: string, failed: boolean): number | undefined {
  if (name !== 'Bash' || !failed) return undefined;
  const code = /^Exit code (-?\d{1,10})$/.exec(output.split('\n', 1)[0] ?? '')?.[1];
  const value = code === undefined ? Number.NaN : Number(code);
  return Number.isSafeInteger(value) && Math.abs(value) <= 2 ** 31 ? value : undefined;
}

export function publishedBy(name: string, output: string): string[] | undefined {
  if (name !== 'Artifact') return undefined;
  const address = /\bat (https:\/\/claude\.ai\/artifact\/[A-Za-z0-9_-]+)/.exec(output.split('\n', 1)[0] ?? '')?.[1];
  return address ? [address] : undefined;
}

export function resultText(content: unknown): string {
  if (typeof content === 'string') return content;
  if (Array.isArray(content)) {
    return content
      .map((block) =>
        block && typeof block === 'object' && (block as { type?: unknown }).type === 'text'
          ? text((block as { text?: unknown }).text)
          : '',
      )
      .join('\n');
  }
  return '';
}
