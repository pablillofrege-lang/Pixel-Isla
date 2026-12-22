import { useId, useState, type ReactNode } from "react";

interface GroupProps {
  /** Small heading above the group's rows; a hairline separates it from them. */
  title?: string;
  children: ReactNode;
}

/** A run of settings. Rows are divided by hairlines, never boxed. */
export function Group({ title, children }: GroupProps) {
  return (
    <section className="group" aria-label={title}>
      {title ? <h2 className="group-title">{title}</h2> : null}
      <div className="group-rows">{children}</div>
    </section>
  );
}

interface RowProps {
  label: string;
  controlId?: string;
  hint?: string;
  /** A second line under the description: the value chosen, such as a path. */
  detail?: string;
  stacked?: boolean;
  children: ReactNode;
}

export function Row({ label, controlId, hint, detail, stacked, children }: RowProps) {
  return (
    <div className={stacked ? "row row-stacked" : "row"}>
      <div className="row-text">
        {controlId ? <label className="row-label" htmlFor={controlId}>{label}</label>
          : <span className="row-label">{label}</span>}
        {hint ? <span className="row-hint">{hint}</span> : null}
        {detail ? <span className="row-hint" dir="auto">{detail}</span> : null}
      </div>
      <div className="row-control">{children}</div>
    </div>
  );
}

interface SubRowProps extends RowProps {
  /** Whether the option it depends on is on. */
  open: boolean;
  /** Hide the row while it is off instead of dimming it: for notices and large pickers. */
  fold?: boolean;
}

/**
 * An option that only makes sense while the row above it is on. While it is
 * off the row stays in place, dimmed; a stacked or `fold` row folds away
 * instead. Either way it stays mounted and is `inert`, so the keyboard and
 * screen readers skip it.
 */
export function SubRow({ open, fold, ...row }: SubRowProps) {
  return (
    <div className="row-sub" data-open={open} data-fold={fold || row.stacked || undefined} inert={!open}>
      <div className="row-sub-clip">
        <Row {...row} />
      </div>
    </div>
  );
}

interface ToggleProps {
  /** Undefined while an inherited system value is still being read. */
  checked: boolean | undefined;
  label: string;
  disabled?: boolean;
  onChange: (checked: boolean) => void;
}

export function Toggle({ checked, label, disabled = false, onChange }: ToggleProps) {
  const pending = checked === undefined;
  return (
    <button
      type="button"
      role={pending ? undefined : "switch"}
      aria-checked={checked}
      aria-label={label}
      aria-busy={pending || undefined}
      disabled={pending || disabled}
      className="toggle"
      onClick={() => { if (!pending && !disabled) onChange(!checked); }}
    >
      {pending ? <span className="toggle-pending" aria-hidden="true">…</span> : <span className="toggle-knob" />}
    </button>
  );
}

interface SliderProps {
  value: number;
  min: number;
  max: number;
  label: string;
  unit?: string;
  disabled?: boolean;
  onChange: (value: number) => void;
}

export function Slider({ value, min, max, label, unit = "px", disabled, onChange }: SliderProps) {
  const filled = ((value - min) / (max - min)) * 100;
  // 100%, 0° and 150 ms: no space before a percent or a degree sign.
  const shown = unit === "%" || unit === "°" ? `${value}${unit}` : unit === "" ? `${value}` : `${value} ${unit}`;
  return (
    <div className="slider">
      <input
        type="range"
        aria-label={label}
        min={min}
        max={max}
        value={value}
        aria-valuetext={shown}
        disabled={disabled}
        style={{ "--filled": `${filled}%` } as React.CSSProperties}
        onChange={(event) => onChange(Number(event.target.value))}
      />
      <output className="slider-value" aria-hidden="true">{shown}</output>
    </div>
  );
}

interface SelectProps<T extends string> {
  value: T;
  label: string;
  id?: string;
  options: readonly { value: T; label: string }[];
  onChange: (value: T) => void;
}

interface PreferenceInputProps {
  label: string;
  value: string | number;
  placeholder?: string;
  min?: number;
  max?: number;
  maxLength?: number;
  /** Fixed-width text, for values typed exactly: key chords, ports. */
  mono?: boolean;
  validate?: (value: string) => boolean;
  invalidText?: string;
  onChange: (value: string) => void;
}

/** Commits once the user leaves the field or presses Enter. */
export function PreferenceInput({ label, value, placeholder, min, max, maxLength, mono, validate, invalidText, onChange }: PreferenceInputProps) {
  const errorId = useId();
  const [draft, setDraft] = useState<string | null>(null);
  const [invalid, setInvalid] = useState(false);
  const number = typeof value === "number";
  return (
    <div className="preference-field">
      <input
        className={mono ? "is-mono" : undefined}
        type={number ? "number" : "text"}
        inputMode={number ? "decimal" : undefined}
        step={number ? "any" : undefined}
        required={number}
        placeholder={placeholder}
        min={min}
        max={max}
        maxLength={maxLength}
        aria-label={label}
        aria-invalid={invalid || undefined}
        aria-describedby={invalid ? errorId : undefined}
        value={draft ?? value}
        onChange={(event) => {
          const input = event.currentTarget;
          setDraft(input.value);
          if (input.validity.valid && (validate?.(input.value.trim()) ?? true)) setInvalid(false);
        }}
        onBlur={(event) => {
          if (draft === null) return;
          const input = event.currentTarget;
          const next = input.value.trim();
          if (!input.validity.valid || !(validate?.(next) ?? true)) {
            setInvalid(true);
            return;
          }
          if (next !== String(value)) onChange(next);
          setDraft(null);
          setInvalid(false);
        }}
        onKeyDown={(event) => {
          if (event.key === "Enter" && !event.nativeEvent.isComposing) event.currentTarget.blur();
        }}
      />
      {invalid && <span id={errorId} className="row-hint" role="status">{invalidText}</span>}
    </div>
  );
}

/** Native popup and keyboard navigation, styled like the other Settings controls. */
export function Select<T extends string>({ value, label, id, options, onChange }: SelectProps<T>) {
  return <span className="select-wrap">
    <select className="select-control" id={id} aria-label={id ? undefined : label} value={value}
      onChange={(event) => onChange(event.target.value as T)}>
      {options.map((option) => <option key={option.value} value={option.value} dir="auto">{option.label}</option>)}
    </select>
    <svg className="select-chevron" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true">
      <path d="m4 6 4 4 4-4" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  </span>;
}

interface VisualChoicesProps<T extends string> {
  label: string;
  value: T;
  hideLabel?: boolean;
  hint?: string;
  /** Wrap into rows of this many; one row by default. */
  columns?: number;
  options: readonly { value: T; label: string; preview: ReactNode; detail?: string }[];
  onChange: (value: T) => void;
}

/** Native radios provide arrow-key navigation without extra listeners or state. */
export function VisualChoices<T extends string>({ label, value, hideLabel, hint, columns, options, onChange }: VisualChoicesProps<T>) {
  const name = useId();
  return (
    <fieldset className="visual-setting" aria-describedby={hint ? `${name}-hint` : undefined}>
      <legend className={hideLabel ? "sr-only" : "visual-legend"}>{label}</legend>
      {hint ? <p className="visual-hint row-hint" id={`${name}-hint`}>{hint}</p> : null}
      <div className="visual-choices" style={{ gridTemplateColumns: `repeat(${columns ?? options.length}, minmax(0, 1fr))` }}>
        {options.map((option) => (
          <label className="visual-choice" key={option.value}>
            <input type="radio" name={name} value={option.value} checked={value === option.value}
              onChange={() => onChange(option.value)} />
            <span className="visual-choice-body">
              <span className="visual-preview" aria-hidden="true">{option.preview}</span>
              <span className="visual-choice-label">{option.label}
                <span className="visual-check" aria-hidden="true">
                <svg viewBox="0 0 16 16" width="12" height="12"><path d="m4 8 2.5 2.5L12 5" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" /></svg>
                </span>
              </span>
              {option.detail ? <span className="visual-choice-detail">{option.detail}</span> : null}
            </span>
          </label>
        ))}
      </div>
    </fieldset>
  );
}

interface SegmentedProps<T extends string> {
  value: T;
  label: string;
  options: readonly { value: T; label: string }[];
  onChange: (value: T) => void;
}

export function Segmented<T extends string>({ value, label, options, onChange }: SegmentedProps<T>) {
  const name = useId();
  return (
    <div className="segmented" role="radiogroup" aria-label={label}>
      {options.map((option) => (
        <label key={option.value} className="segment">
          <input type="radio" className="sr-only" name={name} value={option.value}
            checked={option.value === value} onChange={() => onChange(option.value)} />
          <span>{option.label}</span>
        </label>
      ))}
    </div>
  );
}

interface TextFieldProps {
  value: string;
  label: string;
  placeholder?: string;
  onChange: (value: string) => void;
}

export function TextField({ value, label, placeholder, onChange }: TextFieldProps) {
  return (
    <input
      type="text"
      className="text-input"
      aria-label={label}
      placeholder={placeholder}
      value={value}
      onChange={(event) => onChange(event.target.value)}
    />
  );
}

interface WebShortcutItem {
  name: string;
  url: string;
}

interface WebShortcutsEditorProps {
  items: readonly WebShortcutItem[];
  namePlaceholder: string;
  urlPlaceholder: string;
  addLabel: string;
  removeLabel: string;
  invalidUrlMessage: string;
  validateUrl: (url: string) => boolean;
  onChange: (items: WebShortcutItem[]) => void;
}

export function WebShortcutsEditor({
  items,
  namePlaceholder,
  urlPlaceholder,
  addLabel,
  removeLabel,
  invalidUrlMessage,
  validateUrl,
  onChange,
}: WebShortcutsEditorProps) {
  const [name, setName] = useState("");
  const [url, setUrl] = useState("");
  const [invalid, setInvalid] = useState(false);

  const handleAdd = () => {
    const cleanUrl = url.trim();
    if (!validateUrl(cleanUrl)) {
      setInvalid(true);
      return;
    }
    const cleanName = name.trim() || (() => {
      try {
        return new URL(cleanUrl).hostname;
      } catch {
        return cleanUrl;
      }
    })();
    onChange([...items, { name: cleanName, url: cleanUrl }]);
    setName("");
    setUrl("");
    setInvalid(false);
  };

  return (
    <div className="webs-editor">
      {items.length > 0 ? (
        <ul className="webs-list">
          {items.map((item, idx) => (
            <li className="webs-item" key={`${item.url}-${idx}`}>
              <div className="webs-item-text">
                <span className="webs-item-name">{item.name}</span>
                <span className="webs-item-url" dir="ltr">{item.url}</span>
              </div>
              <button
                type="button"
                className="webs-remove"
                aria-label={`${removeLabel} ${item.name}`}
                onClick={() => onChange(items.filter((_, i) => i !== idx))}
              >
                {removeLabel}
              </button>
            </li>
          ))}
        </ul>
      ) : null}
      <div className="webs-add">
        <input
          type="text"
          className="text-input webs-input-name"
          placeholder={namePlaceholder}
          aria-label={namePlaceholder}
          value={name}
          onChange={(e) => setName(e.target.value)}
        />
        <input
          type="url"
          className="text-input webs-input-url"
          placeholder={urlPlaceholder}
          aria-label={urlPlaceholder}
          value={url}
          onChange={(e) => {
            setUrl(e.target.value);
            if (invalid) setInvalid(false);
          }}
        />
        <button type="button" className="webs-add-btn" onClick={handleAdd}>
          {addLabel}
        </button>
      </div>
      {invalid ? <span className="webs-error" role="alert">{invalidUrlMessage}</span> : null}
    </div>
  );
}
