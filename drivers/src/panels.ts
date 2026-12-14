import type { PanelRow, PanelSection } from './protocol.js';

const longest = 500;
export const panelWords = (value: string) => (value.length > longest ? `${value.slice(0, longest - 1)}…` : value);

export function boundPanel(sections: PanelSection[], clean: (text: string) => string = (text) => text): PanelSection[] {
  const words = (value: string) => panelWords(clean(value));
  return sections.slice(0, 20).map((section) => ({
    ...(section.title ? { title: words(section.title) } : {}),
    rows: section.rows
      .filter((row) => row.label)
      .slice(0, 200)
      .map(
        (row): PanelRow => ({
          label: words(row.label),
          ...(row.value ? { value: words(row.value) } : {}),
          ...(row.note ? { note: words(row.note) } : {}),
          ...(typeof row.meter === 'number' && Number.isFinite(row.meter)
            ? { meter: Math.min(1, Math.max(0, row.meter)) }
            : {}),
          ...(row.tone ? { tone: row.tone } : {}),
        }),
      ),
  }));
}
