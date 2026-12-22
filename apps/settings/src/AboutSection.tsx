import { useEffect, useRef, useState } from "react";
import { type ProcessStats, processStats } from "./config";
import { Group, Row } from "./controls";
import type { Texts } from "./i18n";
import { ActionRow, Note } from "./rows";

/** Megabytes with a decimal comma or point, as the language writes numbers. */
export function formatMegabytes(bytes: number, language: string): string {
  return `${(bytes / 1048576).toLocaleString(language, { minimumFractionDigits: 1, maximumFractionDigits: 1 })} MB`;
}

export function formatCpu(percent: number, language: string): string {
  return `${percent.toLocaleString(language, { minimumFractionDigits: 1, maximumFractionDigits: 1 })} %`;
}

/** Live memory and CPU of Pixel Isla with this window open, and the button that copies it as a picture. */
export function Meter({ texts: t, language }: { texts: Texts; language: string }) {
  const [stats, setStats] = useState<ProcessStats | null>(null);
  const [copied, setCopied] = useState(false);
  const alive = useRef(true);
  useEffect(() => {
    alive.current = true;
    const read = () => processStats().then((next) => alive.current && setStats(next)).catch(() => { });
    void read();
    const id = window.setInterval(read, 2000);
    return () => { alive.current = false; window.clearInterval(id); };
  }, []);
  const line = stats ? `${t.aboutNow} ${formatMegabytes(stats.memoryBytes, language)} · ${formatCpu(stats.cpuPercent, language)} ${t.aboutOfCpu}` : t.aboutMeasuring;
  const copy = () => {
    const canvas = document.createElement("canvas");
    canvas.width = 640;
    canvas.height = 120;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    ctx.fillStyle = "#0b0b0b";
    ctx.fillRect(0, 0, 640, 120);
    ctx.fillStyle = "#f4f3ef";
    ctx.font = "700 24px Segoe UI, sans-serif";
    ctx.fillText(line, 24, 56);
    ctx.fillStyle = "#a6a5a1";
    ctx.font = "14px Segoe UI, sans-serif";
    ctx.fillText(t.aboutMeasuredNote, 24, 90);
    canvas.toBlob((blob) => {
      if (!blob) return;
      navigator.clipboard.write([new ClipboardItem({ "image/png": blob })])
        .then(() => { setCopied(true); window.setTimeout(() => setCopied(false), 2000); })
        .catch(() => { });
    });
  };
  return (
    <Row label={line} hint={t.aboutMeasuredNote}>
      <button type="button" className="push" onClick={copy}>{copied ? t.aboutCopied : t.aboutCopyImage}</button>
    </Row>
  );
}

export interface AboutSectionProps {
  texts: Texts;
  version: string;
  language: string;
  /** What the last report said: its path or the failure. */
  reportMessage: string | null;
  onReport: () => void;
}

export function AboutSection({ texts: t, version, language, reportMessage, onReport }: AboutSectionProps) {
  return (
    <>
      <Group title={t.groupAbout}>
        <Row label={`Pixel Isla ${version}`} hint={t.aboutNotAffiliated}>
          <span className="row-value">{t.aboutLicenseValue}</span>
        </Row>
      </Group>
      <Group title={t.groupFeedback}>
        <ActionRow label={t.aboutWrong} hint={t.aboutWrongHint} button={t.aboutSaveReport} onClick={onReport} />
        {reportMessage ? <Note>{reportMessage}</Note> : null}
      </Group>
      <Group title={t.groupResources}>
        <Meter texts={t} language={language} />
      </Group>
    </>
  );
}

