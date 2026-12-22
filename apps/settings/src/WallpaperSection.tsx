import { type Screen, pickFile } from "./config";
import { Group } from "./controls";
import { ActionRow, SliderRow, ToggleRow } from "./rows";
import type { SectionProps } from "./sectionProps";

const fileName = (path: string) => path.split(/[\\/]/).pop() ?? path;

export function WallpaperSection({ texts: t, island, onChange, screens }: SectionProps & { screens: readonly Screen[] }) {
  const w = island.liveWallpaper;
  const open = w.enabled;
  const pick = (screen: string | null) => {
    pickFile("video", t.wallPickTitle).then((path) => {
      if (!path) return;
      if (screen === null) onChange({ liveWallpaper: { file: path } });
      else {
        const rest = w.screens.filter((item) => item.monitor !== screen);
        onChange({ liveWallpaper: { screens: [...rest, { monitor: screen, file: path }] } });
      }
    }).catch(() => { });
  };
  return (
    <>
      <Group title={t.groupLiveWallpaper}>
        <ToggleRow label={t.islandLiveWallpaper} hint={t.islandLiveWallpaperHint} checked={w.enabled}
          onChange={(enabled) => onChange({ liveWallpaper: { enabled } })} />
        <ActionRow label={t.wallVideo} hint={t.wallVideoHint} button={t.wallPick}
          status={w.file ? fileName(w.file) : t.wallNone} onClick={() => pick(null)} />
        <p className="group-note row-hint">{!w.enabled ? t.wallOff : w.file ? t.wallOn : t.wallNeedsVideo}</p>
      </Group>
      <Group title={t.groupEachScreen}>
        {screens.map((screen, index) => {
          const own = w.screens.find((item) => item.monitor === screen.id);
          return (
            <ActionRow
              key={screen.id}
              label={`${screen.name || `${t.islandMonitorScreen} ${index + 1}`}${index === 0 ? ` (${t.wallPrimary})` : ""}`}
              status={own ? fileName(own.file) : t.wallSameAbove}
              button={t.wallScreenPick}
              onClick={() => pick(screen.id)}
              disabled={!w.enabled}
            />
          );
        })}
        {screens.length === 0 ? <p className="group-note row-hint">{t.wallNoScreens}</p> : null}
        {w.screens.length > 0 ? (
          <ActionRow label={t.wallResetScreens} button={t.wallUseAbove} onClick={() => onChange({ liveWallpaper: { screens: [] } })} />
        ) : null}
      </Group>
      <Group title={t.groupColors}>
        <SliderRow label={t.wallHue} hint={t.wallHueHint} open={open} value={w.hue} min={-180} max={180} unit="°"
          onChange={(hue) => onChange({ liveWallpaper: { hue } })} />
        <SliderRow label={t.wallSaturation} hint={t.wallSaturationHint} open={open} value={w.saturation} min={0} max={200} unit="%"
          onChange={(saturation) => onChange({ liveWallpaper: { saturation } })} />
        <SliderRow label={t.wallBrightness} hint={t.wallBrightnessHint} open={open} value={w.brightness} min={-100} max={100} unit=""
          onChange={(brightness) => onChange({ liveWallpaper: { brightness } })} />
        <SliderRow label={t.wallContrast} hint={t.wallContrastHint} open={open} value={w.contrast} min={0} max={200} unit="%"
          onChange={(contrast) => onChange({ liveWallpaper: { contrast } })} />
        <ActionRow label={t.wallOriginal} hint={t.wallOriginalHint} open={open} button={t.wallResetColors}
          onClick={() => onChange({ liveWallpaper: { hue: 0, saturation: 100, brightness: 0, contrast: 100 } })} />
      </Group>
    </>
  );
}
