import { type IslandPosition, type IslandSpeed, type MediaSourceMode, type LyricsDrawerLook, type Screen, pickFile } from "./config";
import { Group } from "./controls";
import { AppList } from "./editors";
import { CustomRow, Note, SaveRow, SegRow, SliderRow, ToggleRow } from "./rows";
import { type SectionProps, splitList } from "./sectionProps";

export interface IslandSectionProps extends SectionProps {
  screens: readonly Screen[];
}

/** The id of the screen the island is on: `main`, `all` or a screen's own id. */
function monitorValue(island: SectionProps["island"]): string {
  return island.allMonitors ? "all" : island.monitor === "" ? "main" : island.monitor;
}

export function IslandSection({ texts: t, island, onChange, screens }: IslandSectionProps) {
  const sides = island.position === "left" || island.position === "right";
  const onSide = island.position === "leftedge" || island.position === "rightedge";
  const monitor = monitorValue(island);
  const monitorOptions = [
    { value: "main", label: t.islandMonitorMain },
    { value: "all", label: t.islandMonitorAll },
    ...screens.map((screen, index) => ({ value: screen.id, label: `${screen.name || `${t.islandMonitorScreen} ${index + 1}`}` })),
  ];
  return (
    <>
      <Group title={t.groupLocation}>
        <SegRow<IslandPosition>
          label={t.islandPosition}
          hint={t.islandPositionHint}
          stacked
          value={island.position}
          options={[
            { value: "left", label: t.positionLeft },
            { value: "center", label: t.positionCenter },
            { value: "right", label: t.positionRight },
            { value: "leftedge", label: t.positionLeftEdge },
            { value: "rightedge", label: t.positionRightEdge },
          ]}
          onChange={(position) => onChange({ position })}
        />
        <SliderRow
          label={t.islandEdgeMargin}
          hint={t.islandEdgeMarginHint}
          open={sides}
          value={island.edgeMargin}
          min={0}
          max={200}
          unit="px"
          onChange={(edgeMargin) => onChange({ edgeMargin })}
        />
        <SliderRow
          label={t.islandSidePosition}
          hint={t.islandSidePositionHint}
          open={onSide}
          value={island.sidePositionPercent}
          min={10}
          max={90}
          unit="%"
          onChange={(sidePositionPercent) => onChange({ sidePositionPercent })}
        />
        <SegRow<string>
          label={t.islandMonitor}
          hint={t.islandMonitorHint}
          stacked
          open={screens.length > 1}
          value={monitorOptions.some((option) => option.value === monitor) ? monitor : "main"}
          options={monitorOptions}
          onChange={(value) => onChange(
            value === "all" ? { allMonitors: true, monitor: "" }
              : value === "main" ? { allMonitors: false, monitor: "" }
                : { allMonitors: false, monitor: value },
          )}
        />
        <ToggleRow
          label={t.islandHiddenUntilHover}
          hint={t.islandHiddenUntilHoverHint}
          checked={island.hiddenUntilHover}
          onChange={(hiddenUntilHover) => onChange({ hiddenUntilHover })}
        />
        <SliderRow
          label={t.islandHoverDelay}
          hint={t.islandHoverDelayHint}
          value={island.hoverDelayMs}
          min={0}
          max={1000}
          unit="ms"
          onChange={(hoverDelayMs) => onChange({ hoverDelayMs })}
        />
        <ToggleRow
          label={t.islandReverseScroll}
          hint={t.islandReverseScrollHint}
          checked={island.reverseScroll}
          onChange={(reverseScroll) => onChange({ reverseScroll })}
        />
        <SegRow<IslandSpeed>
          label={t.islandSpeed}
          hint={t.islandSpeedHint}
          value={island.speed}
          options={[
            { value: "relaxed", label: t.islandSpeedRelaxed },
            { value: "normal", label: t.islandSpeedNormal },
            { value: "fast", label: t.islandSpeedFast },
          ]}
          onChange={(speed) => onChange({ speed })}
        />
      </Group>

      <Group title={t.groupHud}>
        <ToggleRow label={t.islandHudVolume} hint={t.islandHudVolumeHint} checked={island.hud.volume}
          onChange={(volume) => onChange({ hud: { volume } })} />
        <ToggleRow label={t.islandHudReplaceVolume} hint={t.islandHudReplaceVolumeHint} open={island.hud.volume}
          checked={island.hud.replaceVolumeFlyout} onChange={(replaceVolumeFlyout) => onChange({ hud: { replaceVolumeFlyout } })} />
        <ToggleRow label={t.islandHudBrightness} hint={t.islandHudBrightnessHint} checked={island.hud.brightness}
          onChange={(brightness) => onChange({ hud: { brightness } })} />
        <ToggleRow label={t.islandHudBattery} hint={t.islandHudBatteryHint} checked={island.hud.battery}
          onChange={(battery) => onChange({ hud: { battery } })} />
        <ToggleRow label={t.islandHudBluetooth} hint={t.islandHudBluetoothHint} checked={island.hud.bluetooth}
          onChange={(bluetooth) => onChange({ hud: { bluetooth } })} />
        <ToggleRow label={t.islandHudLockKeys} hint={t.islandHudLockKeysHint} checked={island.hud.lockKeys}
          onChange={(lockKeys) => onChange({ hud: { lockKeys } })} />
      </Group>

      <Group title={t.groupLive}>
        <ToggleRow label={t.islandHudDownloads} hint={t.islandHudDownloadsHint} checked={island.hud.downloads}
          onChange={(downloads) => onChange({ hud: { downloads } })} />
        <ToggleRow label={t.islandHudPrivacy} hint={t.islandHudPrivacyHint} checked={island.hud.privacyIndicator}
          onChange={(privacyIndicator) => onChange({ hud: { privacyIndicator } })} />
        <CustomRow label={t.islandIgnoreApps} hint={t.islandIgnoreAppsHint} open={island.hud.privacyIndicator} stacked>
          <AppList
            items={island.ignoreSensorApps}
            addLabel={t.islandIgnoreAdd}
            removeLabel={t.editorRemove}
            pickTitle={t.islandIgnoreAdd}
            pick={(title) => pickFile("app", title)}
            onChange={(ignoreSensorApps) => onChange({ ignoreSensorApps })}
          />
        </CustomRow>
        <Note>{t.islandIgnoreNote}</Note>
      </Group>

      <Group title={t.groupPlaying}>
        <ToggleRow label={t.islandShowLyrics} hint={t.islandShowLyricsHint} checked={island.music.showLyrics}
          onChange={(showLyrics) => onChange({ music: { showLyrics } })} />
        <ToggleRow label={t.islandTitleInPill} hint={t.islandTitleInPillHint} checked={island.music.titleInPill}
          onChange={(titleInPill) => onChange({ music: { titleInPill } })} />
        <ToggleRow label={t.islandSiteLogo} hint={t.islandSiteLogoHint} checked={island.music.siteLogo}
          onChange={(siteLogo) => onChange({ music: { siteLogo } })} />
        <SegRow<LyricsDrawerLook>
          label={t.islandLyricsLook}
          hint={t.islandLyricsLookHint}
          open={island.music.showLyrics}
          value={island.music.lyricsDrawerLook}
          options={[
            { value: "cover", label: t.lyricsPlate },
            { value: "plain", label: t.lyricsPlain },
          ]}
          onChange={(lyricsDrawerLook) => onChange({ music: { lyricsDrawerLook } })}
        />
        <SegRow<MediaSourceMode>
          label={t.islandMediaSourceMode}
          hint={t.islandMediaSourceModeHint}
          stacked
          value={island.music.mediaSourceMode}
          options={[
            { value: "all", label: t.mediaSourceAll },
            { value: "only", label: t.mediaSourceOnly },
            { value: "except", label: t.mediaSourceExcept },
          ]}
          onChange={(mediaSourceMode) => onChange({ music: { mediaSourceMode } })}
        />
        <SaveRow
          label={t.islandMediaApps}
          hint={t.islandMediaAppsHint}
          open={island.music.mediaSourceMode !== "all"}
          field={{
            label: t.islandMediaApps,
            value: island.music.mediaSourceApps.join(", "),
            placeholder: "spotify, chrome",
            button: t.save,
            maxLength: 300,
            onSave: (text) => onChange({ music: { mediaSourceApps: splitList(text) } }),
          }}
        />
        <Note>{t.islandLyricsNote}</Note>
      </Group>

      <Group title={t.groupBattery}>
        <ToggleRow label={t.islandHudBatteryEstimate} hint={t.islandHudBatteryEstimateHint} open={island.hud.battery}
          checked={island.hud.batteryEstimate} onChange={(batteryEstimate) => onChange({ hud: { batteryEstimate } })} />
      </Group>

      <Group title={t.groupExtras}>
        <ToggleRow label={t.islandMusic} hint={t.islandMusicHint} checked={island.music.enabled}
          onChange={(enabled) => onChange({ music: { enabled } })} />
        <ToggleRow label={t.islandVisualizer} hint={t.islandVisualizerHint} open={island.music.enabled} checked={island.music.visualizer}
          onChange={(visualizer) => onChange({ music: { visualizer } })} />
        <ToggleRow label={t.islandWidgetsEnabled} hint={t.islandWidgetsEnabledHint} checked={island.widgets.enabled}
          onChange={(enabled) => onChange({ widgets: { enabled } })} />
      </Group>

      <Group title={t.groupCaptures}>
        <ToggleRow label={t.islandHideFromCaptures} hint={t.islandHideFromCapturesHint} checked={island.hideFromCaptures}
          onChange={(hideFromCaptures) => onChange({ hideFromCaptures })} />
        <Note>{t.capturesGlassNote}</Note>
        <ToggleRow label={t.islandGlassInRecordings} hint={t.islandGlassInRecordingsHint} checked={island.glassInRecordings}
          onChange={(glassInRecordings) => onChange({ glassInRecordings })} />
      </Group>
    </>
  );
}
