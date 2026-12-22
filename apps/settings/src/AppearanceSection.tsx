import type {
  AccentColor, FontFamily, IslandIdle, IslandProgress, IslandShape, MotionMode, SurfaceTheme, VisualizerStyle,
} from "./config";
import { Group } from "./controls";
import { SegRow, SelectRow, SliderRow, SwatchRow } from "./rows";
import type { SectionProps } from "./sectionProps";

export const ACCENT_COLORS: Record<AccentColor, string> = {
  white: "#ffffff", winblue: "#0a84ff", blue: "#2f7bff", violet: "#b15cff", crimson: "#ff3b6b",
  orange: "#ff9f0a", green: "#32d74b", cyan: "#64d2ff", pink: "#ff7ab8", lavender: "#c4a5ff",
  peach: "#ffb085", lightpink: "#ffb8cd", red: "#ff453a",
};

export function AppearanceSection({ texts: t, island, onChange }: SectionProps) {
  return (
    <>
      <Group title={t.groupAppearance}>
        <SegRow<IslandShape>
          label={t.islandShape}
          hint={t.islandShapeHint}
          value={island.shape}
          options={[
            { value: "island", label: t.islandShapeIsland },
            { value: "notch", label: t.islandShapeNotch },
          ]}
          onChange={(shape) => onChange({ shape })}
        />
        <SliderRow
          label={t.islandTopGap}
          hint={t.islandTopGapHint}
          open={island.shape === "island"}
          value={island.topGap}
          min={0}
          max={40}
          unit="px"
          onChange={(topGap) => onChange({ topGap })}
        />
        <SelectRow<IslandIdle>
          label={t.islandIdle}
          hint={t.islandIdleHint}
          value={island.idle}
          options={[
            { value: "nothing", label: t.islandIdleNothing },
            { value: "clock", label: t.islandIdleClock },
            { value: "date", label: t.islandIdleDate },
            { value: "weather", label: t.islandIdleWeather },
            { value: "clockweather", label: t.islandIdleClockWeather },
            { value: "battery", label: t.islandIdleBattery },
            { value: "system", label: t.islandIdleSystem },
            { value: "nextevent", label: t.islandIdleNextEvent },
          ]}
          onChange={(idle) => onChange({ idle })}
        />
        <SliderRow
          label={t.islandSize}
          hint={t.islandSizeHint}
          value={island.sizePercent}
          min={70}
          max={150}
          unit="%"
          onChange={(sizePercent) => onChange({ sizePercent })}
        />
        <SliderRow
          label={t.islandOpenSize}
          hint={t.islandOpenSizeHint}
          value={island.openSizePercent}
          min={70}
          max={150}
          unit="%"
          onChange={(openSizePercent) => onChange({ openSizePercent })}
        />
        <SegRow<MotionMode>
          label={t.islandMotion}
          hint={t.islandMotionHint}
          stacked
          value={island.motion}
          options={[
            { value: "fluid", label: t.motionFluid },
            { value: "balanced", label: t.motionBalanced },
            { value: "batterysaver", label: t.motionBatterySaver },
          ]}
          onChange={(motion) => onChange({ motion })}
        />
        <SegRow<VisualizerStyle>
          label={t.islandVisualizerStyle}
          hint={t.islandVisualizerStyleHint}
          value={island.music.visualizerStyle}
          options={[
            { value: "pixels", label: t.visualizerPixels },
            { value: "bars", label: t.visualizerBars },
          ]}
          onChange={(visualizerStyle) => onChange({ music: { visualizerStyle } })}
        />
        <SegRow<FontFamily>
          label={t.islandFont}
          hint={t.islandFontHint}
          stacked
          value={island.font}
          options={[
            { value: "geist", label: "Geist" },
            { value: "inter", label: "Inter" },
            { value: "roboto", label: "Roboto" },
            { value: "notosans", label: "Noto Sans" },
            { value: "manrope", label: "Manrope" },
            { value: "nunito", label: "Nunito" },
          ]}
          onChange={(font) => onChange({ font })}
        />
        <SliderRow
          label={t.islandCornerRoundness}
          hint={t.islandCornerRoundnessHint}
          value={island.cornerRoundness}
          min={0}
          max={100}
          unit="%"
          onChange={(cornerRoundness) => onChange({ cornerRoundness })}
        />
        <SegRow<SurfaceTheme>
          label={t.islandSurface}
          hint={t.islandSurfaceHint}
          stacked
          value={island.surface}
          options={[
            { value: "black", label: t.surfaceBlack },
            { value: "pureblack", label: t.surfacePureBlack },
            { value: "purewhite", label: t.surfacePureWhite },
            { value: "graphite", label: t.surfaceGraphite },
            { value: "glass", label: t.surfaceGlass },
            { value: "acrylic", label: t.surfaceAcrylic },
            { value: "chroma", label: t.surfaceChroma },
            { value: "chromablack", label: t.surfaceChromaBlack },
            { value: "rose", label: t.surfaceRose },
            { value: "lavender", label: t.surfaceLavender },
            { value: "peach", label: t.surfacePeach },
            { value: "sakura", label: t.surfaceSakura },
            { value: "candyglass", label: t.surfaceCandyGlass },
            { value: "christmas", label: t.surfaceChristmas },
          ]}
          onChange={(surface) => onChange({ surface })}
        />
        <SwatchRow<AccentColor>
          label={t.islandAccent}
          hint={t.islandAccentHint}
          value={island.accent}
          perLine={8}
          options={([
            ["white", t.accentWhite], ["winblue", t.accentWinBlue], ["blue", t.accentBlue],
            ["violet", t.accentViolet], ["crimson", t.accentCrimson], ["orange", t.accentOrange],
            ["green", t.accentGreen], ["cyan", t.accentCyan], ["pink", t.accentPink],
            ["lavender", t.accentLavender], ["peach", t.accentPeach], ["lightpink", t.accentLightPink],
            ["red", t.accentRed],
          ] as const).map(([value, label]) => ({ value, label, color: ACCENT_COLORS[value] }))}
          onChange={(accent) => onChange({ accent })}
        />
      </Group>
      <Group title={t.groupMusicCard}>
        <SegRow<"album" | "plain">
          label={t.appMusicBackground}
          hint={t.appMusicBackgroundHint}
          value={island.music.albumColors ? "album" : "plain"}
          options={[
            { value: "album", label: t.appBackgroundAlbum },
            { value: "plain", label: t.appBackgroundPlain },
          ]}
          onChange={(value) => onChange({ music: { albumColors: value === "album" } })}
        />
        <SegRow<IslandProgress>
          label={t.islandProgress}
          hint={t.islandProgressHint}
          stacked
          value={island.music.progress}
          options={[
            { value: "wave", label: t.islandProgressWave },
            { value: "pixels", label: t.islandProgressPixels },
            { value: "comet", label: t.islandProgressComet },
            { value: "waveform", label: t.islandProgressWaveform },
            { value: "simple", label: t.islandProgressSimple },
            { value: "hearts", label: t.islandProgressHearts },
          ]}
          onChange={(progress) => onChange({ music: { progress } })}
        />
      </Group>
    </>
  );
}
