import type { Approval, ConversationEntry } from './protocol.js';

/** Shorter values would match ordinary words, and no real key is this short. */
const shortest = 8;

/**
 * Strings shaped like credentials, whatever their value, for logs no person reads in the product (the
 * runtime's error output in the driver's log): a login the runtime refreshed itself is in no list of values. Each
 * is written `‹token›`; a field or variable keeps its name, a bearer its scheme.
 */
const tokenShapes: [RegExp, string][] = [
  // JSON fields that hold a credential: Claude Code's login file, OAuth answers, API keys.
  [
    /("(?:access_?token|refresh_?token|id_?token|accessToken|refreshToken|idToken|api_?key|apiKey|client_?secret|clientSecret|password|secret|token|[A-Z][A-Z0-9_]*(?:TOKEN|KEY|SECRET|PASSWORD))"\s*:\s*")[^"]+(")/g,
    '$1‹token›$2',
  ],
  // A variable that holds one: NAME=value.
  [/\b([A-Z][A-Z0-9_]*(?:TOKEN|KEY|SECRET|PASSWORD))=(?:"[^"]*"|'[^']*'|\S+)/g, '$1=‹token›'],
  [/\b(Bearer|Basic|token)\s+[A-Za-z0-9._~+/=-]{16,}/gi, '$1 ‹token›'],
  // Providers' own shapes: Anthropic, OpenAI and Stripe-like keys, GitHub, Slack, AWS, Google, a JWT, a device token.
  [/\bsk-[A-Za-z0-9_-]{16,}/g, '‹token›'],
  [/\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})/g, '‹token›'],
  [/\bxox[abposr]-[A-Za-z0-9-]{10,}/g, '‹token›'],
  [/\b(?:AKIA|ASIA)[0-9A-Z]{16}\b/g, '‹token›'],
  [/\bAIza[0-9A-Za-z_-]{35}/g, '‹token›'],
  [/\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]*/g, '‹token›'],
  [/\bmdt_[0-9a-f]{12}_[A-Za-z0-9_-]{20,}/g, '‹token›'],
];

/** `text` with every credential-shaped string written `‹token›` (`tokenShapes`). */
export function tokenLike(text: string): string {
  let out = text;
  for (const [shape, by] of tokenShapes) out = out.replace(shape, by);
  return out;
}

/**
 * Keeps secret values out of the conversation log, which a tool's output can carry (`env`, `printenv`, `cat .env`,
 * `gh auth token`): every exact occurrence of a value of at least eight characters is written as `‹NAME›`. The values
 * are the ones the host was given and the secrets the person typed in answer to a question. Never written anywhere.
 */
export class KeyRedactor {
  private pairs: [string, string][] = [];
  /** Values added while running (a secret the person typed); kept after newer ones arrive, as old copies may still be printed. */
  private added: [string, string][] = [];
  constructor(private readonly given: Readonly<Record<string, string>>) {
    this.refresh();
  }

  private refresh() {
    // The given ones first; each value once, the longest first, so one key inside another is never half replaced.
    const byValue = new Map<string, string>();
    for (const [name, value] of [...Object.entries(this.given), ...this.added])
      if (value.length >= shortest && !byValue.has(value)) byValue.set(value, name);
    this.pairs = [...byValue].sort(([a], [b]) => b.length - a.length);
  }

  /** More values to keep out of the log, by name. */
  add(values: Readonly<Record<string, string>>) {
    this.added.push(...Object.entries(values));
    this.refresh();
  }

  text(text: string): string {
    let out = text;
    for (const [value, name] of this.pairs) if (out.includes(value)) out = out.split(value).join(`‹${name}›`);
    return out;
  }

  /**
   * Where `text` (a line not ended yet) may be cut at or before `at` so that no key value, and no run of token
   * characters, is split across the cut: a value cut in two would escape `text`, which only replaces whole
   * ones, and a token cut in two would escape `tokenLike`. The cut leaves the last (longest key − 1) characters for the
   * next piece, where a key still arriving may end, then moves back before any key value or token run it would split.
   * Zero when the whole of `text` is one run (the caller then cuts it whole).
   */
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

  /** A JSON value with every string in it redacted, the keys of its objects included, at any depth. */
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

  /**
   * The entry with its words redacted: the text, titles, summaries and details, and a tool call's name, command, paths
   * and every string of its input.
   */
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
