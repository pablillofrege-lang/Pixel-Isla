import { Group } from "./controls";
import { CustomRow, Note, SaveField, SaveRow, SliderRow, Swatches, ToggleRow } from "./rows";
import type { SectionProps } from "./sectionProps";
import { isPort } from "./config";

const BACKGROUNDS = ["#0B0B0C", "#1F1F22", "#0B1B33", "#1D1033", "#0D2418", "#FFFFFF"] as const;
const TEXT_COLORS = ["#F5F5F7", "#B8B8BE", "#FFE066", "#5DE6A8", "#000000"] as const;
const isHex = (text: string) => /^#[0-9a-fA-F]{6}$/.test(text);

export interface StreamingSectionProps extends SectionProps {
  /** `null` while it is being looked up. */
  obsFound: boolean | null;
}

export function StreamingSection({ texts: t, island, onChange, obsFound }: StreamingSectionProps) {
  const s = island.streaming;
  const obs = s.obsEnabled;
  const manual = obs && !s.obsAuto;
  const upper = (value: string) => value.toUpperCase();
  return (
    <>
      <Group title={t.groupLiveNow}>
        <ToggleRow label={t.islandHideFromCaptures} hint={t.islandHideFromCapturesHint} checked={island.hideFromCaptures}
          onChange={(hideFromCaptures) => onChange({ hideFromCaptures })} />
        <Note>{t.capturesGlassNote}</Note>
        <ToggleRow label={t.islandGlassInRecordings} hint={t.islandGlassInRecordingsHint} checked={island.glassInRecordings}
          onChange={(glassInRecordings) => onChange({ glassInRecordings })} />
      </Group>

      <Group title={t.groupObs}>
        <ToggleRow label={t.islandObsEnabled} hint={t.islandObsEnabledHint} checked={obs}
          onChange={(obsEnabled) => onChange({ streaming: { obsEnabled } })} />
        <CustomRow label={t.strObsHere} hint={obsFound === false ? t.strObsMissing : t.strObsFound} open={obs}>
          <span className="status-chip" data-state={obsFound === null ? "wait" : obsFound ? "ok" : "warn"}>
            <i aria-hidden="true" />{obsFound === null ? "…" : obsFound ? t.strObsInstalled : t.strObsNotFound}
          </span>
        </CustomRow>
        <ToggleRow label={t.strObsAuto} hint={t.strObsAutoHint} open={obs} checked={s.obsAuto}
          onChange={(obsAuto) => onChange({ streaming: { obsAuto } })} />
        <SaveRow label={t.strObsPort} hint={t.strObsPortHint} open={manual}
          field={{ label: t.strObsPort, value: s.obsPort, number: true, mono: true, button: t.save, maxLength: 5,
            validate: isPort, invalidText: t.islandApiPortInvalid, onSave: (text) => onChange({ streaming: { obsPort: Number(text) } }) }} />
        <SaveRow label={t.strObsPassword} hint={t.strObsPasswordHint} open={manual}
          field={{ label: t.strObsPassword, value: s.obsPassword, button: t.save, maxLength: 128,
            onSave: (obsPassword) => onChange({ streaming: { obsPassword } }) }} />
      </Group>

      <Group title={t.groupChat}>
        <ToggleRow label={t.islandChatOverlay} hint={t.islandChatOverlayHint} checked={s.chatOverlay}
          onChange={(chatOverlay) => onChange({ streaming: { chatOverlay } })} />
        <SaveRow label={t.strTwitch} hint={t.strTwitchHint}
          field={{ label: t.strTwitch, value: s.chatTwitch, button: t.save, maxLength: 200,
            onSave: (chatTwitch) => onChange({ streaming: { chatTwitch } }) }} />
        <SaveRow label={t.strYouTube} hint={t.strYouTubeHint}
          field={{ label: t.strYouTube, value: s.chatYouTube, button: t.save, maxLength: 200,
            onSave: (chatYouTube) => onChange({ streaming: { chatYouTube } }) }} />
        <ToggleRow label={t.strPopups} hint={t.strPopupsHint} checked={s.chatPopups}
          onChange={(chatPopups) => onChange({ streaming: { chatPopups } })} />
        <CustomRow label={t.strBackground} hint={t.strBackgroundHint} stacked>
          <div className="swatch-line">
            <Swatches<string> label={t.strBackground} value={upper(s.chatBackground)} perLine={6}
              options={BACKGROUNDS.map((color) => ({ value: color, label: color, color }))}
              onChange={(chatBackground) => onChange({ streaming: { chatBackground } })} />
            <SaveField label={t.strBackgroundHex} value={upper(s.chatBackground)} mono button={t.save} maxLength={7}
              validate={isHex} invalidText={t.strHexInvalid}
              onSave={(chatBackground) => onChange({ streaming: { chatBackground: upper(chatBackground) } })} />
          </div>
        </CustomRow>
        <SliderRow label={t.strOpacity} hint={t.strOpacityHint} value={s.chatOpacity} min={0} max={100} unit="%"
          onChange={(chatOpacity) => onChange({ streaming: { chatOpacity } })} />
        <CustomRow label={t.strTextColor} hint={t.strTextColorHint} stacked>
          <div className="swatch-line">
            <Swatches<string> label={t.strTextColor} value={upper(s.chatTextColor)} perLine={5}
              options={TEXT_COLORS.map((color) => ({ value: color, label: color, color }))}
              onChange={(chatTextColor) => onChange({ streaming: { chatTextColor } })} />
            <SaveField label={t.strTextColorHex} value={upper(s.chatTextColor)} mono button={t.save} maxLength={7}
              validate={isHex} invalidText={t.strHexInvalid}
              onSave={(chatTextColor) => onChange({ streaming: { chatTextColor: upper(chatTextColor) } })} />
          </div>
        </CustomRow>
        <SliderRow label={t.strTextSize} value={s.chatTextSize} min={10} max={24} unit="pt"
          onChange={(chatTextSize) => onChange({ streaming: { chatTextSize } })} />
        <Note>{t.strTikTokNote}</Note>
      </Group>
    </>
  );
}
