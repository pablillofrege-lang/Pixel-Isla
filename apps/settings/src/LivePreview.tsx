import { useEffect, useState, type CSSProperties, type ReactNode } from "react";
import type { AccentColor, FontFamily, IslandConfig, IslandIdle, SurfaceTheme } from "./config";
import type { Texts } from "./i18n";

interface Look {
  /** Card background; the album colours are painted over it. */
  card: string;
  /** Text colour on the card. */
  ink: string;
  glass?: boolean;
  border?: string;
}

const SURFACES: Record<SurfaceTheme, Look> = {
  black: { card: "#0f0f0f", ink: "#ffffff" },
  pureblack: { card: "#000000", ink: "#ffffff" },
  purewhite: { card: "#ffffff", ink: "#111111", border: "rgba(0,0,0,.12)" },
  graphite: { card: "#252528", ink: "#ffffff" },
  glass: { card: "rgba(255,255,255,.16)", ink: "#ffffff", glass: true, border: "rgba(255,255,255,.35)" },
  acrylic: { card: "rgba(36,36,42,.72)", ink: "#ffffff", glass: true, border: "rgba(255,255,255,.12)" },
  chroma: { card: "linear-gradient(135deg,#c9ccd4,#6f7480 45%,#e3e6ee 70%,#80858f)", ink: "#101114" },
  chromablack: { card: "linear-gradient(135deg,#34363c,#0b0b0d 45%,#43464e 70%,#0e0e10)", ink: "#ffffff" },
  rose: { card: "#f4d6dc", ink: "#4a2a33" },
  lavender: { card: "#dcd3f3", ink: "#33294f" },
  peach: { card: "#f8dcc8", ink: "#51321f" },
  sakura: { card: "#f7d9e6", ink: "#512a3c" },
  candyglass: { card: "rgba(255,196,224,.34)", ink: "#ffffff", glass: true, border: "rgba(255,255,255,.5)" },
  christmas: { card: "rgba(14,40,28,.6)", ink: "#ffffff", glass: true, border: "rgba(255,255,255,.3)" },
};

const ACCENTS: Record<AccentColor, string> = {
  white: "#ffffff", winblue: "#0a84ff", blue: "#2f7bff", violet: "#b15cff", crimson: "#ff3b6b",
  orange: "#ff9f0a", green: "#32d74b", cyan: "#64d2ff", pink: "#ff7ab8", lavender: "#c4a5ff",
  peach: "#ffb085", lightpink: "#ffb8cd", red: "#ff453a",
};

const FONTS: Record<FontFamily, string> = {
  geist: "Geist, Inter, 'Segoe UI Variable Text', system-ui, sans-serif",
  inter: "Inter, system-ui, sans-serif",
  roboto: "Roboto, system-ui, sans-serif",
  notosans: "'Noto Sans', system-ui, sans-serif",
  manrope: "Manrope, system-ui, sans-serif",
  nunito: "Nunito, system-ui, sans-serif",
};

/** The tabs of the open card. */
const TAB_GLYPHS: readonly ReactNode[] = [
  <path key="m" d="M9 18V6l9-2v12M9 18a2.5 2.5 0 1 1-2.5-2.5A2.5 2.5 0 0 1 9 18Zm9-2a2.5 2.5 0 1 1-2.5-2.5A2.5 2.5 0 0 1 18 16Z" />,
  <g key="w"><circle cx="12" cy="12" r="8" /><path d="M4 12h16M12 4c2.5 2.3 3.5 5 3.5 8S14.500 17.700 12 20c-2.500-2.300-3.500-5-3.500-8S9.500 6.300 12 4Z" /></g>,
  <path key="b" d="M6 16V11a6 6 0 0 1 12 0v5l1.500 2h-15L6 16Zm4 4h4" />,
  <path key="f" d="M3.500 7a1.500 1.500 0 0 1 1.500-1.500h4.500L11.500 8H19a1.500 1.500 0 0 1 1.500 1.500V17A1.500 1.500 0 0 1 19 18.500H5A1.500 1.500 0 0 1 3.500 17V7Z" />,
  <g key="c"><rect x="6" y="5" width="12" height="15" rx="2" /><path d="M9.500 5V4h5v1" /></g>,
  <g key="g"><rect x="4" y="4" width="6.500" height="6.500" rx="1.500" /><rect x="13.500" y="4" width="6.500" height="6.500" rx="1.500" /><rect x="4" y="13.500" width="6.500" height="6.500" rx="1.500" /><rect x="13.500" y="13.500" width="6.500" height="6.500" rx="1.500" /></g>,
  <path key="s" d="M4 8h9m4 0h3M4 16h3m4 0h9" />,
  <g key="d"><circle cx="6" cy="9" r=".8" /><circle cx="12" cy="9" r=".8" /><circle cx="18" cy="9" r=".8" /><circle cx="6" cy="15" r=".8" /><circle cx="12" cy="15" r=".8" /><circle cx="18" cy="15" r=".8" /></g>,
  <rect key="p" x="8" y="3.500" width="8" height="17" rx="2" />,
  <path key="h" d="M5 15v-3a7 7 0 0 1 14 0v3M5 15h3v4H6a1 1 0 0 1-1-1v-3Zm14 0h-3v4h2a1 1 0 0 0 1-1v-3Z" />,
];

/** Text of the idle pill for each choice of "En reposo, mostrar". */
function idleText(idle: IslandIdle, now: Date): string {
  const clock = now.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  switch (idle) {
    case "nothing": return "";
    case "date": return now.toLocaleDateString([], { day: "numeric", month: "short" });
    case "weather": return "18°";
    case "clockweather": return `${clock}  18°`;
    case "battery": return "86%";
    case "system": return "CPU 4%";
    case "nextevent": return "14:30";
    default: return clock;
  }
}

function clock(seconds: number): string {
  const s = Math.max(0, Math.round(seconds));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}

const SONG_LENGTH = 240;

/** The progress bar of the card, drawn in each of the six styles. */
function Progress({ style, fraction, accent }: { style: IslandConfig["music"]["progress"]; fraction: number; accent: string }) {
  const at = `${(fraction * 100).toFixed(1)}%`;
  if (style === "wave") {
    return (
      <div className="lp-progress" style={{ "--at": at, "--accent": accent } as CSSProperties}>
        <svg className="lp-wave" viewBox="0 0 200 14" preserveAspectRatio="none" aria-hidden="true">
          <path d="M0 7 q5-8 10 0 t10 0 t10 0 t10 0 t10 0 t10 0 t10 0 t10 0 t10 0 t10 0 t10 0 t10 0 t10 0 t10 0 t10 0 t10 0 t10 0 t10 0 t10 0 t10 0" />
        </svg>
        <i className="lp-line" /><i className="lp-head" />
      </div>
    );
  }
  if (style === "pixels") {
    return <div className="lp-progress lp-dots" style={{ "--at": at, "--accent": accent } as CSSProperties}><i className="lp-head" /></div>;
  }
  if (style === "comet") {
    return <div className="lp-progress lp-comet" style={{ "--at": at, "--accent": accent } as CSSProperties}><i className="lp-line" /><i className="lp-head" /></div>;
  }
  if (style === "waveform") {
    return (
      <div className="lp-progress lp-bars" style={{ "--at": at, "--accent": accent } as CSSProperties}>
        {Array.from({ length: 34 }, (_, i) => <i key={i} style={{ height: `${28 + ((i * 37) % 58)}%` }} data-on={i / 34 < fraction || undefined} />)}
      </div>
    );
  }
  if (style === "hearts") {
    return (
      <div className="lp-progress lp-hearts" style={{ "--accent": accent } as CSSProperties}>
        {Array.from({ length: 12 }, (_, i) => <b key={i} data-on={i / 12 < fraction || undefined}>♥</b>)}
      </div>
    );
  }
  return <div className="lp-progress lp-simple" style={{ "--at": at, "--accent": accent } as CSSProperties}><i className="lp-line" /></div>;
}

function Visualizer({ style, accent }: { style: IslandConfig["music"]["visualizerStyle"]; accent: string }) {
  return (
    <span className="lp-viz" data-style={style} style={{ "--accent": accent } as CSSProperties} aria-hidden="true">
      {Array.from({ length: 4 }, (_, i) => <i key={i} />)}
    </span>
  );
}

export interface LivePreviewProps {
  texts: Texts;
  island: IslandConfig;
}

/**
 * The island as it looks with the current choices: a small desktop with the
 * island on it, either at rest or open on the music card. It only reads the
 * settings, so the preview and the real island cannot disagree about what a
 * choice means.
 */
export function LivePreview({ texts: t, island }: LivePreviewProps) {
  const [open, setOpen] = useState(true);
  const [hover, setHover] = useState(false);
  const [seconds, setSeconds] = useState(64);
  const [playing, setPlaying] = useState(true);
  const [now, setNow] = useState(() => new Date());
  useEffect(() => {
    const id = window.setInterval(() => {
      setNow(new Date());
      if (playing) setSeconds((value) => (value + 1) % SONG_LENGTH);
    }, 1000);
    return () => window.clearInterval(id);
  }, [playing]);

  const look = SURFACES[island.surface];
  const accent = ACCENTS[island.accent];
  const radius = Math.round(8 + (island.cornerRoundness / 100) * 32);
  const showCard = open || hover;
  const notch = island.shape === "notch";
  const scale = (island.sizePercent / 100) * (showCard ? island.openSizePercent / 100 : 1);
  const fraction = seconds / SONG_LENGTH;
  const style = {
    "--lp-card": look.card,
    "--lp-ink": look.ink,
    "--lp-radius": `${radius}px`,
    "--lp-border": look.border ?? "transparent",
    "--lp-gap": notch ? "0px" : `${Math.min(40, island.topGap)}px`,
    "--lp-scale": scale,
    "--accent": accent,
    fontFamily: FONTS[island.font],
  } as CSSProperties;
  const reduced = island.accessibility.reduceMotion === "on";
  const idleLabel = idleText(island.idle, now);
  const title = "Lluvia de marzo";

  return (
    <section className="live-preview" aria-label={t.previewLabel} data-reduced={reduced || undefined}>
      <div className="lp-desktop" data-theme={island.surface}>
        <span className="lp-window" aria-hidden="true" />
        <span className="lp-dockbar" aria-hidden="true" />
        <div
          className="lp-island"
          data-open={showCard || undefined}
          data-notch={notch || undefined}
          data-glass={look.glass || undefined}
          data-album={island.music.albumColors || undefined}
          style={style}
          onMouseEnter={() => setHover(true)}
          onMouseLeave={() => setHover(false)}
        >
          {showCard ? (
            <div className="lp-card">
              <div className="lp-tabs" aria-hidden="true">
                {TAB_GLYPHS.map((glyph, i) => (
                  <svg key={i} viewBox="0 0 24 24" width="15" height="15" data-active={i === 0 || undefined}>{glyph}</svg>
                ))}
                <i className="lp-tab-sep" />
                <svg viewBox="0 0 24 24" width="15" height="15"><circle cx="12" cy="12" r="3.200" /><path d="M12 3v2.500m0 13V21m9-9h-2.500M5.500 12H3m15.400-6.400-1.800 1.800M7.400 16.600l-1.800 1.800m12.800 0-1.800-1.800M7.400 7.400 5.600 5.600" /></svg>
              </div>
              <span className="lp-palette" aria-hidden="true">
                <svg viewBox="0 0 24 24" width="13" height="13"><path d="M12 4a8 8 0 1 0 0 16c1.500 0 2-1 1.500-2s0-2 1.500-2h2a3 3 0 0 0 3-3 8 8 0 0 0-8-9Z" /></svg>
              </span>
              <div className="lp-main">
                <div className="lp-cover" aria-hidden="true">
                  <span className="lp-sun" />
                  <span className="lp-badge">♪</span>
                </div>
                <div className="lp-meta">
                  <span className="lp-title"><span>{title}</span></span>
                  <span className="lp-artist">Nadia Corral</span>
                </div>
                <div className="lp-controls">
                  <button type="button" aria-label={t.previewPrevious} onClick={() => setSeconds(0)}>
                    <svg viewBox="0 0 24 24" width="22" height="22"><path d="M12 6 3 12l9 6V6Zm9 0-9 6 9 6V6Z" /></svg>
                  </button>
                  <button type="button" aria-label={playing ? t.previewPause : t.previewPlay} onClick={() => setPlaying((value) => !value)}>
                    <svg viewBox="0 0 24 24" width="26" height="26">{playing ? <path d="M7 5h3.500v14H7zM13.500 5H17v14h-3.500z" /> : <path d="M8 5v14l11-7z" />}</svg>
                  </button>
                  <button type="button" aria-label={t.previewNext} onClick={() => setSeconds((value) => (value + 15) % SONG_LENGTH)}>
                    <svg viewBox="0 0 24 24" width="22" height="22"><path d="m12 6 9 6-9 6V6ZM3 6l9 6-9 6V6Z" /></svg>
                  </button>
                </div>
              </div>
              <Progress style={island.music.progress} fraction={fraction} accent={accent} />
              <div className="lp-times">
                <span>{clock(seconds)}</span>
                <span className="lp-volume"><svg viewBox="0 0 24 24" width="12" height="12"><path d="M4 9v6h4l5 4V5L8 9H4Z" /></svg><i><b /></i></span>
                <span>-{clock(SONG_LENGTH - seconds)}</span>
              </div>
            </div>
          ) : (
            <div className="lp-pill">
              <span className="lp-thumb" aria-hidden="true" />
              {island.music.titleInPill ? <span className="lp-pill-title">{title}</span> : null}
              {island.music.visualizer ? <Visualizer style={island.music.visualizerStyle} accent={accent} /> : null}
              {idleLabel && !island.music.visualizer ? <span className="lp-pill-title">{idleLabel}</span> : null}
            </div>
          )}
        </div>
      </div>
      <div className="lp-foot">
        <span>{t.previewCaption}</span>
        <div className="segmented lp-mode" role="radiogroup" aria-label={t.previewMode}>
          {([["rest", t.previewRest], ["open", t.previewOpen]] as const).map(([value, text]) => (
            <label key={value} className="segment">
              <input type="radio" className="sr-only" name="preview-mode" value={value}
                checked={(value === "open") === open} onChange={() => setOpen(value === "open")} />
              <span>{text}</span>
            </label>
          ))}
        </div>
      </div>
    </section>
  );
}
