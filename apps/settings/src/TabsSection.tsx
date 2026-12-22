import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { type PowerRowMode, openNotificationSettings, pickFile, pickFolder, saveSnippets, snippetSaves } from "./config";
import { Group } from "./controls";
import { WebPinsEditor } from "./editors";
import type { Texts } from "./i18n";
import { ActionRow, CustomRow, Note, SaveField, SaveRow, SegRow, SliderRow, ToggleRow } from "./rows";
import type { SectionProps } from "./sectionProps";

const isCount = (min: number, max: number) => (text: string) => /^\d+$/.test(text) && Number(text) >= min && Number(text) <= max;
const isStoreUrl = (text: string) => /^https:\/\/(chromewebstore\.google\.com|chrome\.google\.com\/webstore)\/\S+/i.test(text);

/** The snippets the user pastes again and again; they are saved encrypted by the native side. */
function Snippets({ texts: t }: { texts: Texts }) {
  const [snippets, setSnippets] = useState<string[]>(snippetSaves.unsaved ?? []);
  const [unsaved, setUnsaved] = useState(false);
  const settled = () => setUnsaved(snippetSaves.unsaved !== null);
  useEffect(() => {
    // What could not be saved before is still here to try again.
    if (snippetSaves.unsaved) {
      void snippetSaves.last.then(settled);
      return;
    }
    invoke<string[]>("get_snippets").then((list) => setSnippets(Array.isArray(list) ? list : [])).catch(() => { });
  }, []);
  const save = (next: string[]) => {
    setSnippets(next);
    void saveSnippets(next).then(settled);
  };
  return (
    <div className="card-note">
      <p className="row-hint">{t.tabSnippetsHint}</p>
      {snippets.map((snippet, index) => (
        <div key={`${index}-${snippet.slice(0, 12)}`} className="webs-item">
          <span className="webs-item-name" dir="auto">{snippet}</span>
          <button type="button" className="webs-remove" aria-label={t.editorRemove} onClick={() => save(snippets.filter((_, i) => i !== index))}>
            {t.editorRemove}
          </button>
        </div>
      ))}
      <SaveField label={t.tabSnippetAdd} value="" clear button={t.tabSnippetAdd} placeholder={t.tabSnippetPlaceholder}
        onSave={(text) => { if (!snippets.includes(text)) save([...snippets, text]); }} />
      {unsaved ? (
        <div className="save-alert is-inline" role="alert">
          <p>{t.snippetsError}</p>
          <button type="button" className="push" onClick={() => save(snippets)}>{t.saveRetry}</button>
        </div>
      ) : null}
    </div>
  );
}

interface StartApp { name: string; path: string }

/** Six launcher spaces: the app of each, chosen from a picker. */
function LauncherSlot({ texts: t, index, app, onChange }: { texts: Texts; index: number; app: string; onChange: (app: string) => void }) {
  const [apps, setApps] = useState<StartApp[]>([]);
  useEffect(() => {
    invoke<StartApp[]>("list_start_menu_apps").then((list) => setApps(Array.isArray(list) ? list : [])).catch(() => { });
  }, []);
  const known = apps.find((entry) => entry.path === app);
  const name = app === "" ? t.tabSlotEmpty : (known?.name ?? app.split(/[\\/]/).pop() ?? app);
  return (
    <div className="agent-link">
      <span className="row-hint" dir="auto">{name}</span>
      {app !== "" ? <button type="button" className="push" aria-label={`${t.tabSlotClear} ${index + 1}`} onClick={() => onChange("")}>×</button> : null}
      <button type="button" className="push" onClick={() => { pickFile("app", t.tabSlotPick).then((path) => path && onChange(path)).catch(() => { }); }}>
        {t.tabSlotPick}
      </button>
    </div>
  );
}

export function TabsSection({ texts: t, island, onChange }: SectionProps) {
  const n = island.notifications;
  const clip = island.clipboard;
  return (
    <>
      <Group title={t.groupNotifications}>
        <ToggleRow label={t.islandNotifications} hint={t.islandNotificationsHint} checked={n.enabled}
          onChange={(enabled) => onChange({ notifications: { enabled } })} />
        <SliderRow label={t.islandNotificationSeconds} hint={t.islandNotificationSecondsHint} open={n.enabled}
          value={n.seconds} min={1} max={30} unit="s" onChange={(seconds) => onChange({ notifications: { seconds } })} />
        <ActionRow label={t.tabOnlyInIsland} hint={t.tabOnlyInIslandHint} open={n.enabled} stacked={false}
          button={t.barOpenWindowsSettings} onClick={() => { void openNotificationSettings(); }} />
        <ToggleRow label={t.islandNotificationsPanel} hint={t.islandNotificationsPanelHint} checked={n.panel}
          onChange={(panel) => onChange({ notifications: { panel } })} />
        <ToggleRow label={t.islandNotificationClockTime} hint={t.islandNotificationClockTimeHint} open={n.panel} checked={n.clockTime}
          onChange={(clockTime) => onChange({ notifications: { clockTime } })} />
      </Group>

      <Group title={t.groupFilesClipboard}>
        <ToggleRow label={t.islandShelfEnabled} hint={t.islandShelfEnabledHint} checked={island.shelf.enabled}
          onChange={(enabled) => onChange({ shelf: { enabled } })} />
        <ToggleRow label={t.islandShelfCaptures} hint={t.islandShelfCapturesHint} open={island.shelf.enabled} checked={island.shelf.capturesToShelf}
          onChange={(capturesToShelf) => onChange({ shelf: { capturesToShelf } })} />
        <ToggleRow label={t.tabSendToPhone} hint={t.tabSendToPhoneHint} open={island.shelf.enabled} checked={island.shelf.sendToPhone}
          onChange={(sendToPhone) => onChange({ shelf: { sendToPhone } })} />
        <ToggleRow label={t.tabPhoneClipboard} hint={t.tabPhoneClipboardHint} open={island.shelf.enabled && island.shelf.sendToPhone}
          checked={island.shelf.phoneClipboard} onChange={(phoneClipboard) => onChange({ shelf: { phoneClipboard } })} />
        <ToggleRow label={t.islandClipboardEnabled} hint={t.islandClipboardEnabledHint} checked={clip.enabled}
          onChange={(enabled) => onChange({ clipboard: { enabled } })} />
        <ToggleRow label={t.islandHudCopied} hint={t.islandHudCopiedHint} open={clip.enabled} checked={island.hud.copied}
          onChange={(copied) => onChange({ hud: { copied } })} />
        <SegRow<"cards" | "list">
          label={t.islandClipboardList}
          hint={t.islandClipboardListHint}
          open={clip.enabled}
          value={clip.listView ? "list" : "cards"}
          options={[
            { value: "cards", label: t.islandClipboardCards },
            { value: "list", label: t.islandClipboardListOption },
          ]}
          onChange={(view) => onChange({ clipboard: { listView: view === "list" } })}
        />
        <SaveRow label={t.islandClipboardSize} hint={t.islandClipboardSizeHint} open={clip.enabled}
          field={{ label: t.islandClipboardSize, value: clip.historySize, number: true, mono: true, button: t.save, maxLength: 3,
            validate: isCount(5, 100), invalidText: t.rangeInvalid5to100,
            onSave: (text) => onChange({ clipboard: { historySize: Number(text) } }) }} />
        <SaveRow label={t.islandClipboardHours} hint={t.islandClipboardHoursHint} open={clip.enabled}
          field={{ label: t.islandClipboardHours, value: clip.keepHours, number: true, mono: true, button: t.save, maxLength: 3,
            validate: isCount(0, 720), invalidText: t.rangeInvalid0to720,
            onSave: (text) => onChange({ clipboard: { keepHours: Number(text) } }) }} />
      </Group>

      <Group title={t.groupSnippets}>
        <Snippets texts={t} />
      </Group>

      <Group title={t.groupControls}>
        <ToggleRow label={t.islandControlsEnabled} hint={t.islandControlsEnabledHint} checked={island.controls.enabled}
          onChange={(enabled) => onChange({ controls: { enabled } })} />
        <SegRow<PowerRowMode>
          label={t.islandControlsPowerRow}
          hint={t.islandControlsPowerRowHint}
          open={island.controls.enabled}
          stacked
          value={island.controls.powerRow}
          options={[
            { value: "auto", label: t.islandControlsPowerAuto },
            { value: "modes", label: t.islandControlsPowerModes },
            { value: "plans", label: t.islandControlsPowerPlans },
          ]}
          onChange={(powerRow) => onChange({ controls: { powerRow } })}
        />
      </Group>

      <Group title={t.groupWeb}>
        <ToggleRow label={t.islandWebEnabled} hint={t.islandWebEnabledHint} checked={island.web.enabled}
          onChange={(enabled) => onChange({ web: { enabled } })} />
        <CustomRow label={t.islandWebPins} hint={t.islandWebPinsHint} open={island.web.enabled} stacked>
          <WebPinsEditor texts={t} pins={island.web.pins} onChange={(pins) => onChange({ web: { pins } })} />
        </CustomRow>
      </Group>

      <Group title={t.groupExtensions}>
        <CustomRow label={t.tabExtAdd} hint={t.tabExtAddHint} stacked>
          <SaveField label={t.tabExtAdd} value="" clear button={t.editorAdd} placeholder="https://chromewebstore.google.com/…"
            validate={isStoreUrl} invalidText={t.tabExtInvalid}
            onSave={(text) => { if (!island.web.extensions.includes(text)) onChange({ web: { extensions: [...island.web.extensions, text] } }); }} />
          {island.web.extensions.map((url) => (
            <div key={url} className="webs-item">
              <span className="webs-item-url" dir="ltr">{url}</span>
              <button type="button" className="webs-remove" onClick={() => onChange({ web: { extensions: island.web.extensions.filter((item) => item !== url) } })}>{t.editorRemove}</button>
            </div>
          ))}
        </CustomRow>
        <ActionRow label={t.tabExtFolder} hint={t.tabExtFolderHint} button={t.tabExtFolderButton}
          onClick={() => {
            pickFolder(t.tabExtFolderButton).then((folder) => {
              if (folder && !island.web.extensionFolders.includes(folder)) onChange({ web: { extensionFolders: [...island.web.extensionFolders, folder] } });
            }).catch(() => { });
          }} />
        {island.web.extensionFolders.map((folder) => (
          <div key={folder} className="webs-item">
            <span className="webs-item-url" dir="ltr">{folder}</span>
            <button type="button" className="webs-remove" onClick={() => onChange({ web: { extensionFolders: island.web.extensionFolders.filter((item) => item !== folder) } })}>{t.editorRemove}</button>
          </div>
        ))}
      </Group>

      <Group title={t.groupLauncher}>
        <ToggleRow label={t.islandLauncherEnabled} hint={t.islandLauncherEnabledHint} checked={island.launcher.enabled}
          onChange={(enabled) => onChange({ launcher: { enabled } })} />
        <ToggleRow label={t.islandLauncherRecordMic} hint={t.islandLauncherRecordMicHint} open={island.launcher.enabled}
          checked={island.launcher.recordMicrophone} onChange={(recordMicrophone) => onChange({ launcher: { recordMicrophone } })} />
        <ToggleRow label={t.islandLauncherRecordPc} hint={t.islandLauncherRecordPcHint} open={island.launcher.enabled}
          checked={island.launcher.recordPcSound} onChange={(recordPcSound) => onChange({ launcher: { recordPcSound } })} />
        <Note>{t.tabSlotsNote}</Note>
        {Array.from({ length: 6 }, (_, index) => (
          <CustomRow key={index} label={`${t.tabSlot} ${index + 1}`} open={island.launcher.enabled}>
            <LauncherSlot texts={t} index={index} app={island.launcher.apps[index] ?? ""}
              onChange={(app) => {
                const apps = Array.from({ length: 6 }, (_, i) => island.launcher.apps[i] ?? "");
                apps[index] = app;
                onChange({ launcher: { apps } });
              }} />
          </CustomRow>
        ))}
      </Group>
    </>
  );
}
