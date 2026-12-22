import type { Language } from "./config";
import { Group } from "./controls";
import { LANGUAGE_OPTIONS } from "./i18n";
import { ActionRow, CustomRow, Note, SaveField, SegRow, SelectRow, ToggleRow } from "./rows";
import type { SectionProps } from "./sectionProps";

export interface GeneralSectionProps extends SectionProps {
  language: Language;
  autostart: boolean;
  softwareRendering: boolean;
  profiles: readonly string[];
  /** The line under the backup rows: what was done or what failed. */
  message: string | null;
  confirmingReset: boolean;
  onLanguage: (language: Language) => void;
  onAutostart: (enabled: boolean) => void;
  onSoftwareRendering: (enabled: boolean) => void;
  onRules: () => void;
  onSaveProfile: (name: string) => void;
  onLoadProfile: (name: string) => void;
  onDeleteProfile: (name: string) => void;
  onBackupSave: () => void;
  onBackupRestore: () => void;
  onReset: () => void;
}

export function GeneralSection(props: GeneralSectionProps) {
  const { texts: t, island, onChange } = props;
  return (
    <>
      <Group title={t.groupLanguage}>
        <SelectRow<Language>
          label={t.language}
          hint={t.languageHint}
          value={props.language}
          options={[{ value: "auto", label: t.languageAuto }, ...LANGUAGE_OPTIONS]}
          onChange={props.onLanguage}
        />
      </Group>
      <Group title={t.groupGeneral}>
        <ToggleRow label={t.autostart} hint={t.autostartHint} checked={props.autostart} onChange={props.onAutostart} />
        <ToggleRow label={t.islandSlim} hint={t.islandSlimHint} checked={island.slimWhenCovered}
          onChange={(slimWhenCovered) => onChange({ slimWhenCovered })} />
        <ActionRow label={t.genAppRules} hint={t.genAppRulesHint} button={t.genOpen} onClick={props.onRules} />
        <SegRow<"last" | "music">
          label={t.islandOpenOn}
          hint={t.islandOpenOnHint}
          value={island.openOn}
          options={[
            { value: "last", label: t.islandOpenOnLast },
            { value: "music", label: t.islandOpenOnMusic },
          ]}
          onChange={(openOn) => onChange({ openOn })}
        />
        <ToggleRow label={t.genSoftware} hint={t.genSoftwareHint} checked={props.softwareRendering} onChange={props.onSoftwareRendering} />
      </Group>
      <Group title={t.groupProfiles}>
        <CustomRow label={t.genProfileSave} hint={t.genProfileSaveHint}>
          <SaveField label={t.genProfileSave} value="" clear button={t.save} maxLength={40} onSave={props.onSaveProfile} />
        </CustomRow>
        {props.profiles.map((name) => (
          <CustomRow key={name} label={name}>
            <div className="agent-link">
              <button type="button" className="push" onClick={() => props.onLoadProfile(name)}>{t.genProfileLoad}</button>
              <button type="button" className="push" aria-label={`${t.editorRemove} ${name}`} onClick={() => props.onDeleteProfile(name)}>{t.editorRemove}</button>
            </div>
          </CustomRow>
        ))}
      </Group>
      <Group title={t.groupBackup}>
        <ActionRow label={t.genBackupSave} hint={t.genBackupSaveHint} button={t.genBackupSaveButton} onClick={props.onBackupSave} />
        <ActionRow label={t.genBackupRestore} hint={t.genBackupRestoreHint} button={t.genBackupRestoreButton} onClick={props.onBackupRestore} />
        {props.message ? <Note>{props.message}</Note> : null}
      </Group>
      <Group title={t.reset}>
        <ActionRow label={t.reset} hint={props.confirmingReset ? t.resetConfirmHint : t.resetHint}
          button={props.confirmingReset ? t.resetConfirm : t.resetButton} onClick={props.onReset} />
      </Group>
    </>
  );
}
