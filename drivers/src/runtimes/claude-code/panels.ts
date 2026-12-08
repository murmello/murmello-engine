import type { PanelName, PanelRow, PanelSection } from '../../protocol.js';

/**
 * What Claude Code's own dialogs show (`/usage`, `/status`, `/memory` …), as its SDK answers each, in sections of plain
 * lines for the app's panels. Every answer is read as an untrusted shape: what isn't there, or isn't what it should be,
 * is left out. The host bounds the result (`boundPanel`).
 */

type Json = Record<string, unknown>;
const record = (value: unknown): Json =>
  value && typeof value === 'object' && !Array.isArray(value) ? (value as Json) : {};
const list = (value: unknown): Json[] => (Array.isArray(value) ? value.map(record) : []);
const words = (value: unknown): string | undefined =>
  typeof value === 'string' && value.trim() ? value.trim() : undefined;
const count = (value: unknown): number | undefined =>
  typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : undefined;

/** A count of tokens as people read it: 950, 1.2k, 3.4M. */
export function tokens(value: number): string {
  if (value < 1000) return `${Math.round(value)}`;
  if (value < 1e6) return `${(value / 1000).toFixed(value < 10_000 ? 1 : 0).replace(/\.0$/, '')}k`;
  return `${(value / 1e6).toFixed(1).replace(/\.0$/, '')}M`;
}
/** A span of time as people read it: 45s, 3m 12s, 2h 5m. */
function duration(ms: number): string {
  const seconds = Math.round(ms / 1000);
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m ${seconds % 60}s`;
  return `${Math.floor(minutes / 60)}h ${minutes % 60}m`;
}
/** A moment, in this computer's own time: "Dec 8, 7:00 PM". */
function when(value: unknown): string | undefined {
  const at = typeof value === 'string' || typeof value === 'number' ? new Date(value) : null;
  if (!at || Number.isNaN(at.getTime())) return undefined;
  return at.toLocaleString('en-US', { month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit' });
}
const short = (value: string, most = 160) => (value.length > most ? `${value.slice(0, most - 1)}…` : value);
const tone = (fraction: number): PanelRow['tone'] => (fraction >= 0.95 ? 'bad' : fraction >= 0.8 ? 'warn' : undefined);
const row = (label: string, value?: string, more: Partial<PanelRow> = {}): PanelRow => ({
  label,
  ...(value ? { value } : {}),
  ...more,
});
/** Where a setting comes from, as Claude Code names its settings files. */
const sources: Record<string, string> = {
  userSettings: 'User settings',
  projectSettings: 'Project settings',
  localSettings: 'Local settings',
  policySettings: 'Managed settings',
  flagSettings: 'Set at start',
  cliArg: 'Set at start',
  command: 'This session',
  session: 'This session',
  plugin: 'Plugin',
};
const sourceOf = (value: unknown) => {
  const said = words(value);
  return said ? (sources[said] ?? said) : undefined;
};

/** The rate limits Claude Code names, by the window each counts over: the ones it keeps for promotions are left out. */
const windows: Record<string, string> = {
  five_hour: '5-hour limit',
  seven_day: '7-day limit',
  seven_day_opus: '7-day limit (Opus)',
  seven_day_sonnet: '7-day limit (Sonnet)',
};
const groups: Record<string, string> = { session: '5-hour limit', five_hour: '5-hour limit', weekly: '7-day limit' };

function limitRow(label: string, percent: number, resets: unknown): PanelRow {
  const fraction = Math.min(1, Math.max(0, percent / 100));
  const at = when(resets);
  const shade = tone(fraction);
  return row(label, `${Math.round(percent)}%`, {
    meter: fraction,
    ...(at ? { note: `resets ${at}` } : {}),
    ...(shade ? { tone: shade } : {}),
  });
}

function usage(said: Json, billed: boolean): PanelSection[] {
  const session = record(said.session);
  const rows: PanelRow[] = [];
  const cost = count(session.total_cost_usd);
  if (billed && cost !== undefined) rows.push(row('Cost', `$${cost.toFixed(cost < 1 ? 4 : 2)}`));
  const total = count(session.total_duration_ms);
  if (total) rows.push(row('Time', duration(total)));
  const api = count(session.total_api_duration_ms);
  if (api) rows.push(row('Time answering', duration(api)));
  const added = count(session.total_lines_added),
    removed = count(session.total_lines_removed);
  if (added !== undefined || removed !== undefined) rows.push(row('Lines changed', `+${added ?? 0} −${removed ?? 0}`));
  for (const [model, each] of Object.entries(record(session.model_usage))) {
    const used = record(each);
    const input =
      (count(used.inputTokens) ?? 0) +
      (count(used.cacheReadInputTokens) ?? 0) +
      (count(used.cacheCreationInputTokens) ?? 0);
    const output = count(used.outputTokens) ?? 0;
    if (input || output) rows.push(row(model, `${tokens(input)} in · ${tokens(output)} out`));
  }
  const sections: PanelSection[] = [{ title: 'This session', rows }];
  const limits = record(said.rate_limits);
  const limitRows: PanelRow[] = [];
  const listed = list(limits.limits);
  if (listed.length) {
    for (const limit of listed) {
      const percent = count(limit.percent_precise) ?? count(limit.percent);
      if (percent === undefined) continue;
      const kind = words(limit.kind) ?? '';
      const label = groups[words(limit.group) ?? ''] ?? kind.replace(/_/g, ' ');
      const model = words(record(record(limit.scope).model).display_name);
      limitRows.push(limitRow(model ? `${label} (${model})` : label, percent, limit.resets_at));
    }
  } else {
    for (const [key, label] of Object.entries(windows)) {
      const limit = record(limits[key]);
      const percent = count(limit.utilization_precise) ?? count(limit.utilization);
      if (percent !== undefined) limitRows.push(limitRow(label, percent, limit.resets_at));
    }
  }
  if (limitRows.length) sections.push({ title: 'Limits', rows: limitRows });
  const plan = words(said.subscription_type);
  if (plan) sections.push({ title: 'Account', rows: [row('Plan', plan[0]!.toUpperCase() + plan.slice(1))] });
  return sections.filter((section) => section.rows.length);
}

function status(said: Json): PanelSection[] {
  return list(said.sections).map((section) => ({
    ...(words(section.title) ? { title: words(section.title)! } : {}),
    rows: list(section.rows).flatMap((each) => {
      const label = words(each.label);
      return label ? [row(label, words(each.value) ?? (typeof each.value === 'number' ? String(each.value) : ''))] : [];
    }),
  }));
}

function memory(said: Json): PanelSection[] {
  const files = list(said.files).flatMap((file) => {
    const label = words(file.label) ?? words(file.path);
    return label ? [row(label, words(file.path), file.exists === false ? { note: 'missing' } : {})] : [];
  });
  const automatic = record(said.auto_memory);
  const sections: PanelSection[] = [{ title: 'Instructions', rows: files }];
  if (typeof automatic.enabled === 'boolean')
    sections.push({
      title: 'Automatic memory',
      rows: [
        row('Automatic memory', automatic.enabled ? 'On' : 'Off', automatic.enabled ? { tone: 'good' } : {}),
        ...list(said.folders).flatMap((folder) => {
          const path = words(folder.path);
          return path ? [row('Kept in', path)] : [];
        }),
      ],
    });
  return sections.filter((section) => section.rows.length);
}

function hooks(said: Json): PanelSection[] {
  const byEvent = new Map<string, PanelRow[]>();
  for (const hook of list(said.hooks)) {
    const event = words(hook.event);
    const command = words(hook.commandText) ?? words(hook.displayText);
    if (!event) continue;
    const source = words(hook.sourceLabel) ?? sourceOf(hook.source);
    const rows = byEvent.get(event) ?? [];
    rows.push(row(words(hook.matcher) ?? 'every time', command, source ? { note: source } : {}));
    byEvent.set(event, rows);
  }
  if (!byEvent.size) return [{ rows: [row('No hooks are set')] }];
  return [...byEvent].map(([title, rows]) => ({ title, rows }));
}

function skills(said: Json): PanelSection[] {
  const bySource = new Map<string, PanelRow[]>();
  for (const skill of list(said.skills)) {
    const name = words(skill.display_name) ?? words(skill.name);
    if (!name) continue;
    const source = words(skill.source) ?? 'Other';
    const used = count(skill.tokens);
    const description = words(skill.description);
    const off = words(skill.state) && skill.state !== 'on';
    const note = [off ? 'Off' : '', description ? short(description, 140) : ''].filter(Boolean).join(' · ');
    const rows = bySource.get(source) ?? [];
    rows.push(row(name, used !== undefined ? `${tokens(used)} tokens` : undefined, note ? { note } : {}));
    bySource.set(source, rows);
  }
  if (!bySource.size) return [{ rows: [row('No skills are set up')] }];
  return [...bySource].map(([title, rows]) => ({ title: title[0]!.toUpperCase() + title.slice(1), rows }));
}

function permissions(said: Json): PanelSection[] {
  const state = record(said.state);
  const folders = [
    words(state.originalCwd),
    ...(Array.isArray(state.workspaceDirectories)
      ? state.workspaceDirectories.map((each) => words(each) ?? words(record(each).path))
      : []),
  ].filter((each): each is string => each !== undefined);
  const sections: PanelSection[] = [{ title: 'Folders', rows: [...new Set(folders)].map((path) => row(path)) }];
  const rules = list(state.rules);
  for (const [behavior, title] of [
    ['allow', 'Allowed'],
    ['ask', 'Asked first'],
    ['deny', 'Denied'],
  ] as const) {
    const rows = rules.flatMap((rule) => {
      const said = words(rule.rule);
      const source = sourceOf(rule.source);
      return rule.behavior === behavior && said ? [row(said, undefined, source ? { note: source } : {})] : [];
    });
    sections.push({ title, rows: rows.length ? rows : [row('None')] });
  }
  return sections.filter((section) => section.rows.length);
}

function plugins(said: Json): PanelSection[] {
  const rows = list(said.plugins).flatMap((plugin) => {
    const name = words(plugin.name);
    const source = words(plugin.source);
    return name ? [row(name, words(plugin.version), source ? { note: source } : {})] : [];
  });
  return [{ rows: rows.length ? rows : [row('No plugins are installed')] }];
}

/** Each restriction of Claude Code's sandbox, named. */
const restrictions: Record<string, string> = {
  fs_deny_read: 'Can’t read',
  fs_allow_read: 'May read',
  fs_allow_write: 'May write',
  fs_deny_write: 'Can’t write',
  network_allowed_domains: 'May reach',
  network_denied_domains: 'Can’t reach',
  unix_sockets: 'Sockets it may use',
  excluded_commands: 'Run outside it',
};

function sandbox(said: Json): PanelSection[] {
  const on = said.enabled === true;
  const rows = [
    row('Supported', said.supported === false ? 'No' : 'Yes', said.supported === false ? { tone: 'warn' } : {}),
    row('On', on ? 'Yes' : 'No', on ? { tone: 'good' } : {}),
    ...(words(said.mode) ? [row('Mode', words(said.mode))] : []),
  ];
  const limits = { ...record(said.restrictions), excluded_commands: said.excluded_commands };
  const kept = Object.entries(restrictions).flatMap(([key, label]) => {
    const values = Array.isArray(limits[key as keyof typeof limits])
      ? (limits[key as keyof typeof limits] as unknown[]).flatMap((each) => words(each) ?? [])
      : [];
    return values.length ? [row(label, values.join(', '))] : [];
  });
  if (record(said.restrictions).network_managed === true) kept.push(row('Network', 'Managed by policy'));
  if (record(said.restrictions).allow_all_unix_sockets === true) kept.push(row('Sockets', 'Any'));
  return [{ rows }, ...(kept.length ? [{ title: 'What it restricts', rows: kept }] : [])];
}

function outputStyles(said: Json): PanelSection[] {
  const current = words(said.current) ?? 'default';
  const styles = Array.isArray(said.styles) ? said.styles.flatMap((each) => words(each) ?? []) : [];
  return [
    {
      rows: (styles.length ? styles : [current]).map((style) =>
        row(style, undefined, style === current ? { tone: 'good', note: 'In use' } : {}),
      ),
    },
  ];
}

/** A dialog's answer as sections; `billed`: the session's tokens are paid one by one, so its cost is said. */
export function panelSections(name: PanelName, answer: unknown, billed: boolean): PanelSection[] {
  const said = record(answer);
  switch (name) {
    case 'usage':
      return usage(said, billed);
    case 'status':
      return status(said);
    case 'memory':
      return memory(said);
    case 'hooks':
      return hooks(said);
    case 'skills':
      return skills(said);
    case 'permissions':
      return permissions(said);
    case 'plugins':
      return plugins(said);
    case 'sandbox':
      return sandbox(said);
    case 'output-styles':
      return outputStyles(said);
  }
}
