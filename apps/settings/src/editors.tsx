import { useEffect, useRef, useState } from "react";
import type { AppRule, AppRuleAction, TodoItem, TodoOp, WebPin } from "./config";
import type { Texts } from "./i18n";

const PIN_COLORS = ["#7A1616", "#14532D", "#1E3A8A", "#4C1D95", "#78350F", "#134E4A"];
/** The island draws at most this many sites. */
export const MAX_PINS = 8;
/** Maximum number of tasks stored in the To-do widget. */
export const MAX_TODOS = 20;
/** Maximum characters per task. */
export const MAX_TODO_LENGTH = 80;

export const isWebUrl = (value: string) => /^https?:\/\/[^\s/]+/i.test(value) && value.length <= 2048;

const listStyle = { display: "flex", flexDirection: "column", gap: "6px", width: "100%" } as const;
const lineStyle = { display: "flex", gap: "6px", alignItems: "center" } as const;
const itemStyle = {
  display: "flex",
  alignItems: "center",
  justifyContent: "space-between",
  gap: "8px",
  padding: "4px 8px",
  borderRadius: "6px",
  background: "rgba(255,255,255,0.05)",
} as const;

interface WebPinsEditorProps {
  texts: Texts;
  pins: WebPin[];
  onChange: (pins: WebPin[]) => void;
}

/** The sites of the island's Web tab: add one with a name and an address, or remove it. */
export function WebPinsEditor({ texts, pins, onChange }: WebPinsEditorProps) {
  const [name, setName] = useState("");
  const [url, setUrl] = useState("");
  const [invalid, setInvalid] = useState(false);
  const full = pins.length >= MAX_PINS;

  const add = () => {
    const cleanUrl = url.trim();
    if (!isWebUrl(cleanUrl)) {
      setInvalid(true);
      return;
    }
    const host = cleanUrl.replace(/^https?:\/\//i, "").replace(/^www\./i, "").split("/")[0];
    const cleanName = name.trim() || host;
    onChange([
      ...pins,
      { name: cleanName.slice(0, 40), url: cleanUrl, color: PIN_COLORS[pins.length % PIN_COLORS.length] },
    ]);
    setName("");
    setUrl("");
    setInvalid(false);
  };

  return (
    <div style={listStyle}>
      {pins.map((pin, index) => (
        <div key={`${index}-${pin.url}`} style={itemStyle}>
          <span dir="auto" style={{ minWidth: 0, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
            <strong>{pin.name}</strong> · {pin.url}
          </span>
          <button type="button" onClick={() => onChange(pins.filter((_, i) => i !== index))}>
            {texts.editorRemove}
          </button>
        </div>
      ))}
      <div style={lineStyle}>
        <input
          type="text"
          aria-label={texts.pinNamePlaceholder}
          placeholder={texts.pinNamePlaceholder}
          maxLength={40}
          value={name}
          disabled={full}
          onChange={(event) => setName(event.target.value)}
          style={{ width: "30%", minWidth: 0 }}
        />
        <input
          type="text"
          aria-label={texts.pinUrlPlaceholder}
          aria-invalid={invalid || undefined}
          placeholder={texts.pinUrlPlaceholder}
          value={url}
          disabled={full}
          onChange={(event) => {
            setUrl(event.target.value);
            setInvalid(false);
          }}
          onKeyDown={(event) => {
            if (event.key === "Enter" && !event.nativeEvent.isComposing) add();
          }}
          style={{ flex: 1, minWidth: 0 }}
        />
        <button type="button" disabled={full} onClick={add}>
          {texts.editorAdd}
        </button>
      </div>
      {invalid && <span className="row-hint" role="status">{texts.pinUrlInvalid}</span>}
    </div>
  );
}

interface AppRulesEditorProps {
  texts: Texts;
  rules: AppRule[];
  onChange: (rules: AppRule[]) => void;
}

/** What the island does while a given program is in front. */
export function AppRulesEditor({ texts, rules, onChange }: AppRulesEditorProps) {
  const [app, setApp] = useState("");
  const [action, setAction] = useState<AppRuleAction>("strip");
  const label = (value: AppRuleAction) =>
    value === "strip" ? texts.ruleStrip : value === "hidden" ? texts.ruleHidden : texts.ruleNormal;

  const add = () => {
    const clean = app.trim().split(/[\\/]/).pop()?.trim() ?? "";
    if (!clean) return;
    const key = clean.toLowerCase().replace(/\.exe$/, "");
    const rest = rules.filter((rule) => rule.app.toLowerCase().replace(/\.exe$/, "") !== key);
    onChange([...rest, { app: clean.slice(0, 80), action }]);
    setApp("");
  };

  return (
    <div style={listStyle}>
      {rules.map((rule, index) => (
        <div key={`${index}-${rule.app}`} style={itemStyle}>
          <span dir="auto"><strong>{rule.app}</strong> · {label(rule.action)}</span>
          <button type="button" onClick={() => onChange(rules.filter((_, i) => i !== index))}>
            {texts.editorRemove}
          </button>
        </div>
      ))}
      <div style={lineStyle}>
        <input
          type="text"
          aria-label={texts.ruleAppPlaceholder}
          placeholder={texts.ruleAppPlaceholder}
          value={app}
          onChange={(event) => setApp(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter" && !event.nativeEvent.isComposing) add();
          }}
          style={{ flex: 1, minWidth: 0 }}
        />
        <select
          aria-label={texts.islandGamesRules}
          value={action}
          onChange={(event) => setAction(event.target.value as AppRuleAction)}
        >
          {(["normal", "strip", "hidden"] as const).map((value) => (
            <option key={value} value={value}>{label(value)}</option>
          ))}
        </select>
        <button type="button" onClick={add}>{texts.editorAdd}</button>
      </div>
    </div>
  );
}

interface ChipsProps {
  items: readonly { key: string; label: string; checked: boolean }[];
  onToggle: (key: string, checked: boolean) => void;
}

/** A row of small on/off buttons, for a handful of related switches. */
export function Chips({ items, onToggle }: ChipsProps) {
  return (
    <div style={{ display: "flex", flexWrap: "wrap", gap: "6px", justifyContent: "flex-end" }}>
      {items.map((item) => (
        <button
          key={item.key}
          type="button"
          role="switch"
          aria-checked={item.checked}
          aria-label={item.label}
          onClick={() => onToggle(item.key, !item.checked)}
          style={{ opacity: item.checked ? 1 : 0.5, fontWeight: item.checked ? 600 : 400 }}
        >
          {item.label}
        </button>
      ))}
    </div>
  );
}

interface AppListProps {
  items: readonly string[];
  addLabel: string;
  removeLabel: string;
  pickTitle: string;
  /** Ask for a program; the name of its file goes in the list. */
  pick: (title: string) => Promise<string | null>;
  onChange: (items: string[]) => void;
}

/** A list of program names: "Agregar app" opens a file picker, a click on × removes one. */
export function AppList({ items, addLabel, removeLabel, pickTitle, pick, onChange }: AppListProps) {
  const add = () => {
    pick(pickTitle)
      .then((path) => {
        const name = path?.split(/[\\/]/).pop()?.trim();
        if (name && !items.some((item) => item.toLowerCase() === name.toLowerCase())) {
          onChange([...items, name]);
        }
      })
      .catch(() => { });
  };
  return (
    <div className="app-list">
      {items.map((item) => (
        <span key={item} className="app-chip" dir="auto">
          {item}
          <button type="button" aria-label={`${removeLabel} ${item}`} onClick={() => onChange(items.filter((other) => other !== item))}>×</button>
        </span>
      ))}
      <button type="button" className="push" onClick={add}>{addLabel}</button>
    </div>
  );
}

interface TodosEditorProps {
  texts: Texts;
  todos: readonly TodoItem[];
  onOp: (op: TodoOp) => void | Promise<void>;
}

/**
 * Reconciles stable row IDs across reorders, toggles, edits and external updates
 * so React keys and keyboard focus follow the actual task row.
 */
export function reconcileTodoIds(
  prevTodos: readonly TodoItem[],
  prevIds: readonly number[],
  nextTodos: readonly TodoItem[],
  allocId: () => number,
): number[] {
  const used = new Set<number>();
  const result = new Array<number>(nextTodos.length).fill(0);

  // Pass 1: exact (text, done) match.
  for (let i = 0; i < nextTodos.length; i++) {
    const target = nextTodos[i];
    const prevIdx = prevTodos.findIndex(
      (item, idx) => !used.has(idx) && item.text === target.text && item.done === target.done,
    );
    if (prevIdx !== -1 && prevIdx < prevIds.length) {
      used.add(prevIdx);
      result[i] = prevIds[prevIdx];
    }
  }
  // Pass 2: text match (covers checkbox toggle).
  for (let i = 0; i < nextTodos.length; i++) {
    if (result[i] !== 0) continue;
    const target = nextTodos[i];
    const prevIdx = prevTodos.findIndex((item, idx) => !used.has(idx) && item.text === target.text);
    if (prevIdx !== -1 && prevIdx < prevIds.length) {
      used.add(prevIdx);
      result[i] = prevIds[prevIdx];
    }
  }
  // Pass 3: same index if unused (covers in-place text edit).
  for (let i = 0; i < nextTodos.length; i++) {
    if (result[i] !== 0) continue;
    if (i < prevIds.length && !used.has(i)) {
      used.add(i);
      result[i] = prevIds[i];
    } else {
      result[i] = allocId();
    }
  }
  return result;
}

type PendingTodoFocus =
  | { kind: "move"; id: number; delta: -1 | 1 }
  | { kind: "remove"; index: number };

interface TodoRowRefs {
  input: HTMLInputElement | null;
  up: HTMLButtonElement | null;
  down: HTMLButtonElement | null;
}

/** Tasks of the island's To-do widget: add, edit, toggle, reorder, and delete. */
export function TodosEditor({ texts, todos, onOp }: TodosEditorProps) {
  const [draft, setDraft] = useState("");
  const [editing, setEditing] = useState<{ id: number; text: string } | null>(null);
  const [announcement, setAnnouncement] = useState("");
  const nextId = useRef(1);
  const prevTodos = useRef<readonly TodoItem[]>([]);
  const rowIdsRef = useRef<number[]>([]);
  const rowRefs = useRef<Map<number, TodoRowRefs>>(new Map());
  const addInputRef = useRef<HTMLInputElement | null>(null);
  const pendingFocus = useRef<PendingTodoFocus | null>(null);

  const rowIds = reconcileTodoIds(prevTodos.current, rowIdsRef.current, todos, () => nextId.current++);
  prevTodos.current = todos;
  rowIdsRef.current = rowIds;

  const full = todos.length >= MAX_TODOS;

  useEffect(() => {
    const req = pendingFocus.current;
    if (!req) return;
    pendingFocus.current = null;
    if (req.kind === "move") {
      const refs = rowRefs.current.get(req.id);
      if (!refs) return;
      const primary = req.delta === -1 ? refs.up : refs.down;
      const fallback = req.delta === -1 ? refs.down : refs.up;
      if (primary && !primary.disabled) primary.focus();
      else if (fallback && !fallback.disabled) fallback.focus();
      else refs.input?.focus();
    } else if (req.kind === "remove") {
      if (todos.length === 0) {
        addInputRef.current?.focus();
      } else {
        const neighbor = Math.min(req.index, todos.length - 1);
        const neighborId = rowIdsRef.current[neighbor];
        rowRefs.current.get(neighborId)?.input?.focus();
      }
    }
  }, [todos]);

  const setRowRef = (id: number, field: keyof TodoRowRefs, el: HTMLInputElement | HTMLButtonElement | null) => {
    const entry = rowRefs.current.get(id) ?? { input: null, up: null, down: null };
    if (field === "input") entry.input = el as HTMLInputElement | null;
    else if (field === "up") entry.up = el as HTMLButtonElement | null;
    else entry.down = el as HTMLButtonElement | null;
    rowRefs.current.set(id, entry);
  };

  const add = () => {
    const clean = draft.trim().slice(0, MAX_TODO_LENGTH);
    if (!clean || full) return;
    if (todos.length + 1 >= MAX_TODOS) {
      setAnnouncement(texts.todoLimitReached.replace("{max}", String(MAX_TODOS)));
    }
    void onOp({ kind: "add", text: clean });
    setDraft("");
  };

  const toggle = (index: number) => {
    const item = todos[index];
    if (!item) return;
    void onOp({ kind: "toggle", index, expectedText: item.text });
  };

  const move = (index: number, delta: -1 | 1) => {
    const target = index + delta;
    const item = todos[index];
    if (!item || target < 0 || target >= todos.length) return;
    pendingFocus.current = { kind: "move", id: rowIds[index], delta };
    setAnnouncement(
      texts.todoMoved
        .replace("{task}", item.text)
        .replace("{n}", String(target + 1))
        .replace("{total}", String(todos.length)),
    );
    void onOp({ kind: "move", index, expectedText: item.text, delta });
  };

  const remove = (index: number) => {
    const item = todos[index];
    if (!item) return;
    const id = rowIds[index];
    if (editing?.id === id) setEditing(null);
    pendingFocus.current = { kind: "remove", index };
    setAnnouncement(texts.todoRemoved.replace("{task}", item.text));
    void onOp({ kind: "remove", index, expectedText: item.text });
  };

  const commitEdit = (id: number, index: number) => {
    if (!editing || editing.id !== id) return;
    const item = todos[index];
    const clean = editing.text.trim().slice(0, MAX_TODO_LENGTH);
    setEditing(null);
    if (!item || !clean || clean === item.text) return;
    void onOp({ kind: "edit", index, expectedText: item.text, newText: clean });
  };

  return (
    <div style={listStyle}>
      <span className="sr-only" role="status" aria-live="polite" aria-atomic="true">
        {announcement}
      </span>
      <ul style={{ ...listStyle, listStyle: "none", margin: 0, padding: 0 }} aria-label={texts.todosLabel}>
        {todos.map((item, index) => {
          const id = rowIds[index];
          const isEditing = editing?.id === id;
          const value = isEditing ? editing.text : item.text;
          return (
            <li key={id} style={itemStyle}>
              <input
                type="checkbox"
                checked={item.done}
                aria-label={`${texts.todoMarkDone}: ${item.text}`}
                onChange={() => toggle(index)}
              />
              <input
                ref={(el) => setRowRef(id, "input", el)}
                type="text"
                value={value}
                maxLength={MAX_TODO_LENGTH}
                aria-label={`${texts.todoTextLabel} ${index + 1}`}
                onFocus={() => setEditing({ id, text: item.text })}
                onChange={(event) => setEditing({ id, text: event.target.value })}
                onBlur={() => commitEdit(id, index)}
                onKeyDown={(event) => {
                  if (event.key === "Enter" && !event.nativeEvent.isComposing) {
                    event.preventDefault();
                    commitEdit(id, index);
                  } else if (event.key === "Escape") {
                    setEditing(null);
                  }
                }}
                style={{
                  flex: 1,
                  minWidth: 0,
                  textDecoration: item.done ? "line-through" : undefined,
                  opacity: item.done ? 0.65 : 1,
                }}
              />
              <button
                ref={(el) => setRowRef(id, "up", el)}
                type="button"
                aria-label={`${texts.todoMoveUp}: ${item.text}`}
                disabled={index === 0}
                onClick={() => move(index, -1)}
              >
                ↑
              </button>
              <button
                ref={(el) => setRowRef(id, "down", el)}
                type="button"
                aria-label={`${texts.todoMoveDown}: ${item.text}`}
                disabled={index === todos.length - 1}
                onClick={() => move(index, 1)}
              >
                ↓
              </button>
              <button
                type="button"
                aria-label={`${texts.editorRemove} ${item.text}`}
                onClick={() => remove(index)}
              >
                {texts.editorRemove}
              </button>
            </li>
          );
        })}
      </ul>
      <div style={lineStyle}>
        <input
          ref={addInputRef}
          type="text"
          aria-label={texts.todoAdd}
          placeholder={texts.todoPlaceholder}
          maxLength={MAX_TODO_LENGTH}
          value={draft}
          disabled={full}
          onChange={(event) => setDraft(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter" && !event.nativeEvent.isComposing) add();
          }}
          style={{ flex: 1, minWidth: 0 }}
        />
        <button type="button" disabled={full || !draft.trim()} onClick={add}>
          {texts.editorAdd}
        </button>
      </div>
    </div>
  );
}
