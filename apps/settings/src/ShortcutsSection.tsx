import type { IslandHotkeys } from "./config";
import { Group } from "./controls";
import { HotkeyField, type HotkeyTexts } from "./HotkeyField";
import { CustomRow, Note } from "./rows";
import type { SectionProps } from "./sectionProps";

type ActionKey = Exclude<keyof IslandHotkeys, "launcherSlots">;

/** The 14 actions, in order. */
export const HOTKEY_ACTIONS: readonly ActionKey[] = [
  "toggle", "playPause", "timer", "hide", "micMute", "obsRecord", "obsStream", "nextOutput",
  "powerModes", "colorPick", "screenshot", "screenRecord", "newReminder", "chat",
];

export function ShortcutsSection({ texts: t, island, onChange }: SectionProps) {
  const texts: HotkeyTexts = { unassigned: t.keyUnassigned, listening: t.keyListening, save: t.save, invalid: t.islandHotkeyInvalid };
  const names: Record<ActionKey, string> = {
    toggle: t.keyToggle, playPause: t.keyPlayPause, timer: t.keyTimer, hide: t.keyHide, micMute: t.keyMicMute,
    obsRecord: t.keyObsRecord, obsStream: t.keyObsStream, nextOutput: t.keyNextOutput, powerModes: t.keyPowerModes,
    colorPick: t.keyColorPick, screenshot: t.keyScreenshot, screenRecord: t.keyScreenRecord,
    newReminder: t.keyNewReminder, chat: t.keyChat,
  };
  const slots = Array.from({ length: 6 }, (_, i) => island.hotkeys.launcherSlots[i] ?? "");
  return (
    <Group title={t.groupHotkeys}>
      <Note>{t.keysIntro}</Note>
      {HOTKEY_ACTIONS.map((action) => (
        <CustomRow key={action} label={names[action]}>
          <HotkeyField label={names[action]} value={island.hotkeys[action]} texts={texts}
            onSave={(chord) => onChange({ hotkeys: { [action]: chord } })} />
        </CustomRow>
      ))}
      {slots.map((chord, index) => (
        <CustomRow key={`slot${index}`} label={t.keySlot.replace("{n}", String(index + 1))}>
          <HotkeyField label={t.keySlot.replace("{n}", String(index + 1))} value={chord} texts={texts}
            onSave={(next) => {
              const launcherSlots = [...slots];
              launcherSlots[index] = next;
              onChange({ hotkeys: { launcherSlots } });
            }} />
        </CustomRow>
      ))}
    </Group>
  );
}
