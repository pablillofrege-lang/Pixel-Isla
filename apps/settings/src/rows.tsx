import { useId, useState, type ReactNode } from "react";
import { Row, Segmented, Select, Slider, SubRow, Toggle } from "./controls";

/**
 * One option per component, so a section reads as a list of what it offers.
 * `open` marks an option that depends on another one: while that one is off
 * the row stays in place, dimmed.
 */
interface BaseProps {
  label: string;
  hint?: string;
  /** A second line under the description (a path, a state). */
  detail?: string;
  /** Whether the option it depends on is on; leave out if it depends on none. */
  open?: boolean;
  /** Fold the row away instead of dimming it while closed. */
  fold?: boolean;
  stacked?: boolean;
}

/** A row with any control in it. */
export function CustomRow({ open, fold, children, ...row }: BaseProps & { children: ReactNode }) {
  return open === undefined
    ? <Row {...row}>{children}</Row>
    : <SubRow {...row} open={open} fold={fold}>{children}</SubRow>;
}

export function ToggleRow({ checked, onChange, disabled, ...row }: BaseProps & {
  checked: boolean | undefined;
  disabled?: boolean;
  onChange: (checked: boolean) => void;
}) {
  return (
    <CustomRow {...row}>
      <Toggle label={row.label} checked={checked} disabled={disabled} onChange={onChange} />
    </CustomRow>
  );
}

export function SliderRow({ value, min, max, unit, onChange, ...row }: BaseProps & {
  value: number;
  min: number;
  max: number;
  unit?: string;
  onChange: (value: number) => void;
}) {
  return (
    <CustomRow {...row}>
      <Slider label={row.label} value={value} min={min} max={max} unit={unit} onChange={onChange} />
    </CustomRow>
  );
}

export function SegRow<T extends string>({ value, options, onChange, ...row }: BaseProps & {
  value: T;
  options: readonly { value: T; label: string }[];
  onChange: (value: T) => void;
}) {
  return (
    <CustomRow {...row}>
      <Segmented<T> label={row.label} value={value} options={options} onChange={onChange} />
    </CustomRow>
  );
}

export function SelectRow<T extends string>({ value, options, onChange, ...row }: BaseProps & {
  value: T;
  options: readonly { value: T; label: string }[];
  onChange: (value: T) => void;
}) {
  return (
    <CustomRow {...row}>
      <Select<T> label={row.label} value={value} options={options} onChange={onChange} />
    </CustomRow>
  );
}

/** A pill button on the right of a row: "Abrir", "Permitir…", "Elegir carpeta…". */
export function ActionRow({ button, onClick, disabled, status, ...row }: BaseProps & {
  button: string;
  onClick: () => void;
  disabled?: boolean;
  /** Small text next to the button: a state or a chosen value. */
  status?: string;
}) {
  return (
    <CustomRow {...row}>
      <div className="agent-link">
        {status ? <span className="row-hint" dir="auto">{status}</span> : null}
        <button type="button" className="push" disabled={disabled} onClick={onClick}>{button}</button>
      </div>
    </CustomRow>
  );
}

interface SaveFieldProps {
  label: string;
  value: string | number;
  button: string;
  placeholder?: string;
  mono?: boolean;
  /** `true` for a digit-only field. */
  number?: boolean;
  disabled?: boolean;
  maxLength?: number;
  /** Where the typed text may go; leave out to accept anything. */
  validate?: (text: string) => boolean;
  invalidText?: string;
  /** Called with the trimmed text when it is valid and the user presses Save or Enter. */
  onSave: (text: string) => void;
  /** Keep the field filled after saving (a channel name) or empty it (a new item). */
  clear?: boolean;
}

/**
 * The "value + Save" pattern: the button stays grey until the text
 * differs from what is saved; nothing is written while typing.
 */
export function SaveField({
  label, value, button, placeholder, mono, number, disabled, maxLength, validate, invalidText, onSave, clear,
}: SaveFieldProps) {
  const errorId = useId();
  const [draft, setDraft] = useState<string | null>(null);
  const [invalid, setInvalid] = useState(false);
  const shown = draft ?? String(value);
  const dirty = draft !== null && draft.trim() !== String(value);
  const commit = () => {
    if (draft === null) return;
    const text = draft.trim();
    if (clear ? text === "" : text === String(value)) return;
    if (validate && !validate(text)) {
      setInvalid(true);
      return;
    }
    onSave(text);
    setDraft(null);
    setInvalid(false);
  };
  return (
    <div className="save-field">
      <input
        className={mono ? "is-mono" : undefined}
        type="text"
        inputMode={number ? "numeric" : undefined}
        placeholder={placeholder}
        maxLength={maxLength}
        disabled={disabled}
        aria-label={label}
        aria-invalid={invalid || undefined}
        aria-describedby={invalid ? errorId : undefined}
        value={shown}
        onChange={(event) => {
          setDraft(event.target.value);
          setInvalid(false);
        }}
        onKeyDown={(event) => {
          if (event.key === "Enter" && !event.nativeEvent.isComposing) commit();
          else if (event.key === "Escape") { setDraft(null); setInvalid(false); }
        }}
      />
      <button type="button" className="push save-button" disabled={disabled || !(clear ? shown.trim() !== "" : dirty)} onClick={commit}>
        {button}
      </button>
      {invalid && invalidText ? <span id={errorId} className="row-hint save-error" role="status">{invalidText}</span> : null}
    </div>
  );
}

/** A row whose control is a `SaveField`. */
export function SaveRow({ field, ...row }: BaseProps & { field: SaveFieldProps }) {
  return (
    <CustomRow {...row}>
      <SaveField {...field} label={field.label || row.label} />
    </CustomRow>
  );
}

/** A small caption under a group's rows. */
export function Note({ children }: { children: ReactNode }) {
  return <p className="group-note row-hint">{children}</p>;
}

interface SwatchesProps<T extends string> {
  label: string;
  value: T;
  options: readonly { value: T; label: string; color: string }[];
  onChange: (value: T) => void;
  /** Swatches per line; the rest wrap. */
  perLine?: number;
}

/** Round colour samples, one of which is chosen. */
export function Swatches<T extends string>({ label, value, options, onChange, perLine }: SwatchesProps<T>) {
  const name = useId();
  return (
    <div className="swatches" role="radiogroup" aria-label={label} style={perLine ? { maxWidth: `${perLine * 38}px` } : undefined}>
      {options.map((option) => (
        <label key={option.value} className="swatch" title={option.label}>
          <input type="radio" className="sr-only" name={name} value={option.value}
            checked={option.value === value} aria-label={option.label} onChange={() => onChange(option.value)} />
          <span style={{ background: option.color }} />
        </label>
      ))}
    </div>
  );
}

/** A row of round colour samples. */
export function SwatchRow<T extends string>({ value, options, onChange, perLine, ...row }: BaseProps & Omit<SwatchesProps<T>, "label">) {
  return (
    <CustomRow {...row} stacked>
      <Swatches label={row.label} value={value} options={options} onChange={onChange} perLine={perLine} />
    </CustomRow>
  );
}
