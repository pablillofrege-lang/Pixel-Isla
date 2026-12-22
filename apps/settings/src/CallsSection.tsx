import { Group } from "./controls";
import { ToggleRow } from "./rows";
import type { SectionProps } from "./sectionProps";

export function CallsSection({ texts: t, island, onChange }: SectionProps) {
  const c = island.calls;
  return (
    <Group title={t.groupCalls}>
      <ToggleRow label={t.islandCallsTimer} hint={t.islandCallsTimerHint} checked={c.callTimer}
        onChange={(callTimer) => onChange({ calls: { callTimer } })} />
      <ToggleRow label={t.islandHudMic} hint={t.islandHudMicHint} checked={island.hud.microphone}
        onChange={(microphone) => onChange({ hud: { microphone } })} />
      <ToggleRow label={t.islandCallsEnabled} hint={t.islandCallsEnabledHint} checked={c.enabled}
        onChange={(enabled) => onChange({ calls: { enabled } })} />
      <ToggleRow label={t.islandCallsMeeting} hint={t.islandCallsMeetingHint} open={c.enabled} checked={c.meetingCountdown}
        onChange={(meetingCountdown) => onChange({ calls: { meetingCountdown } })} />
      <ToggleRow label={t.islandCallsCamera} hint={t.islandCallsCameraHint} open={c.enabled} checked={c.cameraEnabled}
        onChange={(cameraEnabled) => onChange({ calls: { cameraEnabled } })} />
    </Group>
  );
}
