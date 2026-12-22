import {
  isValidWebUrl,
  openTaskbarSettings,
  type AltTabStyle,
  type BarAppsMode,
  type BarBackground,
  type BarConfig,
  type BarPatch,
  type BarPosition,
  type BarSlideSpeed,
  type BarStyle,
  pickFile,
} from "./config";
import { Group, PreferenceInput, WebShortcutsEditor } from "./controls";
import type { Texts } from "./i18n";
import { ActionRow, CustomRow, Note, SegRow, SliderRow, ToggleRow } from "./rows";

export interface BarSectionProps {
  texts: Texts;
  bar: BarConfig;
  onChange: (patch: BarPatch) => void;
}

const fileName = (path: string) => path.split(/[\\/]/).pop() ?? path;

/** The taskbar section. */
export function BarSection({ texts: t, bar, onChange }: BarSectionProps) {
  const on = bar.enabled;
  const flag = (label: string, hint: string, key: keyof BarConfig & string, open: boolean | undefined = on) => (
    <ToggleRow
      key={key}
      label={label}
      hint={hint}
      open={open}
      checked={bar[key] as boolean}
      onChange={(value) => onChange({ [key]: value } as BarPatch)}
    />
  );
  const widget = (label: string, hint: string, key: keyof BarConfig["widgets"] & string) => (
    <ToggleRow
      key={key}
      label={label}
      hint={hint}
      open={on}
      checked={bar.widgets[key] as boolean}
      onChange={(value) => onChange({ widgets: { [key]: value } })}
    />
  );
  return (
    <>
      <Group title={t.barGroupTaskbar}>
        <ToggleRow label={t.barEnabled} hint={t.barEnabledHint} checked={bar.enabled}
          onChange={(enabled) => onChange({ enabled })} />
        <SegRow<BarStyle>
          label={t.barStyle}
          hint={t.barStyleHint}
          open={on}
          value={bar.style}
          options={[
            { value: "notch", label: t.barStyleNotch },
            { value: "floating", label: t.barStyleFloating },
          ]}
          onChange={(style) => onChange({ style })}
        />
        <SegRow<BarPosition>
          label={t.barPosition}
          hint={t.barPositionHint}
          open={on}
          value={bar.position}
          options={[
            { value: "bottom", label: t.barPositionBottom },
            { value: "left", label: t.barPositionLeft },
            { value: "right", label: t.barPositionRight },
          ]}
          onChange={(position) => onChange({ position })}
        />
        {flag(t.barAllScreens, t.barAllScreensHint, "allScreens")}
        <SegRow<BarAppsMode>
          label={t.barAppsMode}
          hint={t.barAppsModeHint}
          open={on && bar.allScreens}
          stacked
          value={bar.appsMode}
          options={[
            { value: "ownscreen", label: t.barAppsModeOwn },
            { value: "windows", label: t.barAppsModeWindows },
            { value: "all", label: t.barAppsModeAll },
          ]}
          onChange={(appsMode) => onChange({ appsMode, appsPerScreen: appsMode !== "all" })}
        />
        {flag(t.barHideWhenIdle, t.barHideWhenIdleHint, "hideWhenIdle")}
        {flag(t.barHideOverMaximized, t.barHideOverMaximizedHint, "hideOverMaximized")}
        <SegRow<BarSlideSpeed>
          label={t.barSlideSpeed}
          hint={t.barSlideSpeedHint}
          open={on}
          stacked
          value={bar.slideSpeed}
          options={[
            { value: "slow", label: t.barSlideSlow },
            { value: "normal", label: t.barSlideNormal },
            { value: "fast", label: t.barSlideFast },
            { value: "off", label: t.barSlideOff },
          ]}
          onChange={(slideSpeed) => onChange({ slideSpeed })}
        />
        {flag(t.barBatteryPercent, t.barBatteryPercentHint, "batteryPercent")}
        {flag(t.barLiquidOpen, t.barLiquidOpenHint, "liquidOpen")}
        {flag(t.barMinimal, t.barMinimalHint, "minimal")}
        {flag(t.barShowMusic, t.barShowMusicHint, "showMusic")}
        {flag(t.barShowTimer, t.barShowTimerHint, "showTimer")}
        {flag(t.barShowQuick, t.barShowQuickHint, "showQuick")}
        {flag(t.barShowClock, t.barShowClockHint, "showClock")}
        {flag(t.barShowBell, t.barShowBellHint, "showBell")}
        {flag(t.barPreviews, t.barPreviewsHint, "previews")}
        {flag(t.barOwnStart, t.barOwnStartHint, "ownStart")}
        {flag(t.barWinNumber, t.barWinNumberHint, "winNumber")}
        {flag(t.barInputLanguage, t.barInputLanguageHint, "inputLanguage")}
        {flag(t.barMagnifyEnabled, t.barMagnifyEnabledHint, "magnifyEnabled")}
        <SliderRow
          label={t.barMagnify}
          hint={t.barMagnifyHint}
          open={on && bar.magnifyEnabled}
          value={bar.magnify}
          min={100}
          max={200}
          unit="%"
          onChange={(magnify) => onChange({ magnify })}
        />
        <SegRow<BarBackground>
          label={t.barBackground}
          hint={t.barBackgroundHint}
          open={on}
          value={bar.background}
          options={[
            { value: "glass", label: t.barBackgroundGlass },
            { value: "transparent", label: t.barBackgroundTransparent },
            { value: "black", label: t.barBackgroundBlack },
          ]}
          onChange={(background) => onChange({ background })}
        />
        <SliderRow
          label={t.barScale}
          hint={t.barScaleHint}
          open={on}
          value={bar.scale}
          min={80}
          max={200}
          unit="%"
          onChange={(scale) => onChange({ scale })}
        />
      </Group>

      <Group title={t.barGroupWidgets}>
        <Note>{t.barWidgetsNote}</Note>
        {widget(t.barWidgetsSong, t.barWidgetsSongHint, "song")}
        {widget(t.barWidgetsLimits, t.barWidgetsLimitsHint, "limits")}
        {widget(t.barWidgetsGithub, t.barWidgetsGithubHint, "github")}
        <CustomRow label={t.barGithubName} hint={t.barGithubNameHint} open={on && bar.widgets.github}>
          <PreferenceInput
            label={t.barGithubName}
            placeholder={t.barGithubNamePlaceholder}
            value={bar.widgets.githubName}
            onChange={(githubName) => onChange({ widgets: { githubName } })}
          />
        </CustomRow>
        {widget(t.barWidgetsDevices, t.barWidgetsDevicesHint, "devicesBattery")}
        {widget(t.barWidgetsGif, t.barWidgetsGifHint, "gif")}
        <ActionRow
          label={t.barGifFile}
          hint={t.barGifFileHint}
          open={on && bar.widgets.gif}
          button={t.barGifPick}
          status={bar.widgets.gifFile ? fileName(bar.widgets.gifFile) : t.barGifDefault}
          onClick={() => {
            pickFile("gif", t.barGifPickTitle)
              .then((path) => path && onChange({ widgets: { gifFile: path } }))
              .catch(() => { });
          }}
        />
        {bar.widgets.gifFile ? (
          <ActionRow label={t.barGifReset} open={on && bar.widgets.gif} button={t.barGifUseDefault}
            onClick={() => onChange({ widgets: { gifFile: "" } })} />
        ) : null}
        {widget(t.barWidgetsFollowers, t.barWidgetsFollowersHint, "followers")}
        <CustomRow label={t.barFollowersAccount} hint={t.barFollowersAccountHint} open={on && bar.widgets.followers}>
          <PreferenceInput
            label={t.barFollowersAccount}
            placeholder="github:usuario"
            value={bar.widgets.followersAccount}
            onChange={(followersAccount) => onChange({ widgets: { followersAccount } })}
          />
        </CustomRow>
        {widget(t.barWidgetsViews, t.barWidgetsViewsHint, "views")}
        <CustomRow label={t.barViewsAccount} hint={t.barViewsAccountHint} open={on && bar.widgets.views}>
          <PreferenceInput
            label={t.barViewsAccount}
            placeholder="youtube:@canal"
            value={bar.widgets.viewsAccount}
            onChange={(viewsAccount) => onChange({ widgets: { viewsAccount } })}
          />
        </CustomRow>
        <CustomRow label={t.barYoutubeKey} hint={t.barYoutubeKeyHint}
          open={on && (bar.widgets.followers || bar.widgets.views)}>
          <PreferenceInput
            label={t.barYoutubeKey}
            placeholder="AIza…"
            mono
            value={bar.widgets.youtubeApiKey}
            onChange={(youtubeApiKey) => onChange({ widgets: { youtubeApiKey } })}
          />
        </CustomRow>
        {widget(t.barWidgetsMic, t.barWidgetsMicHint, "microphone")}
        {widget(t.barWidgetsStorage, t.barWidgetsStorageHint, "storage")}
        {widget(t.barWidgetsTrash, t.barWidgetsTrashHint, "trash")}
        {widget(t.barWidgetsWeather, t.barWidgetsWeatherHint, "weather")}
        <CustomRow label={t.barWidgetsCity} hint={t.barWidgetsCityHint} open={on && bar.widgets.weather}>
          <PreferenceInput
            label={t.barWidgetsCity}
            placeholder={t.barWidgetsCityPlaceholder}
            value={bar.widgets.weatherCity}
            onChange={(weatherCity) => onChange({ widgets: { weatherCity } })}
          />
        </CustomRow>
        <CustomRow label={t.barWidgetsWebs} hint={t.barWidgetsWebsHint} open={on} stacked>
          <WebShortcutsEditor
            items={bar.widgets.webs}
            namePlaceholder={t.barWidgetsWebName}
            urlPlaceholder={t.barWidgetsWebUrl}
            addLabel={t.barWidgetsWebAdd}
            removeLabel={t.barWidgetsWebRemove}
            invalidUrlMessage={t.barWidgetsWebUrlInvalid}
            validateUrl={isValidWebUrl}
            onChange={(webs) => onChange({ widgets: { webs } })}
          />
        </CustomRow>
      </Group>

      <Group title={t.barGroupAltTab}>
        <ToggleRow label={t.barAltTab} hint={t.barAltTabHint} checked={bar.altTabAnimation}
          onChange={(altTabAnimation) => onChange({ altTabAnimation })} />
        <SegRow<AltTabStyle>
          label={t.barAltTabStyle}
          hint={t.barAltTabStyleHint}
          open={bar.altTabAnimation}
          value={bar.altTabStyle}
          options={[
            { value: "ring", label: t.barAltTabRing },
            { value: "fan", label: t.barAltTabFan },
            { value: "flip3d", label: t.barAltTabFlip },
          ]}
          onChange={(altTabStyle) => onChange({ altTabStyle })}
        />
      </Group>

      <Group title={t.barGroupTray}>
        <ToggleRow label={t.barAllTrayIcons} hint={t.barAllTrayIconsHint} open={on} checked={bar.allTrayIcons}
          onChange={(allTrayIcons) => onChange({ allTrayIcons })} />
        <ActionRow label={t.barChooseTrayIcons} hint={t.barChooseTrayIconsHint} open={on}
          button={t.barOpenWindowsSettings} onClick={() => { void openTaskbarSettings(); }} />
      </Group>

      <Group title={t.barGroupWindowsTaskbar}>
        <ToggleRow label={t.barHideWindowsTaskbar} hint={t.barHideWindowsTaskbarHint} checked={bar.hideWindowsTaskbar}
          onChange={(hideWindowsTaskbar) => onChange({ hideWindowsTaskbar })} />
        <ToggleRow label={t.barAutoHideOnSide} hint={t.barAutoHideOnSideHint} open={bar.hideWindowsTaskbar} checked={bar.autoHideOnSide}
          onChange={(autoHideOnSide) => onChange({ autoHideOnSide })} />
      </Group>
    </>
  );
}
