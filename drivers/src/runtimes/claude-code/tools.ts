/**
 * Claude Code's tool calls, as the conversation draws them: their kind, their title as its own terminal says it, what
 * one says before it has run (an edit's diff, the file it touches), and a result's text. Shared by the driver that runs
 * Claude Code through its Agent SDK (claude-driver.ts).
 */

/** How the apps draw a tool call (summary.ts reads it): the kinds every runtime's calls are sorted into. */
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

/** A tool call's title, as Claude Code's own terminal would say it. */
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

/** Whether a tool call starts a subagent of Claude Code's (its Task tool, named Agent in newer releases). */
export const startsSubagent = (name: string) => name === 'Task' || name === 'Agent';

/** What a tool call says before it has run: an edit's diff, a file it touches. */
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

/** The tools whose input names the one file they read or change. */
const fileTools = new Set(['Read', 'Edit', 'MultiEdit', 'Write', 'NotebookRead', 'NotebookEdit']);

/** The files a call names as it is made: a file tool's `file_path` or `notebook_path`. Other tools name none. */
export function inputPaths(name: string, input: Record<string, unknown>): string[] {
  if (!fileTools.has(name)) return [];
  const path = text(input.file_path) || text(input.notebook_path);
  return path ? [path] : [];
}

/** The files a search's structured result found (Glob's, and Grep's files): its `filenames`. */
export function resultPaths(name: string, raw: unknown): unknown[] {
  if ((name !== 'Glob' && name !== 'Grep') || !raw || typeof raw !== 'object') return [];
  const filenames = (raw as { filenames?: unknown }).filenames;
  return Array.isArray(filenames) ? filenames : [];
}

/**
 * A failed Bash call's exit code, from the first line of its result, where Claude Code writes `Exit code <n>`. Its
 * structured result has no code, and a call that didn't fail may have exited with any code it reads as success, so none
 * is said then.
 */
export function exitCodeOf(name: string, output: string, failed: boolean): number | undefined {
  if (name !== 'Bash' || !failed) return undefined;
  const code = /^Exit code (-?\d{1,10})$/.exec(output.split('\n', 1)[0] ?? '')?.[1];
  const value = code === undefined ? Number.NaN : Number(code);
  return Number.isSafeInteger(value) && Math.abs(value) <= 2 ** 31 ? value : undefined;
}

/**
 * The page the Artifact tool published, from the first line of its result, where it names it: "Created a new Artifact
 * at <address> …" or "Published <file> at <address> (Version 2 …)". Its other answers (a quickstart, a page read) name
 * no page there.
 */
export function publishedBy(name: string, output: string): string[] | undefined {
  if (name !== 'Artifact') return undefined;
  const address = /\bat (https:\/\/claude\.ai\/artifact\/[A-Za-z0-9_-]+)/.exec(output.split('\n', 1)[0] ?? '')?.[1];
  return address ? [address] : undefined;
}

/** A tool result's text: Claude's tool_result content, a string or text blocks. */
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
