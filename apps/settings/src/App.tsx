import { getVersion } from "@tauri-apps/api/app";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Fragment, useCallback, useEffect, useRef, useState } from "react";
import {
  DAMAGED,
  type AgentId,
  type AgentLink,
  type Config,
  type Screen,
  type TodoItem,
  type TodoOp,
  agentHooksConnect,
  agentHooksDisconnect,
  agentHooksRestore,
  agentHooksStatus,
  allowFpsCounter,
  applyTodoOp,
  backupRestore,
  backupSave,
  deleteProfile,
  fpsCounterAllowed,
  listProfiles,
  listScreens,
  loadProfile,
  obsInstalled,
  repairConfig,
  saveProfile,
  saveReport,
  saveSnippets,
  snippetSaves,
  settingsPalette,
  type IslandPatch,
  type SettingsPatch,
  defaultConfig,
  getAutostart,
  loadConfig,
  mergeBarPatch,
  mergeIslandPatch,
  mergeSettingsPatches,
  resolveBar,
  resolveIsland,
  saveConfig,
  setAutostart,
  stripTodosFromPatch,
} from "./config";
import { type SectionId, SECTION_ORDER, AppMark, SectionIcon, WindowIcon } from "./icons";
import { type SearchableSection, searchSettings, settingsOf } from "./search";
import { AboutSection } from "./AboutSection";
import { AccessibilitySection } from "./AccessibilitySection";
import { AgentsSection } from "./AgentsSection";
import { AppearanceSection } from "./AppearanceSection";
import { BarSection } from "./BarSection";
import { CallsSection } from "./CallsSection";
import { GamesSection } from "./GamesSection";
import { GeneralSection } from "./GeneralSection";
import { IslandSection } from "./IslandSection";
import { LivePreview } from "./LivePreview";
import { ShortcutsSection } from "./ShortcutsSection";
import { StreamingSection } from "./StreamingSection";
import { TabsSection } from "./TabsSection";
import { ToolsSection } from "./ToolsSection";
import { WallpaperSection } from "./WallpaperSection";
import { WidgetsSection } from "./WidgetsSection";
import { type Texts, resolveLanguage, textsFor } from "./i18n";

/** Dragging a slider saves at most this often; the island redraws on each save. */
const SAVE_DELAY_MS = 60;
/** How long the reset button stays armed after the first click. */
const RESET_CONFIRM_MS = 4000;
/** How long a setting opened from the search stays marked. */
const FOUND_MARK_MS = 1600;

export function App() {
  const [config, setConfig] = useState<Config | null>(null);
  const [autostart, setAutostartState] = useState(false);
  const [section, setSection] = useState<SectionId>("general");
  const [failed, setFailed] = useState(false);
  const [version, setVersion] = useState("0.1.0");
  const [confirmingReset, setConfirmingReset] = useState(false);
  const [query, setQuery] = useState("");
  const [agentLinks, setAgentLinks] = useState<AgentLink[] | null>(null);
  const [agentDraft, setAgentDraft] = useState("");
  const [agentError, setAgentError] = useState<string | null>(null);
  const [agentPicked, setAgentPicked] = useState<Partial<Record<AgentId, string>>>({});
  const [screens, setScreens] = useState<Screen[]>([]);
  const [obsFound, setObsFound] = useState<boolean | null>(null);
  const [fpsAllowed, setFpsAllowed] = useState<boolean | null>(null);
  const [profiles, setProfiles] = useState<string[]>([]);
  const [message, setMessage] = useState<string | null>(null);
  const [reportMessage, setReportMessage] = useState<string | null>(null);
  /** The setting a search result points at. A new object each time, so the same one can be opened twice. */
  const [found, setFound] = useState<{ label: string } | null>(null);
  /** The settings file is damaged: what is shown are the defaults. */
  const [damaged, setDamaged] = useState(false);
  /** Closing was refused because something is not saved. */
  const [closeRefused, setCloseRefused] = useState(false);
  const pending = useRef<SettingsPatch | null>(null);
  const writes = useRef(Promise.resolve(true));
  /** `false` when a change made just before closing was lost. */
  const todoOps = useRef(Promise.resolve(true));
  const closing = useRef(false);
  const timer = useRef<number | undefined>(undefined);
  const resetTimer = useRef<number | undefined>(undefined);

  const applyPatchToConfig = (base: Config, patch: SettingsPatch): Config => ({
    ...base,
    ...patch,
    island: patch.island
      ? resolveIsland(mergeIslandPatch(base.island, patch.island))
      : base.island,
    bar: patch.bar
      ? resolveBar(mergeBarPatch(base.bar, patch.bar))
      : base.bar,
  });

  const flushSettings = useCallback(() => {
    window.clearTimeout(timer.current);
    if (pending.current) {
      writes.current = writes.current.then(async () => {
        const latest = pending.current;
        if (!latest) return true;
        pending.current = null;
        try {
          await saveConfig(latest);
          setFailed(false);
          setCloseRefused(false);
          return true;
        } catch (error) {
          pending.current = mergeSettingsPatches(latest, pending.current);
          if (String(error) === DAMAGED) setDamaged(true);
          setFailed(true);
          return false;
        }
      });
    }
    return writes.current;
  }, []);

  useEffect(() => {
    let alive = true;
    let focusRead = 0;
    const refreshFromDisk = async (flushFirst: boolean) => {
      const read = ++focusRead;
      const queued = flushFirst ? flushSettings() : writes.current;
      const flushed = await queued.catch(() => false);
      if (!alive || writes.current !== queued) return;
      if (flushFirst && (!flushed || pending.current)) return;
      const loaded = await loadConfig().catch((error) => {
        if (alive && String(error) === DAMAGED) setDamaged(true);
        throw error;
      });
      if (alive) setDamaged(false);
      if (alive && read === focusRead && writes.current === queued) {
        setConfig(pending.current ? applyPatchToConfig(loaded, pending.current) : loaded);
      }
    };
    const onFocus = () => { void refreshFromDisk(true).catch(() => { }); };
    window.addEventListener("focus", onFocus);
    const unlistenConfig = listen("config-changed", () => {
      void refreshFromDisk(false).catch(() => { });
    });
    const first = loadConfig().catch((error) => {
      if (alive) (String(error) === DAMAGED ? setDamaged : setFailed)(true);
      return defaultConfig();
    });
    Promise.all([first, getAutostart().catch(() => false)])
      .then(([loaded, starts]) => {
        if (!alive) return;
        setConfig(loaded);
        setAutostartState(starts);
      })
      .catch(() => alive && setFailed(true));
    getVersion()
      .then((current) => alive && current && setVersion(current))
      .catch(() => { });
    const close = getCurrentWindow().onCloseRequested(async (event) => {
      if (!alive || closing.current) {
        event.preventDefault();
        return;
      }
      closing.current = true;
      let drained: Promise<boolean>;
      let tasks: Promise<boolean>;
      do {
        drained = flushSettings();
        tasks = todoOps.current;
        const saved = await drained;
        const kept = await tasks;
        await snippetSaves.last;
        if (!saved || !kept || snippetSaves.unsaved) {
          event.preventDefault();
          closing.current = false;
          if (!kept) todoOps.current = Promise.resolve(true);
          setFailed(true);
          setCloseRefused(true);
          return;
        }
      } while (pending.current || writes.current !== drained || todoOps.current !== tasks);
    });
    return () => {
      alive = false;
      window.removeEventListener("focus", onFocus);
      unlistenConfig.then((unlisten) => unlisten()).catch(() => { });
      window.clearTimeout(timer.current);
      window.clearTimeout(resetTimer.current);
      close.then((unlisten) => unlisten()).catch(() => { });
    };
  }, [flushSettings]);

  // This window wears the theme of the island and the bar.
  const surface = config?.island?.surface;
  useEffect(() => {
    if (!surface) return;
    let alive = true;
    settingsPalette(surface)
      .then(({ light, vars }) => {
        if (!alive) return;
        const { style } = document.documentElement;
        for (const name of [...style].filter((name) => name.startsWith("--"))) style.removeProperty(name);
        for (const [name, value] of Object.entries(vars)) style.setProperty(name, value);
        style.colorScheme = light ? "light" : "dark";
      })
      .catch(() => {});
    return () => { alive = false; };
  }, [surface]);

  // The hooks live in the agents' own files: read them when their section opens.
  useEffect(() => {
    if (section !== "agents") return;
    let alive = true;
    agentHooksStatus()
      .then((links) => alive && setAgentLinks(links))
      .catch(() => alive && setAgentLinks([]));
    return () => { alive = false; };
  }, [section]);

  // The screens and what the PC has are read when their section opens.
  useEffect(() => {
    let alive = true;
    if (section === "island" || section === "wallpaper") {
      listScreens().then((list) => alive && setScreens(list)).catch(() => alive && setScreens([]));
    } else if (section === "streaming") {
      obsInstalled().then((found) => alive && setObsFound(found)).catch(() => alive && setObsFound(false));
    } else if (section === "games") {
      fpsCounterAllowed().then((ok) => alive && setFpsAllowed(ok)).catch(() => alive && setFpsAllowed(false));
    } else if (section === "general") {
      listProfiles().then((list) => alive && setProfiles(list)).catch(() => { });
    }
    return () => { alive = false; };
  }, [section]);

  const failMessage = useCallback((error: unknown) => setMessage(String(error)), []);
  const reload = useCallback((loaded: Config | null) => { if (loaded) setConfig(loaded); }, []);

  const connectAgent = useCallback((agent: AgentId, connect: boolean) => {
    setAgentError(null);
    (connect ? agentHooksConnect(agent) : agentHooksDisconnect(agent))
      .then(setAgentLinks)
      .catch((error) => setAgentError(String(error)));
  }, []);

  const restoreAgent = useCallback((agent: AgentId, name: string) => {
    setAgentError(null);
    agentHooksRestore(agent, name)
      .then(setAgentLinks)
      .catch((error) => setAgentError(String(error)));
  }, []);

  const update = useCallback((rawPatch: SettingsPatch) => {
    const patch = stripTodosFromPatch(rawPatch);
    setConfig((current) => (current ? applyPatchToConfig(current, patch) : current));
    pending.current = mergeSettingsPatches(pending.current, patch);
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => void flushSettings(), SAVE_DELAY_MS);
  }, [flushSettings]);

  const onTodoOp = useCallback((op: TodoOp) => {
    const showTodos = (change: (todos: TodoItem[]) => TodoItem[]) => setConfig((current) => {
      if (!current) return current;
      const currentIsland = resolveIsland(current.island);
      return {
        ...current,
        island: {
          ...currentIsland,
          widgets: { ...currentIsland.widgets, todos: change(currentIsland.widgets.todos) },
        },
      };
    });
    // The new text shows at once: a click on the same row right after an edit
    // names the task by what the file will say when that click arrives.
    if (op.kind === "edit") {
      showTodos((todos) => todos.map((item, index) => (
        index === op.index && item.text === op.expectedText ? { ...item, text: op.newText } : item
      )));
    }
    todoOps.current = todoOps.current
      .then(async (kept) => {
        try {
          const todos = await applyTodoOp(op);
          showTodos(() => todos);
          if (!pending.current) setFailed(false);
          return kept;
        } catch (error) {
          if (String(error) === DAMAGED) setDamaged(true);
          setFailed(true);
          const saved = await loadConfig().catch(() => null);
          if (saved) showTodos(() => resolveIsland(saved.island).widgets.todos);
          // Already on screen, unless the window was on its way out.
          return kept && !closing.current;
        }
      });
    return todoOps.current.then(() => { });
  }, []);

  const changeAutostart = useCallback((enabled: boolean) => {
    setAutostartState(enabled);
    setAutostart(enabled).catch(() => {
      setAutostartState(!enabled);
      setFailed(true);
    });
  }, []);

  const saveNewProfile = useCallback((name: string) => {
    saveProfile(name).then((list) => { setProfiles(list); setMessage(null); }).catch(failMessage);
  }, [failMessage]);

  const applyProfile = useCallback((name: string, done: string) => {
    loadProfile(name).then((loaded) => { reload(loaded); setMessage(done); }).catch(failMessage);
  }, [failMessage, reload]);

  const removeProfile = useCallback((name: string) => {
    deleteProfile(name).then(setProfiles).catch(failMessage);
  }, [failMessage]);

  const saveBackup = useCallback((done: string) => {
    backupSave().then((path) => setMessage(path ? `${done} ${path}` : null)).catch(failMessage);
  }, [failMessage]);

  const restoreBackup = useCallback((done: string) => {
    backupRestore().then((loaded) => {
      if (!loaded) return;
      reload(loaded);
      listProfiles().then(setProfiles).catch(() => { });
      setMessage(done);
    }).catch(failMessage);
  }, [failMessage, reload]);

  const makeReport = useCallback((current: string, done: string) => {
    setReportMessage(null);
    saveReport(current).then((path) => setReportMessage(`${done} ${path}`)).catch((error) => setReportMessage(String(error)));
  }, []);

  const allowFps = useCallback(() => {
    allowFpsCounter().then(setFpsAllowed).catch(() => { });
  }, []);

  const reset = useCallback(() => {
    if (!confirmingReset) {
      setConfirmingReset(true);
      resetTimer.current = window.setTimeout(() => setConfirmingReset(false), RESET_CONFIRM_MS);
      return;
    }
    window.clearTimeout(resetTimer.current);
    setConfirmingReset(false);
    defaultConfig()
      .then((defaults) => update(defaults))
      .catch(() => setFailed(true));
  }, [confirmingReset, update]);

  const retrySave = useCallback(() => {
    void (async () => {
      const saved = await flushSettings();
      if (snippetSaves.unsaved) await saveSnippets(snippetSaves.unsaved);
      if (!saved || snippetSaves.unsaved) return;
      // With nothing left to write, show what the file really says before clearing the notice.
      const loaded = await loadConfig();
      setConfig(pending.current ? applyPatchToConfig(loaded, pending.current) : loaded);
      setFailed(false);
      setCloseRefused(false);
    })().catch((error) => { if (String(error) === DAMAGED) setDamaged(true); });
  }, [flushSettings]);

  const repair = useCallback(() => {
    repairConfig()
      .then((loaded) => {
        setConfig(pending.current ? applyPatchToConfig(loaded, pending.current) : loaded);
        setDamaged(false);
        retrySave();
      })
      .catch(() => setFailed(true));
  }, [retrySave]);

  /** Closes for good, without asking to save again. */
  const discardAndClose = useCallback(() => {
    window.clearTimeout(timer.current);
    pending.current = null;
    void getCurrentWindow().destroy();
  }, []);

  useEffect(() => {
    if (!found) return;
    const row = [...document.querySelectorAll(".content-body .row-label, .content-body .group-title")]
      .find((label) => label.textContent === found.label)
      ?.closest<HTMLElement>(".row, .group");
    if (!row) return;
    row.scrollIntoView({ block: "center" });
    row.dataset.found = "";
    const mark = window.setTimeout(() => { delete row.dataset.found; }, FOUND_MARK_MS);
    return () => {
      window.clearTimeout(mark);
      delete row.dataset.found;
    };
  }, [found]);

  if (!config) return <div className="window" />;
  const language = resolveLanguage(config.language, config.language === "auto" ? navigator.language : "");
  const t = textsFor(language);
  const island = resolveIsland(config.island);
  const bar = resolveBar(config.bar);
  const appWindow = getCurrentWindow();
  const onIsland = (patch: IslandPatch) => update({ island: patch });
  const sectionNode = (id: SectionId) => renderSection(id);
  const renderSection = (id: SectionId) => {
    switch (id) {
      case "general":
        return GeneralSection({
          texts: t, island, onChange: onIsland, language: config.language, autostart,
          softwareRendering: config.softwareRendering ?? true, profiles, message, confirmingReset,
          onLanguage: (next) => update({ language: next }),
          onAutostart: changeAutostart,
          onSoftwareRendering: (softwareRendering) => update({ softwareRendering }),
          onRules: () => openResult("games", t.groupAppRules),
          onSaveProfile: saveNewProfile,
          onLoadProfile: (name) => applyProfile(name, t.genProfileLoaded),
          onDeleteProfile: removeProfile,
          onBackupSave: () => saveBackup(t.genBackupSaved),
          onBackupRestore: () => restoreBackup(t.genBackupRestored),
          onReset: reset,
        });
      case "accessibility":
        return AccessibilitySection({ texts: t, island, onChange: onIsland });
      case "appearance":
        return AppearanceSection({ texts: t, island, onChange: onIsland });
      case "island":
        return IslandSection({ texts: t, island, onChange: onIsland, screens });
      case "bar":
        return BarSection({ texts: t, bar, onChange: (patch) => update({ bar: patch }) });
      case "tabs":
        return TabsSection({ texts: t, island, onChange: onIsland });
      case "widgets":
        return WidgetsSection({ texts: t, island, onChange: onIsland, onTodoOp });
      case "wallpaper":
        return WallpaperSection({ texts: t, island, onChange: onIsland, screens });
      case "calls":
        return CallsSection({ texts: t, island, onChange: onIsland });
      case "streaming":
        return StreamingSection({ texts: t, island, onChange: onIsland, obsFound });
      case "games":
        return GamesSection({ texts: t, island, onChange: onIsland, fpsAllowed, onAllowFps: allowFps });
      case "agents":
        return AgentsSection({
          texts: t,
          island,
          links: agentLinks,
          draft: agentDraft,
          linkError: agentError,
          onDraft: setAgentDraft,
          onChange: onIsland,
          onConnect: connectAgent,
          onRestore: restoreAgent,
          picked: agentPicked,
          onPick: (agent, name) => setAgentPicked((current) => ({ ...current, [agent]: name })),
        });
      case "tools":
        return ToolsSection({ texts: t, island, onChange: onIsland });
      case "shortcuts":
        return ShortcutsSection({ texts: t, island, onChange: onIsland });
      case "about":
        return AboutSection({
          texts: t, version, language, reportMessage,
          onReport: () => makeReport(version, t.aboutReportSaved),
        });
    }
  };
  const searchable: SearchableSection[] = SECTION_ORDER.map((id) => ({
    section: id,
    title: sectionTitle(t, id),
    settings: () => settingsOf(sectionNode(id)),
  }));
  const results = searchSettings(searchable, query);
  const openResult = (id: SectionId, label?: string) => {
    setSection(id);
    setFound(label ? { label } : null);
  };
  const withPreview = section === "accessibility" || section === "appearance" || section === "island";

  return (
    <div className="window" lang={language} dir={language === "ar" ? "rtl" : "ltr"}>
      <header className="titlebar" data-tauri-drag-region>
        <AppMark />
        <span className="titlebar-name" data-tauri-drag-region>Pixel Isla</span>
        <span className="titlebar-version" data-tauri-drag-region>{version}</span>
        <div className="titlebar-buttons">
          <button type="button" className="titlebar-button" aria-label={t.minimize} onClick={() => appWindow.minimize()}>
            <WindowIcon name="minimize" />
          </button>
          <button type="button" className="titlebar-button" aria-label={t.zoom} onClick={() => appWindow.toggleMaximize()}>
            <WindowIcon name="zoom" />
          </button>
          <button type="button" className="titlebar-button" aria-label={t.close} onClick={() => appWindow.close()}>
            <WindowIcon name="close" />
          </button>
        </div>
      </header>

      <aside className="sidebar">
        <label className="search">
          <WindowIcon name="search" />
          <input
            type="search"
            value={query}
            placeholder={t.searchPlaceholder}
            aria-label={t.searchPlaceholder}
            onChange={(event) => setQuery(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Escape" && query) {
                setQuery("");
              } else if (event.key === "Enter" && query.trim() && results.length > 0) {
                openResult(results[0].section, results[0].settings[0]);
              }
            }}
          />
        </label>
        <nav className="nav" aria-label={t.settingsEyebrow}>
          {results.length === 0 ? (
            <p className="search-empty">{t.searchEmpty}</p>
          ) : (
            results.map(({ section: id, settings }) => (
              <Fragment key={id}>
                <NavItem
                  section={id}
                  active={section === id}
                  onSelect={() => openResult(id, settings[0])}
                >
                  {sectionTitle(t, id)}
                </NavItem>
                {settings.length > 0 ? (
                  <div className="nav-results">
                    {settings.map((label) => (
                      <button
                        key={label}
                        type="button"
                        className="nav-result"
                        onClick={() => openResult(id, label)}
                      >
                        {label}
                      </button>
                    ))}
                  </div>
                ) : null}
              </Fragment>
            ))
          )}
        </nav>
      </aside>

      <main className="content" data-preview={withPreview || undefined}>
        {failed || damaged ? (
          <div className="save-alert" role="alert">
            <p>{damaged ? t.configDamaged : t.saveError}</p>
            <button type="button" className="push" onClick={damaged ? repair : retrySave}>
              {damaged ? t.configRepair : t.saveRetry}
            </button>
            {closeRefused ? (
              <button type="button" className="push" onClick={discardAndClose}>{t.closeWithoutSaving}</button>
            ) : null}
          </div>
        ) : null}
        {withPreview ? <LivePreview texts={t} island={island} /> : null}
        <div key={section} className="content-body">
          <div className="section-head">
            <p className="section-eyebrow">{t.settingsEyebrow}</p>
            <h1 className="section-title">{sectionTitle(t, section)}</h1>
          </div>
          {renderSection(section)}
        </div>
      </main>
    </div>
  );
}

function sectionTitle(t: Texts, section: SectionId): string {
  switch (section) {
    case "general": return t.sectionGeneral;
    case "accessibility": return t.sectionAccessibility;
    case "appearance": return t.sectionAppearance;
    case "island": return t.sectionIsland;
    case "bar": return t.sectionBar;
    case "tabs": return t.sectionTabs;
    case "widgets": return t.sectionWidgets;
    case "wallpaper": return t.sectionWallpaper;
    case "calls": return t.sectionCalls;
    case "streaming": return t.sectionStreaming;
    case "games": return t.sectionGames;
    case "agents": return t.sectionAgents;
    case "tools": return t.sectionTools;
    case "shortcuts": return t.sectionShortcuts;
    case "about": return t.sectionAbout;
  }
}

interface NavItemProps {
  section: SectionId;
  active: boolean;
  onSelect: () => void;
  children: string;
}

function NavItem({ section, active, onSelect, children }: NavItemProps) {
  return (
    <button
      type="button"
      className="nav-item"
      data-section={section}
      aria-current={active ? "page" : undefined}
      onClick={onSelect}
    >
      <SectionIcon section={section} />
      <span className="nav-label">{children}</span>
      {active ? <span className="nav-mark" aria-hidden="true" /> : null}
    </button>
  );
}
