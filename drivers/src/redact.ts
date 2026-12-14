import type { Approval, ConversationEntry } from './protocol.js';

const shortest = 8;

const tokenShapes: [RegExp, string][] = [
  [
    /("(?:access_?token|refresh_?token|id_?token|accessToken|refreshToken|idToken|api_?key|apiKey|client_?secret|clientSecret|password|secret|token|[A-Z][A-Z0-9_]*(?:TOKEN|KEY|SECRET|PASSWORD))"\s*:\s*")[^"]+(")/g,
    '$1‹token›$2',
  ],
  [/\b([A-Z][A-Z0-9_]*(?:TOKEN|KEY|SECRET|PASSWORD))=(?:"[^"]*"|'[^']*'|\S+)/g, '$1=‹token›'],
  [/\b(Bearer|Basic|token)\s+[A-Za-z0-9._~+/=-]{16,}/gi, '$1 ‹token›'],
  [/\bsk-[A-Za-z0-9_-]{16,}/g, '‹token›'],
  [/\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})/g, '‹token›'],
  [/\bxox[abposr]-[A-Za-z0-9-]{10,}/g, '‹token›'],
  [/\b(?:AKIA|ASIA)[0-9A-Z]{16}\b/g, '‹token›'],
  [/\bAIza[0-9A-Za-z_-]{35}/g, '‹token›'],
  [/\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]*/g, '‹token›'],
  [/\bmdt_[0-9a-f]{12}_[A-Za-z0-9_-]{20,}/g, '‹token›'],
];

export function tokenLike(text: string): string {
  let out = text;
  for (const [shape, by] of tokenShapes) out = out.replace(shape, by);
  return out;
}

export class KeyRedactor {
  private pairs: [string, string][] = [];
  private added: [string, string][] = [];
  constructor(private readonly given: Readonly<Record<string, string>>) {
    this.refresh();
  }

  private refresh() {
    const byValue = new Map<string, string>();
    for (const [name, value] of [...Object.entries(this.given), ...this.added])
      if (value.length >= shortest && !byValue.has(value)) byValue.set(value, name);
    this.pairs = [...byValue].sort(([a], [b]) => b.length - a.length);
  }

  add(values: Readonly<Record<string, string>>) {
    this.added.push(...Object.entries(values));
    this.refresh();
  }

  text(text: string): string {
    let out = text;
    for (const [value, name] of this.pairs) if (out.includes(value)) out = out.split(value).join(`‹${name}›`);
    return out;
  }

  safeCut(text: string, at: number): number {
    const longest = this.pairs.reduce((most, [value]) => Math.max(most, value.length), 0);
    let cut = Math.max(0, Math.min(at, text.length - Math.max(longest - 1, 0)));
    for (let moved = true; moved && cut > 0; ) {
      moved = false;
      for (const [value] of this.pairs) {
        for (
          let index = text.indexOf(value, Math.max(0, cut - value.length + 1));
          index >= 0 && index < cut;
          index = text.indexOf(value, index + 1)
        ) {
          if (index + value.length > cut) {
            cut = index;
            moved = true;
          }
        }
      }
    }
    const run = /[A-Za-z0-9._~+/=-]*$/.exec(text.slice(0, cut))![0].length;
    return cut - run;
  }

  private optional(text: string | undefined) {
    return text === undefined ? undefined : this.text(text);
  }

  private json(value: unknown): unknown {
    if (typeof value === 'string') return this.text(value);
    if (Array.isArray(value)) return value.map((each) => this.json(each));
    if (value && typeof value === 'object')
      return Object.fromEntries(Object.entries(value).map(([key, each]) => [this.text(key), this.json(each)]));
    return value;
  }

  approval(approval: Approval): Approval {
    const detail = this.optional(approval.detail);
    return {
      ...approval,
      title: this.text(approval.title),
      ...(detail !== undefined ? { detail } : {}),
      options: approval.options.map((option) => ({ ...option, label: this.text(option.label) })),
      ...(approval.questions
        ? {
            questions: approval.questions.map((question) => ({
              ...question,
              text: this.text(question.text),
              ...(question.header !== undefined ? { header: this.text(question.header) } : {}),
              choices: question.choices.map((choice) => ({
                label: this.text(choice.label),
                ...(choice.description !== undefined ? { description: this.text(choice.description) } : {}),
              })),
            })),
          }
        : {}),
    };
  }

  entry(entry: ConversationEntry): ConversationEntry {
    switch (entry.kind) {
      case 'user':
      case 'message':
      case 'thought':
      case 'notice':
        return { ...entry, text: this.text(entry.text) };
      case 'tool':
        return {
          ...entry,
          title: this.text(entry.title),
          summary: this.text(entry.summary),
          ...(entry.detail !== undefined ? { detail: this.text(entry.detail) } : {}),
          ...(entry.name !== undefined ? { name: this.text(entry.name) } : {}),
          ...(entry.command !== undefined ? { command: this.text(entry.command) } : {}),
          ...(entry.paths !== undefined ? { paths: entry.paths.map((path) => this.text(path)) } : {}),
          ...(entry.input !== undefined ? { input: this.json(entry.input) as Record<string, unknown> } : {}),
        };
      case 'tool.update': {
        const changed: Partial<typeof entry> = {};
        if (entry.title !== undefined) changed.title = this.text(entry.title);
        if (entry.summary !== undefined) changed.summary = this.text(entry.summary);
        if (entry.detail !== undefined) changed.detail = this.text(entry.detail);
        if (entry.paths !== undefined) changed.paths = entry.paths.map((path) => this.text(path));
        return { ...entry, ...changed };
      }
      case 'approval':
        return { ...entry, approval: this.approval(entry.approval) };
      case 'plan':
        return { ...entry, entries: entry.entries.map((item) => ({ ...item, text: this.text(item.text) })) };
      case 'subagent':
        return {
          ...entry,
          task: this.text(entry.task),
          ...(entry.step !== undefined ? { step: this.text(entry.step) } : {}),
          ...(entry.result !== undefined ? { result: this.text(entry.result) } : {}),
        };
      default:
        return entry;
    }
  }
}
