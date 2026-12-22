import { isPort } from "./config";
import { Group } from "./controls";
import { Note, SaveRow, ToggleRow } from "./rows";
import type { SectionProps } from "./sectionProps";

export function ToolsSection({ texts: t, island, onChange }: SectionProps) {
  const port = island.api.port;
  return (
    <>
      <Group title={t.groupVideoPhoto}>
        <SaveRow label={t.toolExportFolders} hint={t.toolExportFoldersHint}
          field={{ label: t.toolExportFolders, value: island.tools.exportFolders, button: t.save, maxLength: 600,
            onSave: (exportFolders) => onChange({ tools: { exportFolders } }) }} />
        <ToggleRow label={t.toolNightLight} hint={t.toolNightLightHint} checked={island.tools.nightLightWarning}
          onChange={(nightLightWarning) => onChange({ tools: { nightLightWarning } })} />
        <ToggleRow label={t.islandShelfMediaInfo} hint={t.islandShelfMediaInfoHint} checked={island.shelf.mediaInfoOnDrop}
          onChange={(mediaInfoOnDrop) => onChange({ shelf: { mediaInfoOnDrop } })} />
        <Note>{t.toolColorPickerNote.replace("{keys}", island.hotkeys.colorPick || t.keyUnassigned)}</Note>
      </Group>
      <Group title={t.groupScripts}>
        <ToggleRow label={t.islandApi} hint={t.islandApiHint} checked={island.api.enabled}
          onChange={(enabled) => onChange({ api: { enabled } })} />
        <SaveRow label={t.islandApiPort} open={island.api.enabled}
          field={{ label: t.islandApiPort, value: port, number: true, mono: true, button: t.save, maxLength: 5,
            validate: isPort, invalidText: t.islandApiPortInvalid, onSave: (text) => onChange({ api: { port: Number(text) } }) }} />
        <p className="group-note row-hint api-example">
          <code dir="ltr">{`curl "http://127.0.0.1:${port}/notify?title=Build&body=failed"`}</code>
          <code dir="ltr">{`curl "http://127.0.0.1:${port}/tile?id=ci&title=main&value=passing&state=ok"`}</code>
          <code dir="ltr">pixel-isla.exe --tile ci main passing</code>
          <code dir="ltr">{`pixel-isla.exe --shelf C:\\renders\\final.mp4`}</code>
        </p>
      </Group>
    </>
  );
}
