import { invoke } from "@tauri-apps/api/core";

export type Language = "auto" | "es" | "en" | "fr" | "zh" | "hi" | "ar" | "bn" | "pt";
export type IslandShape = "island" | "notch";
export type IslandSpeed = "relaxed" | "fast" | "normal";
export type IslandIdle =
  | "nothing"
  | "clock"
  | "date"
  | "weather"
  | "clockweather"
  | "battery"
  | "system"
  | "nextevent";
export type IslandOpenOn = "music" | "last";
export type IslandProgress = "simple" | "wave" | "pixels" | "comet" | "waveform" | "hearts";
export type VisualizerStyle = "pixels" | "bars";
export type MediaSourceMode = "all" | "only" | "except";
export type LyricsDrawerLook = "cover" | "plain";
export type SurfaceTheme =
  | "black" | "pureblack" | "purewhite" | "graphite" | "glass" | "acrylic"
  | "chroma" | "chromablack" | "rose" | "lavender" | "peach" | "sakura"
  | "candyglass" | "christmas";
export type AccentColor =
  | "white" | "winblue" | "blue" | "violet" | "crimson" | "orange"
  | "green" | "cyan" | "pink" | "lavender" | "peach" | "lightpink" | "red";
export type FontFamily = "geist" | "inter" | "roboto" | "notosans" | "manrope" | "nunito";
export type MotionMode = "fluid" | "balanced" | "batterysaver";
export type IslandPosition = "left" | "center" | "right" | "leftedge" | "rightedge";
export type TriState = "system" | "on" | "off";
export type AppRuleAction = "normal" | "strip" | "hidden";
export type TimeFormat = "system" | "h12" | "h24";
export type WidgetKind =
  | "date" | "timer" | "weather" | "stats" | "worldclock" | "todos" | "photos" | "batteries"
  | "analogclock" | "simpleweather" | "text" | "note" | "countdown" | "calculator" | "currency"
  | "sites" | "ping" | "gametime" | "screentime" | "airquality" | "sunmoon" | "progress"
  | "musiccover" | "vinyl" | "ticker";
/** In the order of `islandWidgetNames`. */
export const WIDGET_KINDS: readonly WidgetKind[] = [
  "date", "timer", "weather", "stats", "worldclock", "todos", "photos", "batteries",
  "analogclock", "simpleweather", "text", "note", "countdown", "calculator", "currency",
  "sites", "ping", "gametime", "screentime", "airquality", "sunmoon", "progress",
  "musiccover", "vinyl", "ticker",
];
export type GameStripBackground = "black" | "glass" | "none";
export type BarStyle = "floating" | "notch";
export type BarBackground = "glass" | "transparent" | "black";
export type BarPosition = "bottom" | "left" | "right";
export type BarAppsMode = "ownscreen" | "windows" | "all";
export type BarSlideSpeed = "slow" | "normal" | "fast" | "off";
export type AltTabStyle = "ring" | "fan" | "flip3d";
export type ReminderSound = "untilreply" | "once" | "off";
export type WeatherLook = "minimal" | "colorful";

export interface WebShortcut {
  name: string;
  url: string;
}

export interface BarWidgets {
  limits: boolean;
  weather: boolean;
  weatherCity: string;
  webs: WebShortcut[];
  song: boolean;
  github: boolean;
  devicesBattery: boolean;
  gif: boolean;
  followers: boolean;
  views: boolean;
  microphone: boolean;
  storage: boolean;
  trash: boolean;
  githubName: string;
  gifFile: string;
  followersAccount: string;
  viewsAccount: string;
  youtubeApiKey: string;
}

export interface BarConfig {
  enabled: boolean;
  style: BarStyle;
  position: BarPosition;
  scale: number;
  magnify: number;
  magnifyEnabled: boolean;
  background: BarBackground;
  hideWhenIdle: boolean;
  hideOverMaximized: boolean;
  slideSpeed: BarSlideSpeed;
  batteryPercent: boolean;
  liquidOpen: boolean;
  minimal: boolean;
  showMusic: boolean;
  showTimer: boolean;
  showQuick: boolean;
  showClock: boolean;
  showBell: boolean;
  allScreens: boolean;
  appsPerScreen: boolean;
  appsMode: BarAppsMode;
  previews: boolean;
  ownStart: boolean;
  winNumber: boolean;
  inputLanguage: boolean;
  allTrayIcons: boolean;
  hideWindowsTaskbar: boolean;
  autoHideOnSide: boolean;
  altTabAnimation: boolean;
  altTabStyle: AltTabStyle;
  widgets: BarWidgets;
}

export interface IslandMusic {
  enabled: boolean;
  visualizer: boolean;
  visualizerStyle: VisualizerStyle;
  albumColors: boolean;
  siteLogo: boolean;
  titleInPill: boolean;
  progress: IslandProgress;
  mediaSourceMode: MediaSourceMode;
  mediaSourceApps: string[];
  showLyrics: boolean;
  lyricsDrawerLook: LyricsDrawerLook;
}

export interface IslandHud {
  volume: boolean;
  replaceVolumeFlyout: boolean;
  brightness: boolean;
  battery: boolean;
  batteryEstimate: boolean;
  lockKeys: boolean;
  bluetooth: boolean;
  microphone: boolean;
  copied: boolean;
  downloads: boolean;
  privacyIndicator: boolean;
}

export interface IslandNotifications {
  enabled: boolean;
  panel: boolean;
  seconds: number;
  clockTime: boolean;
}

export interface IslandHotkeys {
  toggle: string;
  playPause: string;
  hide: string;
  screenshot: string;
  micMute: string;
  colorPick: string;
  screenRecord: string;
  nextOutput: string;
  timer: string;
  obsRecord: string;
  obsStream: string;
  powerModes: string;
  newReminder: string;
  chat: string;
  launcherSlots: string[];
}

export interface IslandShelf {
  enabled: boolean;
  capturesToShelf: boolean;
  mediaInfoOnDrop: boolean;
  sendToPhone: boolean;
  phoneClipboard: boolean;
}

export interface IslandClipboard {
  enabled: boolean;
  historySize: number;
  keepHours: number;
  listView: boolean;
  snippets: string[];
}

export type PowerRowMode = "auto" | "modes" | "plans";

export interface IslandControls {
  enabled: boolean;
  powerRow: PowerRowMode;
}

export interface IslandLauncher {
  enabled: boolean;
  recordMicrophone: boolean;
  recordPcSound: boolean;
  apps: string[];
}

export interface IslandAgents {
  enabled: boolean;
  notifyDone: boolean;
  customAgents: string[];
}

export interface IslandApi {
  enabled: boolean;
  port: number;
}

export interface AccessibilityConfig {
  textSize: number;
  textSizeAuto: boolean;
  higherContrast: TriState;
  reduceMotion: TriState;
  longerNotices: boolean;
}

export interface AppRule {
  app: string;
  action: AppRuleAction;
}

export interface WebPin {
  name: string;
  url: string;
  color: string;
}

export interface TodoItem {
  text: string;
  done: boolean;
}

export type TodoOp =
  | { kind: "add"; text: string }
  | { kind: "toggle"; index: number; expectedText: string }
  | { kind: "edit"; index: number; expectedText: string; newText: string }
  | { kind: "move"; index: number; expectedText: string; delta: -1 | 1 }
  | { kind: "remove"; index: number; expectedText: string };

export interface IslandWidgets {
  enabled: boolean;
  chosen: WidgetKind[];
  timeFormat: TimeFormat;
  photosFolder: string;
  currencyWatch: string;
  sitesWatch: string;
  weatherLocation: string;
  textWidget: string;
  noteText: string;
  countdownTitle: string;
  countdownDate: string;
  worldClockCities: string[];
  todos: TodoItem[];
  focusMinutes: number;
  breakMinutes: number;
  weatherFahrenheit: boolean;
  statsFahrenheit: boolean;
  networkInBits: boolean;
  calendarIcsUrl: string;
  pingHost: string;
  reminders: Reminder[];
  reminderSound: ReminderSound;
  weatherLook: WeatherLook;
  tickers: string[];
  useMyLocation: boolean;
  desktop: DesktopWidget[];
  lockDesktop: boolean;
  snapDesktop: boolean;
}

export interface DesktopWidget {
  kind: WidgetKind;
  x: number;
  y: number;
  sizePercent: number;
  tint: string;
}

export interface Reminder {
  title: string;
  atUnix: number;
  done: boolean;
}

export interface IslandGames {
  gamerOverlay: boolean;
  everywhere: boolean;
  anyFullscreen: boolean;
  showFps: boolean;
  showFrametime: boolean;
  showCpu: boolean;
  showGpu: boolean;
  showRam: boolean;
  showNetwork: boolean;
  showUpload: boolean;
  showClock: boolean;
  showBars: boolean;
  background: GameStripBackground;
  appRules: AppRule[];
}

export interface IslandWeb {
  enabled: boolean;
  pins: WebPin[];
  extensions: string[];
  extensionFolders: string[];
}

export interface IslandCalls {
  enabled: boolean;
  callTimer: boolean;
  meetingCountdown: boolean;
  cameraEnabled: boolean;
}

export interface ScreenVideo {
  monitor: string;
  file: string;
}

export interface LiveWallpaperConfig {
  enabled: boolean;
  file: string;
  screens: ScreenVideo[];
  hue: number;
  saturation: number;
  brightness: number;
  contrast: number;
}

export interface IslandStreaming {
  obsEnabled: boolean;
  obsAuto: boolean;
  obsPort: number;
  obsPassword: string;
  chatOverlay: boolean;
  chatTwitch: string;
  chatYouTube: string;
  chatPopups: boolean;
  chatBackground: string;
  chatOpacity: number;
  chatTextColor: string;
  chatTextSize: number;
}

export interface IslandDeck {
  enabled: boolean;
}

export interface IslandTools {
  exportFolders: string;
  nightLightWarning: boolean;
}

export interface IslandConfig {
  shape: IslandShape;
  sizePercent: number;
  openSizePercent: number;
  topGap: number;
  cornerRoundness: number;
  surface: SurfaceTheme;
  glassBlur: number;
  accent: AccentColor;
  font: FontFamily;
  motion: MotionMode;
  position: IslandPosition;
  edgeMargin: number;
  sidePositionPercent: number;
  /** Empty for the main screen; otherwise the id of the chosen one. */
  monitor: string;
  allMonitors: boolean;
  hiddenUntilHover: boolean;
  reverseScroll: boolean;
  hideFromCaptures: boolean;
  glassInRecordings: boolean;
  hoverDelayMs: number;
  speed: IslandSpeed;
  slimWhenCovered: boolean;
  hideInFullscreen: boolean;
  idle: IslandIdle;
  openOn: IslandOpenOn;
  accessibility: AccessibilityConfig;
  music: IslandMusic;
  hud: IslandHud;
  notifications: IslandNotifications;
  shelf: IslandShelf;
  clipboard: IslandClipboard;
  controls: IslandControls;
  launcher: IslandLauncher;
  widgets: IslandWidgets;
  games: IslandGames;
  web: IslandWeb;
  calls: IslandCalls;
  liveWallpaper: LiveWallpaperConfig;
  streaming: IslandStreaming;
  agents: IslandAgents;
  aiLimits: boolean;
  hotkeys: IslandHotkeys;
  api: IslandApi;
  ignoreSensorApps: string[];
  deck: IslandDeck;
  tools: IslandTools;
}

/** Mirrors `pixel_config::Config`. */
export interface Config {
  version: number;
  language: Language;
  /** Draw on the CPU (WARP): avoids a black box or flicker on some drivers. */
  softwareRendering?: boolean;
  island?: IslandConfig;
  bar?: BarConfig;
}

export const DEFAULT_BAR: BarConfig = {
  enabled: true,
  style: "floating",
  position: "bottom",
  scale: 100,
  magnify: 146,
  magnifyEnabled: true,
  background: "glass",
  hideWhenIdle: false,
  hideOverMaximized: true,
  slideSpeed: "normal",
  batteryPercent: false,
  liquidOpen: true,
  minimal: false,
  showMusic: true,
  showTimer: true,
  showQuick: true,
  showClock: true,
  showBell: true,
  allScreens: true,
  appsPerScreen: true,
  appsMode: "ownscreen",
  previews: true,
  ownStart: true,
  winNumber: true,
  inputLanguage: true,
  allTrayIcons: false,
  hideWindowsTaskbar: false,
  autoHideOnSide: false,
  altTabAnimation: false,
  altTabStyle: "fan",
  widgets: {
    limits: true,
    weather: true,
    weatherCity: "",
    webs: [{ name: "GitHub", url: "https://github.com" }],
    song: false,
    github: false,
    devicesBattery: false,
    gif: false,
    followers: false,
    views: false,
    microphone: false,
    storage: false,
    trash: false,
    githubName: "",
    gifFile: "",
    followersAccount: "",
    viewsAccount: "",
    youtubeApiKey: "",
  },
};

export const DEFAULT_ISLAND: IslandConfig = {
  shape: "notch",
  sizePercent: 106,
  openSizePercent: 100,
  topGap: 6,
  cornerRoundness: 100,
  surface: "black",
  glassBlur: 50,
  accent: "white",
  font: "geist",
  motion: "balanced",
  position: "center",
  edgeMargin: 24,
  sidePositionPercent: 50,
  monitor: "",
  allMonitors: false,
  hiddenUntilHover: false,
  reverseScroll: false,
  hideFromCaptures: false,
  glassInRecordings: false,
  hoverDelayMs: 150,
  speed: "normal",
  slimWhenCovered: true,
  hideInFullscreen: true,
  idle: "clock",
  openOn: "last",
  accessibility: {
    textSize: 0,
    textSizeAuto: true,
    higherContrast: "system",
    reduceMotion: "system",
    longerNotices: false,
  },
  music: {
    enabled: true,
    visualizer: true,
    visualizerStyle: "pixels",
    albumColors: true,
    siteLogo: true,
    titleInPill: true,
    progress: "wave",
    mediaSourceMode: "all",
    mediaSourceApps: [],
    showLyrics: false,
    lyricsDrawerLook: "cover",
  },
  hud: {
    volume: true,
    replaceVolumeFlyout: true,
    brightness: true,
    battery: true,
    batteryEstimate: true,
    lockKeys: true,
    bluetooth: true,
    microphone: true,
    copied: false,
    downloads: true,
    privacyIndicator: true,
  },
  notifications: {
    enabled: true,
    panel: true,
    seconds: 5,
    clockTime: false,
  },
  shelf: {
    enabled: true,
    capturesToShelf: true,
    mediaInfoOnDrop: true,
    sendToPhone: true,
    phoneClipboard: true,
  },
  clipboard: {
    enabled: true,
    historySize: 12,
    keepHours: 10,
    listView: false,
    snippets: [],
  },
  controls: {
    enabled: true,
    powerRow: "auto",
  },
  launcher: {
    enabled: true,
    recordMicrophone: true,
    recordPcSound: true,
    apps: ["", "", "", "", "", ""],
  },
  widgets: {
    enabled: true,
    focusMinutes: 25,
    breakMinutes: 5,
    weatherFahrenheit: false,
    statsFahrenheit: false,
    networkInBits: false,
    calendarIcsUrl: "",
    pingHost: "1.1.1.1",
    reminders: [],
    reminderSound: "off",
    weatherLook: "minimal",
    tickers: [],
    useMyLocation: false,
    desktop: [],
    lockDesktop: false,
    snapDesktop: true,
    chosen: ["date", "timer", "weather", "stats"],
    timeFormat: "system",
    photosFolder: "",
    currencyWatch: "USD: EUR, GBP",
    sitesWatch: "",
    weatherLocation: "",
    textWidget: "Pixel Isla",
    noteText: "",
    countdownTitle: "",
    countdownDate: "",
    worldClockCities: ["", "", ""],
    todos: [],
  },
  games: {
    gamerOverlay: false,
    everywhere: false,
    anyFullscreen: false,
    showFps: true,
    showFrametime: false,
    showCpu: true,
    showGpu: true,
    showRam: true,
    showNetwork: true,
    showUpload: true,
    showClock: true,
    showBars: false,
    background: "black",
    appRules: [],
  },
  web: {
    enabled: false,
    pins: [
      { name: "YT Music", url: "https://music.youtube.com", color: "#7A1616" },
      { name: "YouTube", url: "https://www.youtube.com", color: "#7A1616" },
      { name: "Spotify", url: "https://open.spotify.com", color: "#14532D" },
    ],
    extensions: [],
    extensionFolders: [],
  },
  calls: {
    enabled: true,
    callTimer: true,
    meetingCountdown: true,
    cameraEnabled: true,
  },
  liveWallpaper: {
    enabled: false,
    file: "",
    screens: [],
    hue: 0,
    saturation: 100,
    brightness: 0,
    contrast: 100,
  },
  streaming: {
    obsEnabled: false,
    obsAuto: true,
    obsPort: 4455,
    obsPassword: "",
    chatOverlay: false,
    chatTwitch: "",
    chatYouTube: "",
    chatPopups: false,
    chatBackground: "#0B0B0C",
    chatOpacity: 92,
    chatTextColor: "#F5F5F7",
    chatTextSize: 14,
  },
  agents: {
    enabled: false,
    notifyDone: true,
    customAgents: [],
  },
  aiLimits: true,
  hotkeys: {
    toggle: "Ctrl+Alt+I",
    playPause: "Ctrl+Alt+K",
    hide: "Ctrl+Alt+U",
    screenshot: "Ctrl+Alt+S",
    micMute: "Ctrl+Alt+M",
    colorPick: "Ctrl+Alt+C",
    screenRecord: "Ctrl+Alt+Shift+R",
    nextOutput: "Ctrl+Alt+O",
    timer: "Ctrl+Alt+T",
    obsRecord: "Ctrl+Alt+R",
    obsStream: "",
    powerModes: "",
    newReminder: "",
    chat: "Ctrl+Alt+Shift+C",
    launcherSlots: ["", "", "", "", "", ""],
  },
  api: {
    enabled: true,
    port: 47824,
  },
  ignoreSensorApps: [],
  deck: { enabled: false },
  tools: { exportFolders: "", nightLightWarning: true },
};

export type IslandPatch = Omit<
  Partial<IslandConfig>,
  | "accessibility"
  | "music"
  | "hud"
  | "notifications"
  | "shelf"
  | "clipboard"
  | "controls"
  | "launcher"
  | "widgets"
  | "games"
  | "web"
  | "calls"
  | "liveWallpaper"
  | "streaming"
  | "agents"
  | "hotkeys"
  | "api"
  | "deck"
  | "tools"
> & {
  accessibility?: Partial<AccessibilityConfig>;
  music?: Partial<IslandMusic>;
  hud?: Partial<IslandHud>;
  notifications?: Partial<IslandNotifications>;
  shelf?: Partial<IslandShelf>;
  clipboard?: Partial<IslandClipboard>;
  controls?: Partial<IslandControls>;
  launcher?: Partial<IslandLauncher>;
  widgets?: Partial<IslandWidgets>;
  games?: Partial<IslandGames>;
  web?: Partial<IslandWeb>;
  calls?: Partial<IslandCalls>;
  liveWallpaper?: Partial<LiveWallpaperConfig>;
  streaming?: Partial<IslandStreaming>;
  agents?: Partial<IslandAgents>;
  hotkeys?: Partial<IslandHotkeys>;
  api?: Partial<IslandApi>;
  deck?: Partial<IslandDeck>;
  tools?: Partial<IslandTools>;
};

export type BarPatch = Omit<Partial<BarConfig>, "widgets"> & {
  widgets?: Partial<BarWidgets>;
};

export type SettingsPatch = Omit<Partial<Config>, "island" | "bar"> & {
  island?: IslandPatch;
  bar?: BarPatch;
};

export function mergeIslandPatch(
  older: IslandPatch | undefined,
  newer: IslandPatch | undefined,
): IslandPatch {
  const merged: IslandPatch = { ...older, ...newer };
  if (older?.accessibility && newer?.accessibility) {
    merged.accessibility = { ...older.accessibility, ...newer.accessibility };
  }
  if (older?.music && newer?.music) merged.music = { ...older.music, ...newer.music };
  if (older?.hud && newer?.hud) merged.hud = { ...older.hud, ...newer.hud };
  if (older?.notifications && newer?.notifications) {
    merged.notifications = { ...older.notifications, ...newer.notifications };
  }
  if (older?.shelf && newer?.shelf) merged.shelf = { ...older.shelf, ...newer.shelf };
  if (older?.clipboard && newer?.clipboard) {
    merged.clipboard = { ...older.clipboard, ...newer.clipboard };
  }
  if (older?.controls && newer?.controls) merged.controls = { ...older.controls, ...newer.controls };
  if (older?.launcher && newer?.launcher) merged.launcher = { ...older.launcher, ...newer.launcher };
  if (older?.widgets && newer?.widgets) merged.widgets = { ...older.widgets, ...newer.widgets };
  if (older?.games && newer?.games) merged.games = { ...older.games, ...newer.games };
  if (older?.web && newer?.web) merged.web = { ...older.web, ...newer.web };
  if (older?.calls && newer?.calls) merged.calls = { ...older.calls, ...newer.calls };
  if (older?.liveWallpaper && newer?.liveWallpaper) {
    merged.liveWallpaper = { ...older.liveWallpaper, ...newer.liveWallpaper };
  }
  if (older?.streaming && newer?.streaming) {
    merged.streaming = { ...older.streaming, ...newer.streaming };
  }
  if (older?.agents && newer?.agents) merged.agents = { ...older.agents, ...newer.agents };
  if (older?.hotkeys && newer?.hotkeys) merged.hotkeys = { ...older.hotkeys, ...newer.hotkeys };
  if (older?.api && newer?.api) merged.api = { ...older.api, ...newer.api };
  if (older?.deck && newer?.deck) merged.deck = { ...older.deck, ...newer.deck };
  if (older?.tools && newer?.tools) merged.tools = { ...older.tools, ...newer.tools };
  return merged;
}

export function resolveIsland(island?: IslandPatch): IslandConfig {
  return {
    ...DEFAULT_ISLAND,
    ...island,
    accessibility: { ...DEFAULT_ISLAND.accessibility, ...island?.accessibility },
    music: { ...DEFAULT_ISLAND.music, ...island?.music },
    hud: { ...DEFAULT_ISLAND.hud, ...island?.hud },
    notifications: { ...DEFAULT_ISLAND.notifications, ...island?.notifications },
    shelf: { ...DEFAULT_ISLAND.shelf, ...island?.shelf },
    clipboard: { ...DEFAULT_ISLAND.clipboard, ...island?.clipboard },
    controls: { ...DEFAULT_ISLAND.controls, ...island?.controls },
    launcher: { ...DEFAULT_ISLAND.launcher, ...island?.launcher },
    widgets: { ...DEFAULT_ISLAND.widgets, ...island?.widgets },
    games: { ...DEFAULT_ISLAND.games, ...island?.games },
    web: { ...DEFAULT_ISLAND.web, ...island?.web },
    calls: { ...DEFAULT_ISLAND.calls, ...island?.calls },
    liveWallpaper: { ...DEFAULT_ISLAND.liveWallpaper, ...island?.liveWallpaper },
    streaming: { ...DEFAULT_ISLAND.streaming, ...island?.streaming },
    agents: { ...DEFAULT_ISLAND.agents, ...island?.agents },
    hotkeys: { ...DEFAULT_ISLAND.hotkeys, ...island?.hotkeys },
    api: { ...DEFAULT_ISLAND.api, ...island?.api },
    deck: { ...DEFAULT_ISLAND.deck, ...island?.deck },
    tools: { ...DEFAULT_ISLAND.tools, ...island?.tools },
  };
}

export function mergeBarPatch(
  older: BarPatch | undefined,
  newer: BarPatch | undefined,
): BarPatch {
  const merged: BarPatch = { ...older, ...newer };
  if (older?.widgets && newer?.widgets) {
    merged.widgets = { ...older.widgets, ...newer.widgets };
  }
  return merged;
}

export function resolveBar(bar?: BarPatch): BarConfig {
  return {
    ...DEFAULT_BAR,
    ...bar,
    widgets: {
      ...DEFAULT_BAR.widgets,
      ...bar?.widgets,
      webs: bar?.widgets?.webs ?? DEFAULT_BAR.widgets.webs,
    },
  };
}

export function stripTodosFromPatch(patch: SettingsPatch): SettingsPatch {
  if (!patch.island?.widgets || !Object.hasOwn(patch.island.widgets, "todos")) {
    return patch;
  }
  const widgets = { ...patch.island.widgets };
  delete (widgets as Partial<IslandWidgets>).todos;
  const island: IslandPatch = { ...patch.island };
  if (Object.keys(widgets).length > 0) {
    island.widgets = widgets;
  } else {
    delete island.widgets;
  }
  return { ...patch, island };
}

export function mergeSettingsPatches(older: SettingsPatch | null, newer: SettingsPatch | null): SettingsPatch {
  const merged: SettingsPatch = { ...older, ...newer };
  if (older?.island && newer?.island) merged.island = mergeIslandPatch(older.island, newer.island);
  if (older?.bar && newer?.bar) merged.bar = mergeBarPatch(older.bar, newer.bar);
  return stripTodosFromPatch(merged);
}

/** Accepts only `http://` or `https://` URLs with a non-empty host. */
export function isValidWebUrl(raw: string): boolean {
  const trimmed = raw.trim();
  if (!trimmed || /[\s\u0000-\u001F\u007F]/.test(trimmed)) return false;
  try {
    const parsed = new URL(trimmed);
    return (parsed.protocol === "http:" || parsed.protocol === "https:")
      && parsed.hostname.length > 0
      && !parsed.username
      && !parsed.password;
  } catch {
    return false;
  }
}

const CHORD_MODIFIERS = new Set(["ctrl", "alt", "shift", "mayús", "win"]);
const REAL_CHORD_MODIFIERS = new Set(["ctrl", "alt", "win"]);

function isChordKey(part: string): boolean {
  if (part === "space" || part === "espacio") return true;
  if (/^[a-z0-9]$/.test(part)) return true;
  return /^f([1-9]|1[0-2])$/.test(part);
}

/** Matches `pixel_core::island::hotkey::parse`. */
export function isChord(text: string): boolean {
  const trimmed = text.trim();
  if (!trimmed) return false;
  let hasRealModifier = false;
  let keyCount = 0;
  for (const raw of trimmed.split("+")) {
    const part = raw.trim().toLowerCase();
    if (!part) return false;
    if (CHORD_MODIFIERS.has(part)) {
      if (REAL_CHORD_MODIFIERS.has(part)) hasRealModifier = true;
    } else if (isChordKey(part)) {
      keyCount += 1;
      if (keyCount > 1) return false;
    } else {
      return false;
    }
  }
  return hasRealModifier && keyCount === 1;
}

/** Accepts an integer TCP port in the unprivileged range 1024-65535. */
export function isPort(text: string): boolean {
  const trimmed = text.trim();
  if (!/^\d+$/.test(trimmed)) return false;
  const value = Number(trimmed);
  return Number.isInteger(value) && value >= 1024 && value <= 65535;
}

export const loadConfig = () => invoke<Config>("get_config");
/** `loadConfig` fails with this when the settings file is damaged. */
export const DAMAGED = "damaged";
/** The snippets on their way to disk; they outlive their section, so closing can wait for them. */
export const snippetSaves = { unsaved: null as string[] | null, last: Promise.resolve(true) };
export function saveSnippets(next: string[]): Promise<boolean> {
  snippetSaves.unsaved = next;
  snippetSaves.last = snippetSaves.last.then(async () => {
    try {
      await invoke("set_snippets", { snippets: next });
      if (snippetSaves.unsaved === next) snippetSaves.unsaved = null;
      return true;
    } catch {
      return false;
    }
  });
  return snippetSaves.last;
}
export const repairConfig = () => invoke<Config>("repair_config");
export const defaultConfig = () => invoke<Config>("default_config");
export const saveConfig = (patch: SettingsPatch) => invoke<Config>("set_config", { patch: stripTodosFromPatch(patch) });
export const applyTodoOp = (op: TodoOp) => invoke<TodoItem[]>("todo_op", { op });
export const getAutostart = () => invoke<boolean>("get_autostart");
export const setAutostart = (enabled: boolean) => invoke<void>("set_autostart", { enabled });

/** Current Windows values for display only; never merge these into Config. */
export interface WindowsPreferences {
  animations: boolean;
}

let windowsPreferencesRequest: Promise<WindowsPreferences> | undefined;
/** Coalesce overlapping focus/StrictMode reads, but reread after returning from Windows Settings. */
export const loadWindowsPreferences = () =>
  windowsPreferencesRequest ??= invoke<WindowsPreferences>("windows_preferences")
    .finally(() => { windowsPreferencesRequest = undefined; });
export const openAnimationSettings = () => invoke<void>("open_animation_settings");
export const openTaskbarSettings = () => invoke<void>("open_taskbar_settings");

/** The agents whose hooks Settings can write. */
export type AgentId = "claude" | "codex" | "antigravity";
export type AgentLinkState = "connected" | "notConnected" | "notFound" | "unreadable";

/** A copy of an agent's file saved before a change. */
export interface AgentBackup {
  name: string;
  /** `YYYYMMDD-HHMMSS` (UTC); empty for a copy made by an older version. */
  stamp: string;
}

export interface AgentLink {
  agent: AgentId;
  state: AgentLinkState;
  /** The file the hooks go in, for display. */
  path: string;
  /** The saved copies, newest first. */
  backups: AgentBackup[];
}

/** Whether each agent's file carries this island's hooks. */
export const agentHooksStatus = () => invoke<AgentLink[]>("agent_hooks_status");
/** Writes (after saving a copy) or removes only this island's entries; answers the new state. */
export const agentHooksConnect = (agent: AgentId) => invoke<AgentLink[]>("agent_hooks_connect", { agent });
export const agentHooksDisconnect = (agent: AgentId) => invoke<AgentLink[]>("agent_hooks_disconnect", { agent });
/** Puts a saved copy back (the current file is saved as a copy first). */
export const agentHooksRestore = (agent: AgentId, name: string) => invoke<AgentLink[]>("agent_hooks_restore", { agent, name });

/** `20261221-153000` as `2026-12-21 15:30 UTC`; the raw text if it is not a date. */
export function backupDate(stamp: string): string {
  const m = /^(\d{4})(\d{2})(\d{2})-(\d{2})(\d{2})\d{2}/.exec(stamp);
  return m ? `${m[1]}-${m[2]}-${m[3]} ${m[4]}:${m[5]} UTC` : stamp;
}

/** The names a user may give their own agent: short, one line, no URL characters. */
export function isAgentName(text: string): boolean {
  return /^[\p{L}\p{N}][\p{L}\p{N} ._-]{0,31}$/u.test(text.trim());
}

/** Pickers and checks that only the native side can do. */
export type PickKind = "video" | "app" | "json" | "gif" | "any";
export const pickFile = (kind: PickKind, title: string) => invoke<string | null>("pick_file", { kind, title });
export const pickFolder = (title: string) => invoke<string | null>("pick_folder", { title });
export const listProfiles = () => invoke<string[]>("list_profiles");
export const saveProfile = (name: string) => invoke<string[]>("save_profile", { name });
export const loadProfile = (name: string) => invoke<Config>("load_profile", { name });
export const deleteProfile = (name: string) => invoke<string[]>("delete_profile", { name });
/** The path written, or `null` if the user cancelled. */
export const backupSave = () => invoke<string | null>("backup_save");
export const backupRestore = () => invoke<Config | null>("backup_restore");
export const saveReport = (version: string) => invoke<string>("save_report", { version });
export interface ProcessStats {
  memoryBytes: number;
  cpuPercent: number;
}
export const processStats = () => invoke<ProcessStats>("process_stats");
export interface SettingsPalette {
  light: boolean;
  /** CSS variables that differ from the black theme of `styles.css`. */
  vars: Record<string, string>;
}
export const settingsPalette = (surface: SurfaceTheme) => invoke<SettingsPalette>("settings_palette", { surface });
export const obsInstalled = () => invoke<boolean>("obs_installed");
export const fpsCounterAllowed = () => invoke<boolean>("fps_counter_allowed");
export const allowFpsCounter = () => invoke<boolean>("allow_fps_counter");
export const openNotificationSettings = () => invoke<void>("open_notification_settings");
export interface Screen {
  id: string;
  name: string;
}
export const listScreens = () => invoke<Screen[]>("screens");
