import { useState, type KeyboardEvent } from "react";
import { isChord } from "./config";

/** What the capture shows while keys are down or none is chosen. */
export interface HotkeyTexts {
  unassigned: string;
  listening: string;
  save: string;
  invalid: string;
}

interface KeyLike {
  code: string;
  key: string;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  metaKey: boolean;
}

/** The key of a chord: a letter, a digit, F1-F12 or Space; `null` for anything else. */
export function chordKey(code: string): string | null {
  if (/^Key[A-Z]$/.test(code)) return code.slice(3);
  if (/^Digit[0-9]$/.test(code)) return code.slice(5);
  if (/^F([1-9]|1[0-2])$/.test(code)) return code;
  return code === "Space" ? "Space" : null;
}

/** `Ctrl+Alt+Shift+Win`, in that order, for the modifiers held. */
export function chordModifiers(event: Pick<KeyLike, "ctrlKey" | "altKey" | "shiftKey" | "metaKey">): string[] {
  const parts: string[] = [];
  if (event.ctrlKey) parts.push("Ctrl");
  if (event.altKey) parts.push("Alt");
  if (event.shiftKey) parts.push("Shift");
  if (event.metaKey) parts.push("Win");
  return parts;
}

export type Captured =
  | { kind: "chord"; text: string }
  | { kind: "partial"; text: string }
  | { kind: "clear" }
  | { kind: "cancel" }
  | { kind: "confirm" }
  | { kind: "unsupported" };

/** Reads one key press of the capture box. */
export function capture(event: KeyLike): Captured {
  const modifiers = chordModifiers(event);
  if (["Control", "Alt", "Shift", "Meta", "AltGraph"].includes(event.key)) {
    return { kind: "partial", text: modifiers.join("+") };
  }
  if (modifiers.length === 0) {
    if (event.key === "Backspace" || event.key === "Delete") return { kind: "clear" };
    if (event.key === "Escape") return { kind: "cancel" };
    if (event.key === "Enter") return { kind: "confirm" };
  }
  const key = chordKey(event.code);
  if (!key) return { kind: "unsupported" };
  return { kind: "chord", text: [...modifiers, key].join("+") };
}

interface HotkeyFieldProps {
  label: string;
  value: string;
  texts: HotkeyTexts;
  /** Called with the new chord, or `""` to clear the shortcut. */
  onSave: (chord: string) => void;
}

/**
 * Click the box, press the combination, then Save or Enter; Backspace clears
 * it. Nothing is written until it is saved, so a half-typed chord never
 * replaces a working shortcut.
 */
export function HotkeyField({ label, value, texts, onSave }: HotkeyFieldProps) {
  const [listening, setListening] = useState(false);
  const [draft, setDraft] = useState<string | null>(null);
  const [partial, setPartial] = useState("");
  const [bad, setBad] = useState(false);
  const shown = draft ?? value;
  const dirty = draft !== null && draft !== value;
  const save = () => {
    if (draft === null) return;
    if (draft !== "" && !isChord(draft)) { setBad(true); return; }
    onSave(draft);
    setDraft(null);
    setBad(false);
  };
  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "Tab") return;
    event.preventDefault();
    const result = capture(event.nativeEvent);
    switch (result.kind) {
      case "partial": setPartial(result.text); break;
      case "chord":
        setPartial("");
        setDraft(result.text);
        setBad(!isChord(result.text));
        break;
      case "clear": setDraft(""); setBad(false); break;
      case "cancel": setDraft(null); setBad(false); setListening(false); event.currentTarget.blur(); break;
      case "confirm": save(); break;
      case "unsupported": setBad(true); break;
    }
  };
  return (
    <div className="save-field hotkey-field">
      <input
        className="is-mono hotkey-capture"
        type="text"
        readOnly
        aria-label={label}
        aria-invalid={bad || undefined}
        data-listening={listening || undefined}
        data-empty={shown === "" || undefined}
        placeholder={listening ? (partial || texts.listening) : texts.unassigned}
        value={listening && partial ? "" : shown}
        onFocus={() => setListening(true)}
        onBlur={() => { setListening(false); setPartial(""); }}
        onKeyDown={onKeyDown}
        onKeyUp={() => setPartial("")}
      />
      <button type="button" className="push save-button" disabled={!dirty} onClick={save}>
        {texts.save}
      </button>
      {bad ? <span className="row-hint save-error" role="status">{texts.invalid}</span> : null}
    </div>
  );
}
