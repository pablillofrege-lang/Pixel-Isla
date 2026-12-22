/**
 * Sidebar icons: plain line glyphs that take the text colour, so the active
 * and idle entries differ by weight and background only. Static markup, so it
 * lives outside the components that use it.
 */

import type { ReactNode } from "react";

export type SectionId =
  | "general" | "accessibility" | "appearance" | "island" | "bar" | "tabs" | "widgets" | "wallpaper"
  | "calls" | "streaming" | "games" | "agents" | "tools" | "shortcuts" | "about";

/** In order, top to bottom. */
export const SECTION_ORDER: readonly SectionId[] = [
  "general", "accessibility", "appearance", "island", "bar", "tabs", "widgets", "wallpaper",
  "calls", "streaming", "games", "agents", "tools", "shortcuts", "about",
];

const GLYPHS: Record<SectionId, ReactNode> = {
  // Three sliders.
  general: (
    <>
      <path d="M4 7h9m4 0h3M4 12h3m4 0h9M4 17h10m4 0h2" />
      <circle cx="15" cy="7" r="2" />
      <circle cx="9" cy="12" r="2" />
      <circle cx="16" cy="17" r="2" />
    </>
  ),
  // An eye.
  accessibility: (
    <>
      <path d="M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12Z" />
      <circle cx="12" cy="12" r="3" />
    </>
  ),
  // A palette.
  appearance: (
    <>
      <path d="M12 3.5a8.5 8.5 0 1 0 0 17c1.600 0 2.200-1 1.700-2.100-.5-1.100 0-2.400 1.400-2.400H17a3.500 3.500 0 0 0 3.500-3.500C20.500 7.100 16.700 3.500 12 3.500Z" />
      <circle cx="7.500" cy="11" r="1" fill="currentColor" stroke="none" />
      <circle cx="10" cy="7.500" r="1" fill="currentColor" stroke="none" />
      <circle cx="14.500" cy="7.500" r="1" fill="currentColor" stroke="none" />
    </>
  ),
  // A screen with a pill hanging near its top edge.
  island: (
    <>
      <rect x="3" y="4" width="18" height="16" rx="3" />
      <rect x="8.500" y="7" width="7" height="3" rx="1.500" fill="currentColor" stroke="none" />
    </>
  ),
  // A screen with a floating pill near its bottom edge.
  bar: (
    <>
      <rect x="3" y="4" width="18" height="16" rx="3" />
      <rect x="6.500" y="14.500" width="11" height="3" rx="1.500" fill="currentColor" stroke="none" />
    </>
  ),
  // Four tiles.
  tabs: (
    <>
      <rect x="4" y="4" width="6.500" height="6.500" rx="1.500" />
      <rect x="13.500" y="4" width="6.500" height="6.500" rx="1.500" />
      <rect x="4" y="13.500" width="6.500" height="6.500" rx="1.500" />
      <rect x="13.500" y="13.500" width="6.500" height="6.500" rx="1.500" />
    </>
  ),
  // A gauge.
  widgets: (
    <>
      <path d="M4.500 17.500a8.500 8.500 0 1 1 15 0" />
      <path d="m12 13 3.500-4.500" />
      <circle cx="12" cy="13.500" r="1" fill="currentColor" stroke="none" />
    </>
  ),
  // A picture.
  wallpaper: (
    <>
      <rect x="3.500" y="5" width="17" height="14" rx="2.500" />
      <circle cx="9" cy="10" r="1.500" />
      <path d="m4 17 5-4.500 3.500 3 3-2.500 4.500 4" />
    </>
  ),
  // A microphone.
  calls: (
    <>
      <rect x="9" y="3.500" width="6" height="11" rx="3" />
      <path d="M5.500 11.500a6.500 6.500 0 0 0 13 0M12 18v2.500" />
    </>
  ),
  // Sound waves.
  streaming: (
    <path d="M4 12v0m4-3v6m4-9v12m4-9v6m4-3v0" />
  ),
  // A gamepad.
  games: (
    <>
      <path d="M7 8h10a4 4 0 0 1 3.900 4.900l-.7 3.100a2.300 2.300 0 0 1-4 .9L14.500 15h-5l-1.700 1.900a2.300 2.300 0 0 1-4-.9l-.7-3.100A4 4 0 0 1 7 8Z" />
      <path d="M8 10.500v3M6.500 12h3" />
      <circle cx="15.500" cy="11.500" r=".7" fill="currentColor" stroke="none" />
      <circle cx="17.500" cy="12.800" r=".7" fill="currentColor" stroke="none" />
    </>
  ),
  // A prompt: `>_` in a rounded square.
  agents: (
    <>
      <rect x="3" y="4" width="18" height="16" rx="3" />
      <path d="M7.500 9.500l3 2.500-3 2.500M12.500 15h4" />
    </>
  ),
  // A bolt.
  tools: <path d="M13 3 5.500 13.500H11L10 21l8-11h-5.500L13 3Z" />,
  // A keyboard.
  shortcuts: (
    <>
      <rect x="2.500" y="6" width="19" height="12" rx="2.500" />
      <path d="M6 10h.01M9.500 10h.01M13 10h.01M16.500 10h.01M7 14h10" />
    </>
  ),
  // Info circle.
  about: (
    <>
      <circle cx="12" cy="12" r="8.500" />
      <path d="M12 11v5" />
      <circle cx="12" cy="8" r="0.8" fill="currentColor" stroke="none" />
    </>
  ),
};

const LINE = {
  fill: "none",
  stroke: "currentColor",
  strokeWidth: 1.6,
  strokeLinecap: "round",
  strokeLinejoin: "round",
} as const;

export function SectionIcon({ section }: { section: SectionId }) {
  return (
    <svg className="nav-icon" viewBox="0 0 24 24" width="20" height="20" aria-hidden="true" {...LINE}>
      {GLYPHS[section]}
    </svg>
  );
}

/** Pixel Isla's provisional neutral mark: black rounded square with a white pill. */
export function AppMark() {
  return (
    <svg className="titlebar-mark" viewBox="0 0 24 24" width="22" height="22" aria-hidden="true">
      <rect x="0.75" y="0.75" width="22.5" height="22.5" rx="6" fill="#141414" stroke="#3a3a3a" strokeWidth="1" />
      <rect x="5.5" y="6.25" width="13" height="3.8" rx="1.9" fill="#f5f5f5" />
    </svg>
  );
}

const WINDOW_GLYPHS = {
  close: <path d="M5 5l10 10M15 5 5 15" />,
  minimize: <path d="M5 10h10" />,
  zoom: <rect x="5" y="5" width="10" height="10" rx="1.5" />,
  search: <><circle cx="9" cy="9" r="5.5" /><path d="m13.2 13.2 3.3 3.3" /></>,
} satisfies Record<string, ReactNode>;

/** Title-bar buttons and the search field share one small line set. */
export function WindowIcon({ name }: { name: keyof typeof WINDOW_GLYPHS }) {
  return (
    <svg viewBox="0 0 20 20" width="16" height="16" aria-hidden="true" {...LINE} strokeWidth={1.5}>
      {WINDOW_GLYPHS[name]}
    </svg>
  );
}
