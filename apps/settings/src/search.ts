import { Children, isValidElement, type ReactNode } from "react";
import type { SectionId } from "./icons";

/** A setting a section shows: its name and its description. */
export interface SettingEntry {
  label: string;
  hint: string;
}

/**
 * The settings in a section's element tree, in the order it shows them. The
 * index is read from what the section actually renders, so a setting can
 * never be on screen yet missing from the search (or the other way round).
 * Rows carry `label`/`hint`; group headings carry `title`.
 */
export function settingsOf(node: ReactNode): SettingEntry[] {
  const found: SettingEntry[] = [];
  const seen = new Set<string>();
  const add = (label: unknown, hint: unknown) => {
    if (typeof label !== "string" || !label.trim() || seen.has(label)) return;
    seen.add(label);
    found.push({ label, hint: typeof hint === "string" ? hint : "" });
  };
  const walk = (item: ReactNode) => {
    Children.forEach(item, (child) => {
      if (!isValidElement<{ label?: unknown; hint?: unknown; title?: unknown; children?: ReactNode }>(child)) return;
      const props = child.props;
      if (typeof props.title === "string") add(props.title, "");
      else if (typeof props.label === "string" && typeof props.hint === "string") add(props.label, props.hint);
      else if (typeof props.label === "string" && child.type !== "input") add(props.label, "");
      walk(props.children);
    });
  };
  walk(node);
  return found;
}

/** Settings listed under a section in the results; the rest are one click away. */
const MAX_MATCHES = 5;

/** Case and accents never decide a match: "musica" finds "Música". */
const fold = (text: string) => text.normalize("NFD").replace(/\p{Diacritic}/gu, "").toLowerCase();

export interface SectionMatch {
  section: SectionId;
  /** Labels of the matching settings; empty when only the section's name matched. */
  settings: string[];
}

export interface SearchableSection {
  section: SectionId;
  title: string;
  /** What the section renders; only read while a query is typed. */
  settings: () => SettingEntry[];
}

/** Sections whose name, or one of whose settings, contains the query. */
export function searchSettings(sections: readonly SearchableSection[], query: string): SectionMatch[] {
  const wanted = fold(query.trim());
  if (!wanted) return sections.map(({ section }) => ({ section, settings: [] }));
  const found: SectionMatch[] = [];
  for (const { section, title, settings } of sections) {
    const matches = settings()
      .filter(({ label, hint }) => fold(label).includes(wanted) || fold(hint).includes(wanted))
      .map(({ label }) => label);
    if (matches.length > 0 || fold(title).includes(wanted)) {
      found.push({ section, settings: matches.slice(0, MAX_MATCHES) });
    }
  }
  return found;
}
