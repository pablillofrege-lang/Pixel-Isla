import type { GameStripBackground } from "./config";
import { Group } from "./controls";
import { AppRulesEditor } from "./editors";
import { ActionRow, CustomRow, SegRow, ToggleRow } from "./rows";
import type { SectionProps } from "./sectionProps";

export interface GamesSectionProps extends SectionProps {
  /** `null` while it is being looked up. */
  fpsAllowed: boolean | null;
  onAllowFps: () => void;
}

export function GamesSection({ texts: t, island, onChange, fpsAllowed, onAllowFps }: GamesSectionProps) {
  const g = island.games;
  const open = g.gamerOverlay;
  const show = (label: string, hint: string, key: "showFps" | "showFrametime" | "showCpu" | "showGpu" | "showRam" | "showNetwork" | "showUpload" | "showClock" | "showBars") => (
    <ToggleRow key={key} label={label} hint={hint} open={open} checked={g[key]}
      onChange={(value) => onChange({ games: { [key]: value } })} />
  );
  return (
    <>
      <Group title={t.groupWhileGame}>
        <ToggleRow label={t.islandHideFullscreen} hint={t.islandHideFullscreenHint} checked={island.hideInFullscreen}
          onChange={(hideInFullscreen) => onChange({ hideInFullscreen })} />
        <ToggleRow label={t.islandGamesOverlay} hint={t.islandGamesOverlayHint} checked={g.gamerOverlay}
          onChange={(gamerOverlay) => onChange({ games: { gamerOverlay } })} />
        <ToggleRow label={t.islandGamesEverywhere} hint={t.islandGamesEverywhereHint} checked={g.everywhere}
          onChange={(everywhere) => onChange({ games: { everywhere } })} />
        <ToggleRow label={t.islandGamesAnyFullscreen} hint={t.islandGamesAnyFullscreenHint} checked={g.anyFullscreen}
          onChange={(anyFullscreen) => onChange({ games: { anyFullscreen } })} />
        <ActionRow label={t.gameFpsCounter} hint={t.gameFpsCounterHint} button={fpsAllowed ? t.gameFpsAllowed : t.gameFpsAllow}
          disabled={fpsAllowed !== false} onClick={onAllowFps} />
      </Group>
      <Group title={t.groupOverlayShows}>
        {show("FPS", t.gameShowFpsHint, "showFps")}
        {show(t.gamesFrametime, t.gameShowFrametimeHint, "showFrametime")}
        {show("CPU", t.gameShowCpuHint, "showCpu")}
        {show("GPU", t.gameShowGpuHint, "showGpu")}
        {show("RAM", t.gameShowRamHint, "showRam")}
        {show(t.gamesNetwork, t.gameShowNetworkHint, "showNetwork")}
        {show(t.gamesUpload, t.gameShowUploadHint, "showUpload")}
        {show(t.gamesClock, t.gameShowClockHint, "showClock")}
        {show(t.gamesBars, t.gameShowBarsHint, "showBars")}
        <SegRow<GameStripBackground>
          label={t.islandGamesBackground}
          hint={t.islandGamesBackgroundHint}
          open={open}
          value={g.background}
          options={[
            { value: "black", label: t.gameBgBlack },
            { value: "glass", label: t.gameBgGlass },
            { value: "none", label: t.gameBgNone },
          ]}
          onChange={(background) => onChange({ games: { background } })}
        />
      </Group>
      <Group title={t.groupAppRules}>
        <CustomRow label={t.islandGamesRules} hint={t.islandGamesRulesHint} stacked>
          <AppRulesEditor texts={t} rules={g.appRules} onChange={(appRules) => onChange({ games: { appRules } })} />
        </CustomRow>
      </Group>
    </>
  );
}
