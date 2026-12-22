import {
  type ReminderSound, type TimeFormat, type TodoOp, type WeatherLook, type WidgetKind, WIDGET_KINDS,
} from "./config";
import { Group } from "./controls";
import { TodosEditor } from "./editors";
import { ActionRow, CustomRow, Note, SaveField, SaveRow, SegRow, SelectRow, ToggleRow } from "./rows";
import type { SectionProps } from "./sectionProps";
import { splitList } from "./sectionProps";
import { parseReminder } from "./reminder";

/** The widgets the island can show at once. */
export const MAX_WIDGETS = 4;

const isIcsUrl = (value: string) => value === "" || /^(https|webcal):\/\/[^\s/]+/i.test(value);
const isIsoDate = (value: string) => value === "" || /^\d{4}-\d{2}-\d{2}$/.test(value);
const isMinutes = (max: number) => (text: string) => /^\d+$/.test(text) && Number(text) >= 1 && Number(text) <= max;

const CITIES = [
  "New York", "Los Angeles", "Chicago", "Mexico City", "Bogotá", "Lima", "Buenos Aires", "São Paulo",
  "London", "Lisbon", "Madrid", "Paris", "Berlin", "Rome", "Amsterdam", "Stockholm", "Moscow", "Istanbul",
  "Cairo", "Johannesburg", "Dubai", "Mumbai", "Singapore", "Hong Kong", "Beijing", "Seoul", "Tokyo", "Sydney",
];

const POPULAR = ["AAPL", "MSFT", "NVDA", "TSLA", "GOOGL", "AMZN", "BTC", "ETH", "SOL", "EURUSD", "GBPUSD", "^GSPC"];

/** Names, descriptions and a sample line of each widget, in `WIDGET_KINDS` order. */
function catalog(t: SectionProps["texts"]) {
  const names = t.islandWidgetNames.split("|");
  const descriptions = t.widgetDescriptions.split("|");
  const samples = t.widgetSamples.split("|");
  return WIDGET_KINDS.map((kind, index) => ({
    kind, name: names[index] ?? kind, description: descriptions[index] ?? "", sample: samples[index] ?? "",
  }));
}

interface WidgetsSectionProps extends SectionProps {
  onTodoOp: (op: TodoOp) => void | Promise<void>;
}

export function WidgetsSection({ texts: t, island, onChange, onTodoOp }: WidgetsSectionProps) {
  const w = island.widgets;
  const chosen = w.chosen;
  const toggle = (kind: WidgetKind) => {
    if (chosen.includes(kind)) {
      if (chosen.length > 1) onChange({ widgets: { chosen: chosen.filter((item) => item !== kind) } });
    } else if (chosen.length < MAX_WIDGETS) {
      onChange({ widgets: { chosen: [...chosen, kind] } });
    }
  };
  const cityOptions = (current: string) => [
    { value: "", label: t.widgetCityNone },
    ...[...(current && !CITIES.includes(current) ? [current] : []), ...CITIES].map((city) => ({ value: city, label: city })),
  ];
  const cities = Array.from({ length: 3 }, (_, i) => w.worldClockCities[i] ?? "");
  const setCity = (index: number, city: string) => {
    const next = [...cities];
    next[index] = city;
    onChange({ widgets: { worldClockCities: next } });
  };
  const addReminder = (text: string) => {
    const parsed = parseReminder(text, new Date());
    if (parsed) onChange({ widgets: { reminders: [...w.reminders, { title: parsed.title, atUnix: parsed.atUnix, done: false }] } });
  };
  const addTicker = (symbol: string) => {
    const clean = symbol.trim().toUpperCase();
    if (clean && !w.tickers.includes(clean)) onChange({ widgets: { tickers: [...w.tickers, clean] } });
  };
  return (
    <>
      <Group title={t.groupWidgets}>
        <Note>{t.widgetsCount.replace("{n}", String(chosen.length)).replace("{max}", String(MAX_WIDGETS))}</Note>
        <div className="widget-grid">
          {catalog(t).map(({ kind, name, description, sample }) => {
            const order = chosen.indexOf(kind) + 1;
            const full = order === 0 && chosen.length >= MAX_WIDGETS;
            return (
              <button
                key={kind}
                type="button"
                className="widget-card"
                aria-pressed={order > 0}
                aria-label={name}
                data-on={order > 0 || undefined}
                data-full={full || undefined}
                onClick={() => toggle(kind)}
              >
                <span className="widget-thumb" aria-hidden="true">
                  {sample.split("/").map((line: string, i: number) => <span key={i} data-line={i}>{line}</span>)}
                </span>
                <span className="widget-meta">
                  <span className="widget-name">{name}</span>
                  <span className="widget-order" aria-hidden="true">{order > 0 ? order : "+"}</span>
                </span>
                <span className="widget-desc">{description}</span>
              </button>
            );
          })}
        </div>
      </Group>

      <Group title={t.groupDesktopWidgets}>
        <Note>{t.widgetsDesktopNote}</Note>
        <ToggleRow label={t.widgetsDesktopLock} hint={t.widgetsDesktopLockHint} checked={w.lockDesktop}
          onChange={(lockDesktop) => onChange({ widgets: { lockDesktop } })} />
        <ToggleRow label={t.widgetsDesktopSnap} hint={t.widgetsDesktopSnapHint} checked={w.snapDesktop}
          onChange={(snapDesktop) => onChange({ widgets: { snapDesktop } })} />
        <ActionRow label={t.widgetsDesktopRemoveAll} hint={t.widgetsDesktopRemoveAllHint} button={t.widgetsDesktopRemoveButton}
          status={t.widgetsDesktopCount.replace("{n}", String(w.desktop.length))}
          disabled={w.desktop.length === 0} onClick={() => onChange({ widgets: { desktop: [] } })} />
      </Group>

      <Group title={t.groupWidgetData}>
        <SaveRow label={t.islandWidgetsIcs} hint={t.islandWidgetsIcsHint}
          field={{ label: t.islandWidgetsIcs, value: w.calendarIcsUrl, button: t.save, maxLength: 2048, validate: isIcsUrl,
            invalidText: t.pinUrlInvalid, onSave: (calendarIcsUrl) => onChange({ widgets: { calendarIcsUrl } }) }} />
        <SaveRow label={t.islandWidgetsFocusMinutes} hint={t.islandWidgetsFocusMinutesHint}
          field={{ label: t.islandWidgetsFocusMinutes, value: w.focusMinutes, number: true, mono: true, button: t.save, maxLength: 3,
            validate: isMinutes(120), invalidText: t.rangeInvalid1to120, onSave: (text) => onChange({ widgets: { focusMinutes: Number(text) } }) }} />
        <SaveRow label={t.islandWidgetsBreakMinutes}
          field={{ label: t.islandWidgetsBreakMinutes, value: w.breakMinutes, number: true, mono: true, button: t.save, maxLength: 2,
            validate: isMinutes(60), invalidText: t.rangeInvalid1to60, onSave: (text) => onChange({ widgets: { breakMinutes: Number(text) } }) }} />
        <SaveRow label={t.widgetPlace} hint={t.widgetPlaceHint}
          field={{ label: t.widgetPlace, value: w.weatherLocation, button: t.save, maxLength: 80,
            onSave: (weatherLocation) => onChange({ widgets: { weatherLocation } }) }} />
        <ToggleRow label={t.widgetUseMyLocation} hint={t.widgetUseMyLocationHint} checked={w.useMyLocation}
          onChange={(useMyLocation) => onChange({ widgets: { useMyLocation } })} />
        <SegRow<"c" | "f">
          label={t.widgetFahrenheit}
          value={w.weatherFahrenheit ? "f" : "c"}
          options={[{ value: "c", label: "°C" }, { value: "f", label: "°F" }]}
          onChange={(unit) => onChange({ widgets: { weatherFahrenheit: unit === "f" } })} />
        <SegRow<WeatherLook>
          label={t.widgetWeatherLook} hint={t.widgetWeatherLookHint}
          value={w.weatherLook}
          options={[{ value: "minimal", label: t.widgetLookMinimal }, { value: "colorful", label: t.widgetLookColorful }]}
          onChange={(weatherLook) => onChange({ widgets: { weatherLook } })} />
        <SegRow<TimeFormat>
          label={t.islandWidgetsTimeFormat} hint={t.islandWidgetsTimeFormatHint}
          stacked
          value={w.timeFormat}
          options={[
            { value: "system", label: t.widgetTimeSystem },
            { value: "h12", label: t.widgetTime12 },
            { value: "h24", label: t.widgetTime24 },
          ]}
          onChange={(timeFormat) => onChange({ widgets: { timeFormat } })} />
        <SelectRow label={t.widgetWorldClock} hint={t.widgetWorldClockHint} value={cities[0]}
          options={cityOptions(cities[0])} onChange={(city) => setCity(0, city)} />
        <SelectRow label={t.widgetSecondCity} hint={t.widgetSecondCityHint} value={cities[1]}
          options={cityOptions(cities[1])} onChange={(city) => setCity(1, city)} />
        <SelectRow label={t.widgetThirdCity} value={cities[2]}
          options={cityOptions(cities[2])} onChange={(city) => setCity(2, city)} />
        <SaveRow label={t.islandWidgetsPhotos} hint={t.islandWidgetsPhotosHint}
          field={{ label: t.islandWidgetsPhotos, value: w.photosFolder, button: t.save, maxLength: 260,
            onSave: (photosFolder) => onChange({ widgets: { photosFolder } }) }} />
        <SaveRow label={t.islandWidgetsCountdownTitle} hint={t.islandWidgetsCountdownTitleHint}
          field={{ label: t.islandWidgetsCountdownTitle, value: w.countdownTitle, button: t.save, maxLength: 60,
            onSave: (countdownTitle) => onChange({ widgets: { countdownTitle } }) }} />
        <SaveRow label={t.islandWidgetsCountdownDate} hint={t.islandWidgetsCountdownDateHint}
          field={{ label: t.islandWidgetsCountdownDate, value: w.countdownDate, placeholder: "2027-01-31", mono: true, button: t.save, maxLength: 10,
            validate: isIsoDate, invalidText: t.islandWidgetsCountdownDateHint, onSave: (countdownDate) => onChange({ widgets: { countdownDate } }) }} />
        <SaveRow label={t.islandWidgetsCurrency} hint={t.islandWidgetsCurrencyHint}
          field={{ label: t.islandWidgetsCurrency, value: w.currencyWatch, placeholder: "USD: EUR, INR", button: t.save, maxLength: 80,
            onSave: (currencyWatch) => onChange({ widgets: { currencyWatch } }) }} />
        <SaveRow label={t.islandWidgetsSites} hint={t.islandWidgetsSitesHint}
          field={{ label: t.islandWidgetsSites, value: w.sitesWatch, placeholder: "example.com, example.org", button: t.save, maxLength: 300,
            onSave: (sitesWatch) => onChange({ widgets: { sitesWatch: splitList(sitesWatch).slice(0, 3).join(", ") } }) }} />
        <SaveRow label={t.islandWidgetsPing} hint={t.islandWidgetsPingHint}
          field={{ label: t.islandWidgetsPing, value: w.pingHost, placeholder: "1.1.1.1", button: t.save, maxLength: 253,
            onSave: (pingHost) => onChange({ widgets: { pingHost } }) }} />
        <SegRow<"bytes" | "bits">
          label={t.islandWidgetsNetworkBits} hint={t.islandWidgetsNetworkBitsHint}
          value={w.networkInBits ? "bits" : "bytes"}
          options={[{ value: "bytes", label: "MB/s" }, { value: "bits", label: "Mbps" }]}
          onChange={(unit) => onChange({ widgets: { networkInBits: unit === "bits" } })} />
        <SegRow<"c" | "f">
          label={t.widgetStatsTemp} hint={t.widgetStatsTempHint}
          value={w.statsFahrenheit ? "f" : "c"}
          options={[{ value: "c", label: "°C" }, { value: "f", label: "°F" }]}
          onChange={(unit) => onChange({ widgets: { statsFahrenheit: unit === "f" } })} />
        <SaveRow label={t.islandWidgetsText} hint={t.islandWidgetsTextHint}
          field={{ label: t.islandWidgetsText, value: w.textWidget, button: t.save, maxLength: 60,
            onSave: (textWidget) => onChange({ widgets: { textWidget } }) }} />
        <SaveRow label={t.islandWidgetsNote} hint={t.islandWidgetsNoteHint}
          field={{ label: t.islandWidgetsNote, value: w.noteText, button: t.save, maxLength: 200,
            onSave: (noteText) => onChange({ widgets: { noteText } }) }} />
      </Group>

      <Group title={t.groupTodos}>
        <Note>{t.todosNote}</Note>
        <CustomRow label={t.todosLabel} hint={t.todosHint} stacked>
          <TodosEditor
            texts={t}
            todos={w.todos}
            onOp={onTodoOp}
          />
        </CustomRow>
      </Group>

      <Group title={t.groupReminders}>
        <Note>{t.remindersNote}</Note>
        <CustomRow label={t.reminderAdd} hint={t.reminderAddHint} stacked>
          <SaveField label={t.reminderAdd} value="" clear button={t.editorAdd} placeholder={t.reminderPlaceholder}
            validate={(text) => parseReminder(text, new Date()) !== null} invalidText={t.reminderInvalid} onSave={addReminder} />
        </CustomRow>
        <SegRow<ReminderSound>
          label={t.reminderSound} hint={t.reminderSoundHint}
          stacked
          value={w.reminderSound}
          options={[
            { value: "untilreply", label: t.reminderSoundUntil },
            { value: "once", label: t.reminderSoundOnce },
            { value: "off", label: t.reminderSoundOff },
          ]}
          onChange={(reminderSound) => onChange({ widgets: { reminderSound } })} />
      </Group>

      <Group title={t.groupPrices}>
        <Note>{t.pricesNote}</Note>
        <CustomRow label={t.tickerLabel} hint={t.tickerHint} stacked>
          <SaveField label={t.tickerLabel} value="" clear button={t.editorAdd} placeholder="BTC>70000" mono onSave={addTicker} />
          <div className="app-list">
            {w.tickers.map((symbol) => (
              <span key={symbol} className="app-chip" dir="ltr">
                {symbol}
                <button type="button" aria-label={`${t.editorRemove} ${symbol}`} onClick={() => onChange({ widgets: { tickers: w.tickers.filter((item) => item !== symbol) } })}>×</button>
              </span>
            ))}
          </div>
          <p className="row-hint">{t.tickerPopular}</p>
          <div className="app-list">
            {POPULAR.filter((symbol) => !w.tickers.includes(symbol)).map((symbol) => (
              <button key={symbol} type="button" className="push chip-add" onClick={() => addTicker(symbol)}>+ {symbol}</button>
            ))}
          </div>
        </CustomRow>
      </Group>
    </>
  );
}
