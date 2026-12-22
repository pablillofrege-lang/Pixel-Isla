import type { IslandConfig, IslandPatch, TriState } from "./config";
import type { Texts } from "./i18n";

/** What every island-side section needs. Sections are plain functions, so they hold no state. */
export interface SectionProps {
  texts: Texts;
  island: IslandConfig;
  onChange: (patch: IslandPatch) => void;
}

export const triOptions = (t: Texts): readonly { value: TriState; label: string }[] => [
  { value: "system", label: t.triSystem },
  { value: "on", label: t.triOn },
  { value: "off", label: t.triOff },
];

/** A shortcut is saved only when it is a valid chord, or empty to clear it. */
export const splitList = (value: string): string[] =>
  value.split(/[;,]/).map((item) => item.trim()).filter(Boolean);
