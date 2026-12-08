/**
 * Widgets: a drawing the coding agent shows the person inline in the conversation (`show_widget`), an SVG or a piece
 * of HTML that the app draws in a sealed frame beside the agent's words, styled by the app's own colours. A companion
 * tool (`widget_guide`) gives the agent the app's look before it draws. The drawing arrives with the tool call itself
 * (its `input`), so nothing is stored apart from the conversation.
 */

/** The largest drawing a call may carry; the conversation keeps a widget's input up to this. */
export const widgetBytes = 256 * 1024;

export const widgetToolText = {
  show: `Shows the person a visual inline in the conversation: a diagram, a chart, a comparison of options, a mock-up, an icon sheet, a small interactive explainer. Use it when a picture says it better than words. Call widget_guide first, once per conversation, for the app's look and rules. Give an SVG (starting with <svg) or an HTML fragment (no <html>, <head> or <body>); scripts run after it is drawn. The person sees it at once; you don't need to describe it again.`,
  guide: `Gives the rules and the look for show_widget's visuals: colours, type, layout, what a widget may load and do. Read it before your first widget in a conversation.`,
};

/** What `widget_guide` answers: Murmello's look, as an agent needs it to draw something that belongs. */
export const widgetGuide = `# Widgets in Murmello

A widget is drawn inline in the conversation, in a sealed frame as wide as the conversation (about 640px, narrower on
small windows). It should feel like part of the app: quiet, flat, precise.

## Look
- Flat surfaces only: no gradients, no drop shadows, no glow, no blur, no decorative textures.
- Colours come from the app as CSS variables, which follow its light and dark theme. Use them for every colour:
  - text: var(--ink) (primary), var(--t2) (secondary), var(--t3) (muted, captions)
  - surfaces: var(--island) (the conversation's ground), var(--well) (a quiet tile or card), var(--sunk) (a field)
  - lines: var(--line) (hairline), var(--line2) (stronger)
  - meaning: var(--accent) (Murmello's orange: the one thing that matters), var(--ok) (good, done), var(--del)
    (bad, removed), var(--info) (blue, links, informational), var(--add) (added)
  - Never hard-code black or white text; it vanishes in one of the themes.
- Type: font-family var(--sans) (already set), var(--mono) for code. Sizes 12-14px for UI, 16-18px for a heading,
  at most two weights (400 and 600). Sentence case everywhere.
- Corners: 12px for cards, 8px for controls, 6px for chips. Borders 1px var(--line).
- Spacing: generous; 8/12/16/24px steps.
- Icons: draw them as inline SVG on a 24-point grid, stroke 2, round caps and joins, stroke="currentColor",
  fill="none"; Murmello's set frames many glyphs in a rounded tile (rect x=3 y=4.5 w=18 h=15 rx=4.5) and uses small
  filled pills (rounded rects) as marks.
- Charts: few colours, each meaning something; label axes; round every number shown.
- No outer background on the widget itself: the frame's ground is the conversation's.

## Structure
- Put explanations in your message, not in the widget; the widget is the visual alone.
- An SVG: give it a viewBox and width="100%"; text in it uses fill="currentColor" or a variable.
- HTML: content first, a short <style> if needed, <script> last.
- Don't use position: fixed; the frame grows to fit what is in normal flow.

## What a widget may do
- Load scripts only from https://cdnjs.cloudflare.com, https://cdn.jsdelivr.net, https://unpkg.com or https://esm.sh,
  fonts from Google Fonts. Nothing else is reachable: no fetches to other sites, no storage, no forms that post.
- sendPrompt(text): puts text in the person's reply box for them to send (for a button like "Tell me more ↗").
- Links open in the person's browser.
`;
