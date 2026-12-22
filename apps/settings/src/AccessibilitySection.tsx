import { Group } from "./controls";
import { SelectRow, ToggleRow, Note } from "./rows";
import { type SectionProps, triOptions } from "./sectionProps";

/** Steps of the text size: -2…4 of 8 % each around 100 %. */
const TEXT_STEPS = [-2, -1, 0, 1, 2, 3, 4] as const;

export function AccessibilitySection({ texts: t, island, onChange }: SectionProps) {
  const a = island.accessibility;
  const size = a.textSizeAuto ? "system" : String(a.textSize);
  return (
    <>
      <Group title={t.groupReading}>
        <SelectRow
          label={t.accTextSize}
          hint={t.accTextSizeHint}
          value={size}
          options={[
            { value: "system", label: t.triSystem },
            ...TEXT_STEPS.map((step) => ({ value: String(step), label: `${100 + step * 8} %` })),
          ]}
          onChange={(value) => onChange({
            accessibility: value === "system" ? { textSizeAuto: true } : { textSizeAuto: false, textSize: Number(value) },
          })}
        />
        <SelectRow
          label={t.accContrast}
          hint={t.accContrastHint}
          value={a.higherContrast}
          options={triOptions(t)}
          onChange={(higherContrast) => onChange({ accessibility: { higherContrast } })}
        />
      </Group>
      <Group title={t.groupMotionTime}>
        <SelectRow
          label={t.accReduceMotion}
          hint={t.accReduceMotionHint}
          value={a.reduceMotion}
          options={triOptions(t)}
          onChange={(reduceMotion) => onChange({ accessibility: { reduceMotion } })}
        />
        <ToggleRow
          label={t.accLongerNotices}
          hint={t.accLongerNoticesHint}
          checked={a.longerNotices}
          onChange={(longerNotices) => onChange({ accessibility: { longerNotices } })}
        />
        <Note>{t.accNoteSize}</Note>
        <Note>{t.accNoteKeys}</Note>
      </Group>
    </>
  );
}
