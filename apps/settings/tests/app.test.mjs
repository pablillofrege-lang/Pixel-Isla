import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { runInThisContext } from "node:vm";
import test from "node:test";
import * as React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { transformWithEsbuild } from "vite";

// Exercise the actual App and controls without WebView, registry, network or timers.
const source = fileURLToPath(new URL("../src/", import.meta.url));
const require = createRequire(import.meta.url);
const compiled = new Map();
for (const file of readdirSync(source).filter((name) => /\.tsx?$/.test(name))) {
  const filename = path.join(source, file);
  const { code } = await transformWithEsbuild(readFileSync(filename, "utf8"), filename, {
    format: "cjs", jsx: "automatic",
  });
  compiled.set(filename, runInThisContext(`(function(require,module,exports){${code}\n})`, { filename }));
}
const texts = Object.fromEntries(["en", "es", "fr", "zh", "hi", "ar", "bn", "pt"].map((language) => [
  language, JSON.parse(readFileSync(path.join(source, "i18n", `${language}.json`), "utf8")),
]));
const DEFAULT_ISLAND = {
  shape: "notch",
  sizePercent: 106,
  topGap: 6,
  hoverDelayMs: 150,
  speed: "normal",
  slimWhenCovered: true,
  hideInFullscreen: true,
  idle: "clock",
  openOn: "last",
  music: { enabled: true, visualizer: true, albumColors: true, progress: "wave" },
  hud: { volume: true, lockKeys: true, bluetooth: true },
  notifications: { enabled: true, seconds: 5 },
  aiLimits: true,
  hotkeys: { toggle: "Ctrl+Alt+I", playPause: "Ctrl+Alt+K", hide: "Ctrl+Alt+U" },
  api: { enabled: true, port: 47824 },
};
const DEFAULT_BAR = {
  enabled: true,
  style: "floating",
  scale: 100,
  magnify: 146,
  magnifyEnabled: true,
  background: "glass",
  hideOverMaximized: true,
  allScreens: true,
  appsPerScreen: true,
  previews: true,
  winNumber: true,
  widgets: {
    limits: true,
    weather: true,
    weatherCity: "",
    webs: [{ name: "GitHub", url: "https://github.com" }],
  },
};
const base = {
  version: 1,
  language: "en",
  island: DEFAULT_ISLAND,
  bar: DEFAULT_BAR,
};
const settle = async () => { for (let i = 0; i < 12; i++) await Promise.resolve(); };
function* elements(node) {
  if (Array.isArray(node)) { for (const child of node) yield* elements(child); }
  else if (React.isValidElement(node)) { yield node; yield* elements(node.props.children); }
}

function fixture(section = "general", config = {}, save = async () => {}, onTodoOp) {
  const states = [], refs = [], effects = [], timers = new Map(), calls = [], todoOps = [], listeners = new Map(), tauriListeners = new Map();
  let stateIndex = 0, refIndex = 0, nextTimer = 0, close;
  const loaded = {
    ...base,
    ...config,
    island: {
      ...DEFAULT_ISLAND,
      ...config.island,
      widgets: { todos: [], ...(config.island?.widgets ?? {}) },
    },
  };
  const browser = {
    addEventListener(event, callback) { assert.ok(!listeners.has(event)); listeners.set(event, callback); },
    removeEventListener(event) { listeners.delete(event); },
    setTimeout(callback, delay) { const id = ++nextTimer; timers.set(id, { callback, delay }); return id; },
    clearTimeout(id) { timers.delete(id); },
  };
  globalThis.window = browser;
  const hooks = {
    ...React,
    useState(initial) {
      const index = stateIndex++;
      if (!(index in states)) states[index] = index === 0 ? { ...loaded } : initial === "general" ? section : initial;
      return [states[index], (value) => { states[index] = typeof value === "function" ? value(states[index]) : value; }];
    },
    useRef(initial) { const index = refIndex++; return refs[index] ??= { current: initial }; },
    useCallback(callback) { return callback; },
    useEffect(callback) { effects.push(callback); },
  };
  const nativeWindow = {
    onCloseRequested(callback) { close = callback; return Promise.resolve(() => {}); },
    async destroy() { nativeWindow.destroyed = true; },
  };
  const applyDiskTodoOp = (op) => {
    const todos = [...(loaded.island?.widgets?.todos ?? [])];
    const resolveIdx = (index, expectedText) => {
      if (todos[index]?.text === expectedText) return index;
      const matches = todos.map((item, i) => (item.text === expectedText ? i : -1)).filter((i) => i !== -1);
      return matches.length === 1 ? matches[0] : -1;
    };
    if (op.kind === "add") {
      const clean = op.text.trim().slice(0, 80);
      if (clean && todos.length < 20) todos.push({ text: clean, done: false });
    } else if (op.kind === "toggle") {
      const i = resolveIdx(op.index, op.expectedText);
      if (i !== -1) todos[i] = { ...todos[i], done: !todos[i].done };
    } else if (op.kind === "edit") {
      const clean = op.newText.trim().slice(0, 80);
      const i = resolveIdx(op.index, op.expectedText);
      if (clean && i !== -1) todos[i] = { ...todos[i], text: clean };
    } else if (op.kind === "move") {
      const i = resolveIdx(op.index, op.expectedText);
      const t = i + op.delta;
      if (i !== -1 && t >= 0 && t < todos.length) {
        const [moved] = todos.splice(i, 1);
        todos.splice(t, 0, moved);
      }
    } else if (op.kind === "remove") {
      const i = resolveIdx(op.index, op.expectedText);
      if (i !== -1) todos.splice(i, 1);
    }
    loaded.island = { ...loaded.island, widgets: { ...loaded.island.widgets, todos } };
    return todos;
  };
  const mocks = {
    "@tauri-apps/api/app": { getVersion: async () => "0.1.0" },
    "@tauri-apps/api/event": {
      listen: async (event, callback) => {
        tauriListeners.set(event, callback);
        return () => { tauriListeners.delete(event); };
      },
    },
    "@tauri-apps/api/window": { getCurrentWindow: () => nativeWindow },
    "@tauri-apps/api/core": { invoke: async (command, args) => {
      switch (command) {
        case "get_config": if (globalThis.__damaged) throw "damaged"; return structuredClone(loaded);
        case "repair_config": globalThis.__damaged = false; return structuredClone(loaded);
        case "get_autostart": return false;
        case "default_config": return structuredClone(base);
        case "agent_hooks_status": return globalThis.__agentLinks ?? [];
        case "agent_hooks_restore": (globalThis.__agentRestores ??= []).push(args); return globalThis.__agentLinks ?? [];
        case "set_snippets": if (globalThis.__noSnippets) throw new Error("disk"); return args.snippets;
        case "set_config": calls.push({ ...args.patch }); return save(args.patch);
        case "todo_op": todoOps.push(args.op); return onTodoOp ? onTodoOp(args.op) : applyDiskTodoOp(args.op);
        default: throw new Error(`Unexpected native call: ${command}`);
      }
    } },
  };
  const modules = new Map();
  function load(filename) {
    if (modules.has(filename)) return modules.get(filename).exports;
    if (filename.endsWith(".json")) return JSON.parse(readFileSync(filename, "utf8"));
    const module = { exports: {} };
    modules.set(filename, module);
    compiled.get(filename)((id) => {
      if (id === "react" && filename === path.join(source, "App.tsx")) return hooks;
      if (id in mocks) return mocks[id];
      if (!id.startsWith(".")) return require(id);
      const resolved = path.resolve(path.dirname(filename), id);
      return load(compiled.has(`${resolved}.tsx`) ? `${resolved}.tsx` : compiled.has(`${resolved}.ts`) ? `${resolved}.ts` : resolved);
    }, module, module.exports);
    return module.exports;
  }
  const { App } = load(path.join(source, "App.tsx"));
  function render() {
    stateIndex = refIndex = 0; effects.length = 0;
    return App();
  }
  function find(predicate) { const node = [...elements(render())].find(predicate); assert.ok(node); return node; }
  return {
    calls, todoOps, timers, render, loaded, nativeWindow,
    external(patch) { Object.assign(loaded, patch); },
    async emit(event) { tauriListeners.get(event)?.({ event, payload: null }); await settle(); },
    async focus() { listeners.get("focus")?.(); await settle(); },
    async mount() { render(); const cleanup = effects.map((effect) => effect()); await settle(); return () => cleanup.forEach((fn) => fn?.()); },
    change(label, value) { find((node) => node.props.label === label && typeof node.props.onChange === "function").props.onChange(value); },
    button(text) { find((node) => node.type === "button" && node.props.children === text).props.onClick(); },
    /** A row's action button (ActionRow keeps its own button). */
    action(text) { find((node) => node.props.button === text && typeof node.props.onClick === "function").props.onClick(); },
    load(name) { return load(path.join(source, name)); },
    body() { return find((node) => node.props.className === "content-body"); },
    fire(delay) { for (const [id, timer] of [...timers]) if (timer.delay === delay) { timers.delete(id); timer.callback(); } },
    async close() { let prevented = false; await close({ preventDefault() { prevented = true; } }); return prevented; },
  };
}

test("each section renders only its own controls, in every language", () => {
  const markers = {
    general: "genAppRulesHint", accessibility: "accContrastHint", appearance: "islandSurfaceHint", island: "islandHoverDelayHint",
    bar: "barEnabledHint", tabs: "islandShelfEnabledHint", widgets: "islandWidgetsIcsHint", wallpaper: "wallVideoHint",
    calls: "islandCallsEnabledHint", streaming: "strTwitchHint", games: "gameFpsCounterHint", agents: "agentsEnabledHint",
    tools: "toolExportFoldersHint", shortcuts: "keysIntro", about: "aboutWrongHint",
  };
  for (const language of Object.keys(texts)) {
    for (const section of Object.keys(markers)) {
      const view = fixture(section, { language });
      const body = view.body();
      const html = renderToStaticMarkup(body);
      assert.doesNotMatch(html, /section\s*===|\)\s*:\s*section/);
      for (const [other, key] of Object.entries(markers)) {
        const escaped = renderToStaticMarkup(React.createElement("span", null, texts[language][key])).slice(6, -7);
        assert.equal(html.includes(escaped), other === section, `${language}/${section}: ${other}`);
      }
      assert.equal(body.key, section, "navigation resets the scroll container");
    }
  }
});

test("header displays Pixel Isla 0.1.0", async () => {
  const view = fixture("general");
  const unmount = await view.mount();
  try {
    const html = renderToStaticMarkup(view.render());
    assert.match(html, /Pixel Isla/);
    assert.match(html, /0\.1\.0/);
  } finally { unmount(); }
});

test("failed writes remain retryable and prevent closing until saved", async () => {
  let fail = true;
  const view = fixture("island", {}, async () => { if (fail) throw new Error("disk busy"); });
  const unmount = await view.mount();
  try {
    view.change(texts.en.islandHudVolume, false);
    view.fire(60);
    await settle();
    assert.equal(await view.close(), true);
    assert.equal(view.calls.length, 2);
    const alert = [...elements(view.render())].find((node) => node.props.className === "save-alert");
    assert.ok(renderToStaticMarkup(alert).includes(texts.en.saveError));
    assert.ok(![...elements(view.body())].includes(alert), "the notice does not scroll away with the section");
    fail = false;
    assert.equal(await view.close(), false);
    assert.deepEqual(view.calls, Array(3).fill({ island: { hud: { volume: false } } }));
    assert.ok(!renderToStaticMarkup(view.render()).includes(texts.en.saveError));
  } finally { unmount(); }
});

test("if nothing can be saved the window can still be closed, only on purpose", async () => {
  const view = fixture("island", {}, async () => { throw new Error("no permission"); });
  const unmount = await view.mount();
  try {
    view.change(texts.en.islandHudVolume, false);
    view.fire(60);
    await settle();
    assert.ok(!renderToStaticMarkup(view.render()).includes(texts.en.closeWithoutSaving));
    assert.equal(await view.close(), true);
    view.button(texts.en.closeWithoutSaving);
    assert.equal(view.nativeWindow.destroyed, true);
  } finally { unmount(); }
});

test("a damaged file says so and can be repaired without losing what was just chosen", async () => {
  globalThis.__damaged = true;
  const view = fixture("island", {}, async () => { if (globalThis.__damaged) throw new Error("damaged"); });
  const unmount = await view.mount();
  try {
    assert.ok(renderToStaticMarkup(view.render()).includes(texts.en.configDamaged));
    view.change(texts.en.islandHudVolume, false);
    view.fire(60);
    await settle();
    assert.equal(view.calls.length, 1);
    view.button(texts.en.configRepair);
    await settle(); await settle();
    assert.equal(view.calls.length, 2, "the choice is written again on the new file");
    const html = renderToStaticMarkup(view.render());
    assert.ok(!html.includes(texts.en.configDamaged) && !html.includes(texts.en.saveError));
    assert.deepEqual(view.calls.at(-1), { island: { hud: { volume: false } } });
  } finally { globalThis.__damaged = false; unmount(); }
});

test("a file damaged while the window is open is noticed on the next save", async () => {
  const view = fixture("island", {}, async () => { if (globalThis.__damaged) throw "damaged"; });
  const unmount = await view.mount();
  try {
    globalThis.__damaged = true;
    view.change(texts.en.islandHudVolume, false);
    view.fire(60);
    await settle();
    assert.ok(renderToStaticMarkup(view.render()).includes(texts.en.configDamaged));
  } finally { globalThis.__damaged = false; unmount(); }
});

test("trying again with nothing left to write shows what the file says", async () => {
  const view = fixture("widgets", {}, undefined, async () => { throw new Error("disk"); });
  const unmount = await view.mount();
  try {
    [...elements(view.body())].find((node) => typeof node.props.onOp === "function").props.onOp({ kind: "add", text: "Pan" });
    await settle(); await settle();
    view.external({ language: "es" });
    view.button(texts.en.saveRetry);
    await settle(); await settle();
    const root = view.render();
    assert.equal(root.props.lang, "es", "read again from disk");
    assert.ok(!renderToStaticMarkup(root).includes(texts.es.saveError));
  } finally { unmount(); }
});

test("a lost task is not hidden by a later one that is saved", async () => {
  const finish = [];
  const view = fixture("widgets", {}, undefined, (op) => new Promise((resolve, reject) => {
    finish.push(() => (op.text === "Pan" ? reject(new Error("disk")) : resolve([])));
  }));
  const unmount = await view.mount();
  try {
    const { onOp } = [...elements(view.body())].find((node) => typeof node.props.onOp === "function").props;
    onOp({ kind: "add", text: "Pan" }); onOp({ kind: "add", text: "Leche" });
    await settle();
    const closing = view.close();
    await settle(); finish[0](); await settle(); await settle(); finish[1]();
    assert.equal(await closing, true);
  } finally { unmount(); }
});

test("closing stays while a snippet is not saved, and trying again saves it", async () => {
  const view = fixture("tabs");
  const unmount = await view.mount();
  try {
    globalThis.__noSnippets = true;
    void view.load("config.ts").saveSnippets(["Hola"]);
    assert.equal(await view.close(), true);
    assert.ok(renderToStaticMarkup(view.render()).includes(texts.en.closeWithoutSaving));
    globalThis.__noSnippets = false;
    view.button(texts.en.saveRetry);
    await settle(); await settle();
    assert.equal(await view.close(), false);
  } finally { globalThis.__noSnippets = false; unmount(); }
});

test("closing waits for a task that is still being saved, and stays if it is lost", async () => {
  for (const lost of [false, true]) {
    let finish;
    const view = fixture("widgets", {}, undefined, () => new Promise((resolve, reject) => {
      finish = () => (lost ? reject(new Error("disk")) : resolve([{ text: "Pan", done: false }]));
    }));
    const unmount = await view.mount();
    try {
      [...elements(view.body())].find((node) => typeof node.props.onOp === "function")
        .props.onOp({ kind: "add", text: "Pan" });
      await settle();
      let closed = false;
      const closing = view.close().then((prevented) => { closed = true; return prevented; });
      await settle();
      assert.equal(closed, false, "it must wait");
      finish();
      assert.equal(await closing, lost);
      if (lost) assert.equal(await view.close(), false, "the second time it closes");
    } finally { unmount(); }
  }
});

test("a queued newer choice wins over an earlier failed write", async () => {
  let rejectFirst;
  const view = fixture("island", {}, () => view.calls.length === 1
    ? new Promise((_, reject) => { rejectFirst = reject; }) : Promise.resolve());
  const unmount = await view.mount();
  try {
    view.change(texts.en.islandHudVolume, false);
    view.fire(60);
    await settle();
    view.change(texts.en.islandHudVolume, true);
    view.change(texts.en.islandHudBrightness, false);
    view.fire(60);
    rejectFirst(new Error("disk busy"));
    await settle();
    assert.deepEqual(view.calls, [
      { island: { hud: { volume: false } } },
      { island: { hud: { volume: true, brightness: false } } },
    ]);
    assert.equal(await view.close(), false);
    assert.equal(view.calls.length, 2, "the obsolete value must not be replayed on close");
  } finally { unmount(); }
});

test("confirming reset cancels its old confirmation timer", async () => {
  const view = fixture("general");
  const unmount = await view.mount();
  try {
    view.action(texts.en.resetButton);
    assert.equal([...view.timers.values()].filter((timer) => timer.delay === 4000).length, 1);
    view.action(texts.en.resetConfirm);
    assert.equal([...view.timers.values()].filter((timer) => timer.delay === 4000).length, 0);
    await settle();
    view.action(texts.en.resetButton);
    assert.equal([...view.timers.values()].filter((timer) => timer.delay === 4000).length, 1);
  } finally { unmount(); }
});

test("all translations have complete keys and intact placeholders", () => {
  const placeholders = (text) => [...text.matchAll(/\{[^}]+\}/g)].map(([match]) => match).sort();
  for (const [language, catalog] of Object.entries(texts)) {
    assert.deepEqual(Object.keys(catalog).sort(), Object.keys(texts.en).sort(), language);
    for (const [key, original] of Object.entries(texts.en)) {
      const value = catalog[key];
      assert.equal(typeof value, "string");
      assert.ok(value.trim(), `${language}/${key}`);
      assert.deepEqual(placeholders(value), placeholders(original), `${language}/${key}`);
    }
  }
});

test("language uses one dropdown and changing it preserves other preferences", async () => {
  for (const language of Object.keys(texts)) {
    const view = fixture("general", { language });
    const control = [...elements(view.body())].find((node) => node.props.label === texts[language].language && typeof node.props.onChange === "function");
    const html = renderToStaticMarkup(control);
    assert.match(html, /<select /);
    assert.doesNotMatch(html, /radiogroup/);
    assert.equal((html.match(/<option /g) ?? []).length, 9);
    for (const other of Object.keys(texts)) {
      view.change(texts[language].language, other);
      view.fire(60); await settle();
      assert.deepEqual(view.calls.at(-1), { language: other });
      const root = view.render();
      assert.equal(root.props.lang, other);
      assert.equal(root.props.dir, other === "ar" ? "rtl" : "ltr");
      view.change(texts[other].language, language);
      view.fire(60); await settle();
    }
  }
});

test("the appearance section saves only the nested choice that changed", async () => {
  const view = fixture("appearance");
  view.change(texts.en.islandShape, "island");
  view.fire(60);
  await settle();
  assert.deepEqual(view.calls.at(-1), { island: { shape: "island" } });
});

test("two quick appearance edits travel in one patch", async () => {
  const view = fixture("appearance");
  view.change(texts.en.islandSize, 120);
  view.change(texts.en.islandProgress, "simple");
  view.fire(60);
  await settle();
  assert.deepEqual(view.calls.at(-1), { island: { sizePercent: 120, music: { progress: "simple" } } });
});

test("the gap from the top only applies to the floating shape", () => {
  const notch = fixture("appearance", { island: { ...DEFAULT_ISLAND, shape: "notch" } });
  const notchRow = [...elements(notch.body())].find(
    (node) => node.props.label === texts.en.islandTopGap && "open" in node.props,
  );
  assert.equal(notchRow.props.open, false);

  const floating = fixture("appearance", { island: { ...DEFAULT_ISLAND, shape: "island" } });
  const floatingRow = [...elements(floating.body())].find(
    (node) => node.props.label === texts.en.islandTopGap && "open" in node.props,
  );
  assert.equal(floatingRow.props.open, true);
});

const SECTION_IDS = [
  "general", "accessibility", "appearance", "island", "bar", "tabs", "widgets", "wallpaper",
  "calls", "streaming", "games", "agents", "tools", "shortcuts", "about",
];
const SECTION_TITLES = Object.fromEntries(SECTION_IDS.map((id) => [id, `section${id[0].toUpperCase() + id.slice(1)}`]));
const NP_TITLES_ES = [
  "General", "Accesibilidad", "Apariencia", "Isla", "Barra de tareas", "Pestañas", "Widgets", "Fondo de pantalla",
  "Llamadas", "Streaming", "Juegos", "Agentes de IA", "Herramientas", "Atajos", "Acerca de",
];

test("the window has its fifteen sections in order", () => {
  const view = fixture("general", { language: "es" });
  const nodes = [...elements(view.render())].filter((node) => node.type?.name === "NavItem");
  assert.deepEqual(nodes.map((node) => node.props.section), SECTION_IDS);
  assert.deepEqual(nodes.map((node) => node.props.children), NP_TITLES_ES);
  for (const key of Object.values(SECTION_TITLES)) assert.equal(typeof texts.en[key], "string", key);
});

test("the live preview is fixed above Accessibility, Appearance and Island only", () => {
  for (const id of SECTION_IDS) {
    const view = fixture(id);
    const html = renderToStaticMarkup(view.render());
    assert.equal(html.includes("live-preview"), ["accessibility", "appearance", "island"].includes(id), id);
  }
});

test("a shortcut is saved only through the capture box's own Save", async () => {
  const view = fixture("shortcuts");
  const field = (label) => [...elements(view.body())].find((node) => node.props.label === label && typeof node.props.onSave === "function");
  field(texts.en.keyToggle).props.onSave("Ctrl+Alt+J");
  view.fire(60);
  await settle();
  assert.deepEqual(view.calls.at(-1), { island: { hotkeys: { toggle: "Ctrl+Alt+J" } } });
  field(texts.en.keyNewReminder).props.onSave("Ctrl+Alt+Y");
  field(texts.en.keySlot.replace("{n}", "3")).props.onSave("Ctrl+Alt+3");
  view.fire(60);
  await settle();
  const last = view.calls.at(-1).island.hotkeys;
  assert.equal(last.newReminder, "Ctrl+Alt+Y");
  assert.deepEqual(last.launcherSlots, ["", "", "Ctrl+Alt+3", "", "", ""]);
  field(texts.en.keyToggle).props.onSave("");
  view.fire(60);
  await settle();
  assert.deepEqual(view.calls.at(-1), { island: { hotkeys: { toggle: "" } } });
});

test("Shortcuts lists the 14 actions and the six launcher spaces", () => {
  const view = fixture("shortcuts");
  const fields = [...elements(view.body())].filter((node) => typeof node.props.onSave === "function" && node.props.texts);
  assert.equal(fields.length, 20);
  assert.equal(new Set(fields.map((node) => node.props.label)).size, 20);
});

test("the key capture turns a combination into a chord and Backspace clears it", () => {
  const view = fixture("shortcuts");
  const { capture, chordKey } = view.load("HotkeyField.tsx");
  const { isChord } = view.load("config.ts");
  const press = (code, key, mods = {}) => capture({ code, key, ctrlKey: false, altKey: false, shiftKey: false, metaKey: false, ...mods });
  assert.deepEqual(press("KeyJ", "j", { ctrlKey: true, altKey: true }), { kind: "chord", text: "Ctrl+Alt+J" });
  assert.deepEqual(press("KeyR", "R", { ctrlKey: true, altKey: true, shiftKey: true }), { kind: "chord", text: "Ctrl+Alt+Shift+R" });
  assert.deepEqual(press("Digit3", "3", { ctrlKey: true, metaKey: true }), { kind: "chord", text: "Ctrl+Win+3" });
  assert.deepEqual(press("F9", "F9", { altKey: true }), { kind: "chord", text: "Alt+F9" });
  assert.deepEqual(press("Space", " ", { ctrlKey: true }), { kind: "chord", text: "Ctrl+Space" });
  assert.deepEqual(press("ControlLeft", "Control", { ctrlKey: true }), { kind: "partial", text: "Ctrl" });
  assert.deepEqual(press("Backspace", "Backspace"), { kind: "clear" });
  assert.deepEqual(press("Escape", "Escape"), { kind: "cancel" });
  assert.deepEqual(press("Enter", "Enter"), { kind: "confirm" });
  assert.deepEqual(press("Minus", "-", { ctrlKey: true }), { kind: "unsupported" });
  assert.equal(chordKey("KeyA"), "A");
  // A bare key or Shift alone is not a shortcut the island would register.
  assert.equal(isChord("J"), false);
  assert.equal(isChord("Shift+J"), false);
  for (const text of ["Ctrl+Alt+J", "Ctrl+Alt+Shift+R", "Ctrl+Win+3", "Alt+F9", "Ctrl+Space"]) assert.equal(isChord(text), true, text);
});

test("the port is saved only inside its range", async () => {
  const view = fixture("tools");
  const row = () => [...elements(view.body())].find((node) => node.props.label === texts.en.islandApiPort && node.props.field);
  const { field } = row().props;
  for (const bad of ["80", "70000", "47900.5", "abc"]) assert.equal(field.validate(bad), false, bad);
  assert.equal(field.validate("47900"), true);
  field.onSave("47900");
  view.fire(60);
  await settle();
  assert.deepEqual(view.calls, [{ island: { api: { port: 47900 } } }]);
  assert.equal(typeof view.calls[0].island.api.port, "number");
});

test("Save fields hold their text until Save: counts, folders and channels", async () => {
  const view = fixture("tabs");
  const find = (label) => [...elements(view.body())].find((node) => node.props.label === label && node.props.field);
  const size = find(texts.en.islandClipboardSize).props.field;
  assert.equal(size.validate("4"), false);
  assert.equal(size.validate("101"), false);
  assert.equal(size.validate("20"), true);
  size.onSave("20");
  view.fire(60);
  await settle();
  assert.deepEqual(view.calls.at(-1), { island: { clipboard: { historySize: 20 } } });
  const streaming = fixture("streaming");
  const twitch = [...elements(streaming.body())].find((node) => node.props.label === texts.en.strTwitch && node.props.field);
  twitch.props.field.onSave("some_channel");
  streaming.fire(60);
  await settle();
  assert.deepEqual(streaming.calls.at(-1), { island: { streaming: { chatTwitch: "some_channel" } } });
});

test("the text size picks Same as Windows or a step", async () => {
  const view = fixture("accessibility");
  view.change(texts.en.accTextSize, "2");
  view.fire(60);
  await settle();
  assert.deepEqual(view.calls.at(-1), { island: { accessibility: { textSizeAuto: false, textSize: 2 } } });
  view.change(texts.en.accTextSize, "system");
  view.fire(60);
  await settle();
  assert.deepEqual(view.calls.at(-1), { island: { accessibility: { textSizeAuto: true } } });
});

test("dependent options are dimmed, not hidden, while their switch is off", () => {
  const open = (section, label, config = {}) => [...elements(fixture(section, config).body())].find((node) => node.props.label === label && "open" in node.props).props.open;
  assert.equal(open("games", texts.en.islandGamesBackground), false);
  assert.equal(open("games", texts.en.islandGamesBackground, { island: { ...DEFAULT_ISLAND, games: { gamerOverlay: true } } }), true);
  assert.equal(open("island", texts.en.islandEdgeMargin), false, "centered: no edge margin");
  assert.equal(open("island", texts.en.islandEdgeMargin, { island: { ...DEFAULT_ISLAND, position: "left" } }), true);
  assert.equal(open("island", texts.en.islandSidePosition), false);
  assert.equal(open("island", texts.en.islandSidePosition, { island: { ...DEFAULT_ISLAND, position: "rightedge" } }), true);
  assert.equal(open("bar", texts.en.barStyle, { bar: { ...DEFAULT_BAR, enabled: false } }), false);
  assert.equal(open("streaming", texts.en.strObsPort), false);
});

test("the widget gallery adds in order and never goes past four", async () => {
  const view = fixture("widgets", { island: { ...DEFAULT_ISLAND, widgets: { chosen: ["date", "timer", "weather", "stats"] } } });
  const cards = () => [...elements(view.body())].filter((node) => node.props.className === "widget-card");
  assert.equal(cards().length, 25);
  assert.equal(cards().filter((node) => node.props["aria-pressed"]).length, 4);
  // Four chosen: a fifth does nothing; removing one keeps the order of the rest.
  cards()[4].props.onClick();
  view.fire(60);
  await settle();
  assert.deepEqual(view.calls, []);
  cards()[0].props.onClick();
  view.fire(60);
  await settle();
  assert.deepEqual(view.calls.at(-1), { island: { widgets: { chosen: ["timer", "weather", "stats"] } } });
});

test("a reminder is read as a time and a title", () => {
  const { parseReminder } = fixture("general").load("reminder.ts");
  const now = new Date(2026, 11, 21, 18, 0, 0);
  const at = (text) => parseReminder(text, now);
  assert.deepEqual(at("20m leche"), { title: "leche", atUnix: Math.floor(now.getTime() / 1000) + 1200 });
  assert.equal(at("2h llamar").atUnix - Math.floor(now.getTime() / 1000), 7200);
  assert.equal(new Date(at("19:30 llamar a mamá").atUnix * 1000).getHours(), 19);
  assert.equal(new Date(at("19:30 llamar a mamá").atUnix * 1000).getDate(), 21);
  assert.equal(new Date(at("9:00 stand-up").atUnix * 1000).getDate(), 22, "a time already past means tomorrow");
  assert.equal(new Date(at("mañana 9:00 stand-up").atUnix * 1000).getDate(), 22);
  assert.equal(at("llamar"), null);
  assert.equal(at("25:00 mal"), null);
  assert.equal(at("20m"), null);
});

test("General offers profiles and backups, and About the report and the meter", () => {
  const nodes = (section) => [...elements(fixture(section, { language: "en" }).body())];
  const general = nodes("general");
  assert.ok(general.some((node) => node.props.label === texts.en.genProfileSave));
  assert.ok(general.some((node) => node.props.button === texts.en.genBackupSaveButton));
  assert.ok(general.some((node) => node.props.button === texts.en.genBackupRestoreButton));
  const about = nodes("about");
  assert.ok(about.some((node) => node.props.button === texts.en.aboutSaveReport));
  assert.ok(about.some((node) => node.type?.name === "Meter"));
});

const searchModule = () => fixture("general").load("search.ts");

test("the search index is read from what each section shows", () => {
  const { settingsOf } = searchModule();
  let total = 0;
  for (const id of SECTION_IDS) {
    const entries = settingsOf(fixture(id).body());
    assert.ok(entries.length >= 2, id);
    assert.equal(new Set(entries.map((entry) => entry.label)).size, entries.length, `${id}: repeated names`);
    total += entries.length;
  }
  assert.ok(total >= 250, `expected about 250 options; found ${total}`);
});

test("search matches names and descriptions without regard to case or accents", () => {
  const { searchSettings, settingsOf } = searchModule();
  const sectionsOf = (language) => SECTION_IDS.map((id) => ({
    section: id,
    title: texts[language][SECTION_TITLES[id]],
    settings: () => settingsOf(fixture(id, { language }).body()),
  }));
  const find = (language, query) => searchSettings(sectionsOf(language), query);
  assert.deepEqual(find("es", "").map(({ section }) => section), SECTION_IDS);
  assert.equal(find("es", "   ").length, 15);
  assert.ok(find("es", "cristal").some(({ section }) => ["island", "appearance", "streaming"].includes(section)));
  const open = find("es", "CUANDO SE ABRE").find(({ section }) => section === "general");
  assert.ok(open.settings.includes(texts.es.islandOpenOn));
  assert.deepEqual(find("en", "zzzz"), []);
  assert.deepEqual(searchSettings([{ section: "about", title: "Zeta", settings: () => [] }], "zet"), [{ section: "about", settings: [] }]);
  for (const language of Object.keys(texts)) {
    assert.ok(find(language, texts[language].keyToggle).some(({ section }) => section === "shortcuts"), language);
  }
});

test("typing in the search box filters the menu and a result opens its section", () => {
  const view = fixture("general", { language: "es" });
  const nodes = () => [...elements(view.render())];
  const menu = () => nodes().filter((node) => node.type?.name === "NavItem").map((node) => node.props.section);
  const box = () => nodes().find((node) => node.type === "input" && node.props.type === "search");
  assert.equal(box().props["aria-label"], texts.es.searchPlaceholder);
  assert.deepEqual(menu(), SECTION_IDS);
  box().props.onChange({ target: { value: "puerto" } });
  assert.ok(menu().includes("tools") && menu().includes("streaming"));
  // "Puerto" is also OBS's port in Streaming: the last match belongs to Tools.
  const result = nodes().filter((node) => node.props.className === "nav-result" && node.props.children === texts.es.islandApiPort).at(-1);
  assert.ok(result);
  assert.equal(view.body().key, "general", "typing alone never leaves the current section");
  result.props.onClick();
  assert.equal(view.body().key, "tools");
  box().props.onChange({ target: { value: "nada que exista" } });
  assert.deepEqual(menu(), []);
  assert.ok(renderToStaticMarkup(view.render()).includes(texts.es.searchEmpty));
  box().props.onKeyDown({ key: "Escape" });
  assert.deepEqual(menu(), SECTION_IDS);
});

const HOTKEY_LABELS = (t) => [
  t.keyToggle, t.keyPlayPause, t.keyTimer, t.keyHide, t.keyMicMute, t.keyObsRecord, t.keyObsStream, t.keyNextOutput,
  t.keyPowerModes, t.keyColorPick, t.keyScreenshot, t.keyScreenRecord, t.keyNewReminder, t.keyChat,
];

test("every option has a description under its title, but the few that stay bare", () => {
  const t = texts.en;
  const bare = new Set([t.islandWidgetsBreakMinutes, t.widgetFahrenheit, t.widgetThirdCity, t.islandApiPort, t.strTextSize, t.genProfileSave === "" ? "" : t.reset, t.wallResetScreens, ...HOTKEY_LABELS(t)]);
  const rows = ["Row", "SubRow", "ToggleRow", "SliderRow", "SegRow", "SelectRow", "ActionRow", "SaveRow", "CustomRow", "SwatchRow"];
  for (const id of SECTION_IDS) {
    for (const node of elements(fixture(id).body())) {
      if (!rows.includes(node.type?.name) || node.props.hideLabel) continue;
      const { label, hint } = node.props;
      if (hint || bare.has(label) || label.startsWith(`${t.tabSlot} `) || /^Open launcher space \d$/.test(label)) continue;
      if (id === "general" && node.type?.name === "CustomRow") continue; // saved profile names
      if (id === "wallpaper" && node.type?.name === "ActionRow") continue; // one row per screen
      assert.fail(`${id}: «${label}» has no description`);
    }
  }
});

test("the bar section saves only the changed bar preference", async () => {
  const view = fixture("bar");
  view.change(texts.en.barStyle, "notch");
  view.change(texts.en.barScale, 140);
  view.fire(60);
  await settle();
  assert.deepEqual(view.calls.at(-1), { bar: { style: "notch", scale: 140 } });
});

test("changing one bar widget preserves custom webs and city in state", async () => {
  const customWebs = [
    { name: "GitHub", url: "https://github.com" },
    { name: "Docs", url: "https://docs.rs" },
  ];
  const view = fixture("bar", {
    bar: {
      ...DEFAULT_BAR,
      widgets: {
        limits: true,
        weather: true,
        weatherCity: "Sevilla",
        webs: customWebs,
      },
    },
  });
  view.change(texts.en.barWidgetsLimits, false);
  const editor = [...elements(view.body())].find((node) => node.type?.name === "WebShortcutsEditor");
  assert.ok(editor);
  assert.deepEqual(editor.props.items, customWebs);
  const city = [...elements(view.body())].find((node) => node.props.label === texts.en.barWidgetsCity && typeof node.props.onChange === "function");
  assert.ok(city);
  assert.equal(city.props.value, "Sevilla");
});

test("weather city commits only on blur or Enter, never on each keystroke", () => {
  const view = fixture("bar");
  const cityControl = [...elements(view.body())].find((node) => node.props.label === texts.en.barWidgetsCity && typeof node.props.onChange === "function");
  assert.ok(cityControl);
  // PreferenceInput commits on blur/Enter, never on each keystroke.
  assert.equal(cityControl.type?.name, "PreferenceInput");
});

test("the Alt+Tab options save only what changed and the style waits for the switch", async () => {
  const view = fixture("bar");
  view.change(texts.en.barAltTab, true);
  // «Style» is also the name of the shape of the bar: pick the control by its options.
  const styles = [...elements(view.render())].find((node) => node.props.options?.some?.((option) => option.value === "flip3d"));
  styles.props.onChange("ring");
  view.fire(60);
  await settle();
  assert.deepEqual(view.calls.at(-1), { bar: { altTabAnimation: true, altTabStyle: "ring" } });
  const row = (fx) => [...elements(fx.body())].find((node) => node.props.options?.some?.((option) => option.value === "flip3d") && "open" in node.props);
  assert.equal(row(fixture("bar")).props.open, false, "the style row is dimmed while the switch is off");
  assert.equal(row(view).props.open, true);
});

test("the agents section saves nested choices and adds and removes own agents by name", async () => {
  const view = fixture("agents");
  view.change(texts.en.agentsEnabled, true);
  view.fire(60);
  await settle();
  assert.deepEqual(view.calls.at(-1), { island: { agents: { enabled: true } } });
  const nodes = () => [...elements(view.render())];
  // Typing a name enables the Add button; an invalid or repeated one does not.
  const field = () => nodes().find((node) => node.props.label === texts.en.agentsCustomAdd && node.props.placeholder);
  const add = () => nodes().find((node) => node.type === "button" && node.props.children === texts.en.agentsCustomButton);
  assert.equal(add().props.disabled, true);
  field().props.onChange("mi-bot");
  assert.equal(add().props.disabled, false);
  add().props.onClick();
  view.fire(60);
  await settle();
  assert.deepEqual(view.calls.at(-1), { island: { agents: { customAgents: ["mi-bot"] } } });
  field().props.onChange("<script>");
  assert.equal(add().props.disabled, true);
});

test("a saved copy of an agent's file can be picked and restored, and an unreadable file blocks Connect", async () => {
  globalThis.__agentRestores = [];
  globalThis.__agentLinks = [
    { agent: "claude", state: "connected", path: "C:\\demo\\settings.json", backups: [
      { name: "settings.json.pixelisla-backup-20261221-153000", stamp: "20261221-153000" },
      { name: "settings.json.pixelisla-backup-20261220-090000", stamp: "20261220-090000" },
    ] },
    { agent: "codex", state: "unreadable", path: "C:\\demo\\hooks.json", backups: [] },
  ];
  try {
    const view = fixture("agents");
    const unmount = await view.mount();
    try {
      const nodes = () => [...elements(view.render())];
      const restore = nodes().filter((node) => node.type === "button" && node.props.children === texts.en.agentRestore);
      assert.equal(restore.length, 1, "only the agent with copies offers it");
      restore[0].props.onClick();
      await settle();
      // The newest copy is the one picked until the user picks another.
      assert.deepEqual(globalThis.__agentRestores.at(-1), { agent: "claude", name: "settings.json.pixelisla-backup-20261221-153000" });
      const pick = nodes().find((node) => node.props.options?.some?.((option) => option.label === "2026-12-20 09:00 UTC"));
      pick.props.onChange("settings.json.pixelisla-backup-20261220-090000");
      nodes().find((node) => node.type === "button" && node.props.children === texts.en.agentRestore).props.onClick();
      await settle();
      assert.equal(globalThis.__agentRestores.at(-1).name, "settings.json.pixelisla-backup-20261220-090000");
      const connect = nodes().filter((node) => node.type === "button" && node.props.children === texts.en.agentConnect);
      assert.ok(connect.some((node) => node.props.disabled === true), "Connect is off for the unreadable file");
      assert.match(renderToStaticMarkup(view.body()), new RegExp(texts.en.agentUnreadable));
    } finally { unmount(); }
  } finally { delete globalThis.__agentLinks; delete globalThis.__agentRestores; }
});

test("tabs section omits the Deck switch while legacy deck config still loads", () => {
  const view = fixture("tabs", { island: { ...DEFAULT_ISLAND, deck: { enabled: true } } });
  const html = renderToStaticMarkup(view.body());
  assert.ok(!html.includes(texts.en.tabDeck));
  assert.ok(!html.includes(texts.en.tabDeckHint));
  const { resolveIsland } = view.load("config.ts");
  const resolved = resolveIsland({ ...DEFAULT_ISLAND, deck: { enabled: true } });
  assert.equal(resolved.deck.enabled, true);
});

test("widgets section sends incremental todo_op commands, preserves island checkmarks even after a failed save, and refreshes on external config-changed", async () => {
  const initialTodos = [
    { text: "Comprar pan", done: false },
    { text: "Segunda", done: false },
  ];
  let failSave = true;
  const view = fixture(
    "widgets",
    { island: { ...DEFAULT_ISLAND, widgets: { todos: structuredClone(initialTodos) } } },
    async () => { if (failSave) throw new Error("disk busy"); },
  );
  const { TodosEditor, MAX_TODOS, MAX_TODO_LENGTH } = view.load("editors.tsx");
  assert.equal(MAX_TODOS, 20);
  assert.equal(MAX_TODO_LENGTH, 80);

  const html = renderToStaticMarkup(view.body());
  assert.ok(html.includes(texts.en.groupTodos));
  assert.ok(html.includes("<ul "));
  assert.ok(html.includes('aria-live="polite"'));
  assert.ok(html.includes("Comprar pan"));

  const unmount = await view.mount();
  try {
    // 1. Trigger a general setting save that fails (leaves pending patch in App.tsx).
    view.change(texts.en.widgetsDesktopLock, true);
    view.fire(60);
    await settle();
    assert.equal(view.calls.length, 1);
    assert.equal(view.calls[0].island?.widgets?.todos, undefined, "set_config must never carry todos");

    // 2. Island marks "Comprar pan" on disk while Settings still holds the old unchecked copy.
    view.loaded.island.widgets.todos[0].done = true;

    // 3. Settings adds a new task via onOp (from its stale copy): island's checkmark MUST survive.
    const todosEditor = [...elements(view.render())].find((n) => n.type === TodosEditor);
    assert.ok(todosEditor, "WidgetsSection renders TodosEditor");
    await todosEditor.props.onOp({ kind: "add", text: "Llamar" });
    await settle();
    assert.deepEqual(view.todoOps.at(-1), { kind: "add", text: "Llamar" });

    const afterAdd = [...elements(view.render())].find((n) => n.type === TodosEditor);
    assert.deepEqual(afterAdd.props.todos, [
      { text: "Comprar pan", done: true },
      { text: "Segunda", done: false },
      { text: "Llamar", done: false },
    ]);

    // 4. Now disk recovers and the previously failed general save retries on close: still no todos!
    failSave = false;
    assert.equal(await view.close(), false);
    for (const call of view.calls) {
      assert.equal(call.island?.widgets?.todos, undefined, "retried set_config must never carry todos");
    }

    // 5. External config-changed event refreshes todos without polling.
    view.loaded.island.widgets.todos[1].done = true;
    await view.emit("config-changed");
    const afterExternal = [...elements(view.render())].find((n) => n.type === TodosEditor);
    assert.equal(afterExternal.props.todos[1].done, true);
  } finally {
    unmount();
  }

  // Verify full list disables adding new tasks.
  const fullTodos = Array.from({ length: MAX_TODOS }, (_, i) => ({ text: `T${i}`, done: false }));
  const fullView = fixture("widgets", {
    island: { ...DEFAULT_ISLAND, widgets: { todos: fullTodos } },
  });
  const fullHtml = renderToStaticMarkup(fullView.body());
  assert.match(fullHtml, new RegExp(`aria-label="${texts.en.todoAdd}"[^>]*disabled=""`));
});

test("TodosEditor keeps stable keys, follows focus on move/remove, keeps focus on Enter, and announces via aria-live", () => {
  // Mount TodosEditor directly with a minimal hook harness to test focus, Enter, and announcements.
  const states = [], refs = [], effects = [], ops = [];
  let stateIndex = 0, refIndex = 0;
  let todos = [
    { text: "Uno", done: false },
    { text: "Dos", done: false },
    { text: "Tres", done: false },
  ];
  const hooks = {
    ...React,
    useState(initial) {
      const i = stateIndex++;
      if (!(i in states)) states[i] = initial;
      return [states[i], (v) => { states[i] = typeof v === "function" ? v(states[i]) : v; }];
    },
    useRef(initial) { const i = refIndex++; return refs[i] ??= { current: initial }; },
    useEffect(cb) { effects.push(cb); },
  };
  const filename = path.join(source, "editors.tsx");
  const mod = { exports: {} };
  compiled.get(filename)((id) => {
    if (id === "react") return hooks;
    if (!id.startsWith(".")) return require(id);
    return {};
  }, mod, mod.exports);
  const { TodosEditor, MAX_TODOS } = mod.exports;

  let focusedEl = null;
  const elMap = new WeakMap();
  const makeEl = (tag, label, disabled = false) => {
    const el = { tag, label, disabled, focused: false, blurred: false, focus() { focusedEl = el; el.focused = true; }, blur() { el.blurred = true; } };
    return el;
  };
  const renderEditor = () => {
    stateIndex = refIndex = 0;
    effects.length = 0;
    const tree = TodosEditor({
      texts: texts.es,
      todos,
      onOp: (op) => { ops.push(op); },
    });
    // Attach mock refs so focus effects can run.
    for (const node of elements(tree)) {
      const ref = node.props?.ref;
      if (typeof ref === "function") {
        const el = makeEl(node.type, node.props["aria-label"], Boolean(node.props.disabled));
        elMap.set(node, el);
        ref(el);
      } else if (ref && typeof ref === "object" && "current" in ref) {
        const el = makeEl(node.type, node.props["aria-label"], Boolean(node.props.disabled));
        elMap.set(node, el);
        ref.current = el;
      }
    }
    for (const eff of effects) eff();
    return tree;
  };

  let tree = renderEditor();
  const rows = () => [...elements(tree)].filter((n) => n.type === "li");
  const initialKeys = rows().map((li) => li.key);
  assert.equal(initialKeys.length, 3);
  assert.equal(new Set(initialKeys).size, 3, "each row has a unique stable key");

  // Press ↑ on "Tres" (index 2 -> 1).
  const upBtns = [...elements(tree)].filter((n) => n.type === "button" && n.props["aria-label"]?.startsWith(texts.es.todoMoveUp));
  upBtns[2].props.onClick();
  assert.deepEqual(ops.at(-1), { kind: "move", index: 2, expectedText: "Tres", delta: -1 });
  todos = [todos[0], todos[2], todos[1]];
  tree = renderEditor();
  const movedKeys = rows().map((li) => li.key);
  assert.equal(movedKeys[1], initialKeys[2], "stable key followed moved item Tres");
  assert.equal(focusedEl?.label, `${texts.es.todoMoveUp}: Tres`, "focus followed Tres's ↑ button");
  const live = [...elements(tree)].find((n) => n.props["aria-live"] === "polite");
  assert.ok(live.props.children.includes("Tres") && live.props.children.includes("2"), "aria-live announced move");

  // Press Enter in "Uno" input: commits edit WITHOUT calling blur().
  const textInputs = [...elements(tree)].filter((n) => n.type === "input" && n.props.type === "text" && n.props["aria-label"]?.startsWith(texts.es.todoTextLabel));
  const unoInput = textInputs[0];
  let prevented = false;
  let blurred = false;
  unoInput.props.onFocus();
  unoInput.props.onChange({ target: { value: "Uno editado" } });
  tree = renderEditor();
  const editedInput = [...elements(tree)].filter((n) => n.type === "input" && n.props.type === "text" && n.props["aria-label"]?.startsWith(texts.es.todoTextLabel))[0];
  editedInput.props.onKeyDown({
    key: "Enter",
    nativeEvent: { isComposing: false },
    preventDefault() { prevented = true; },
    currentTarget: { blur() { blurred = true; } },
  });
  assert.equal(prevented, true);
  assert.equal(blurred, false, "Enter must not blur the input");
  assert.deepEqual(ops.at(-1), { kind: "edit", index: 0, expectedText: "Uno", newText: "Uno editado" });

  // Remove last item ("Dos", index 2) -> focus goes to neighbor ("Tres", index 1) and announces removal.
  const removeBtns = [...elements(tree)].filter((n) => n.type === "button" && n.props["aria-label"]?.startsWith(texts.es.editorRemove));
  removeBtns[2].props.onClick();
  assert.deepEqual(ops.at(-1), { kind: "remove", index: 2, expectedText: "Dos" });
  todos = [todos[0], todos[1]];
  tree = renderEditor();
  assert.equal(focusedEl?.label, `${texts.es.todoTextLabel} 2`, "focus moved to neighbor row after deleting last item");
  const liveAfterRemove = [...elements(tree)].find((n) => n.props["aria-live"] === "polite");
  assert.ok(liveAfterRemove.props.children.includes("Dos"), "aria-live announced removal");

  // Remove remaining items until empty -> focus goes to add input.
  todos = [{ text: "Solo", done: false }];
  tree = renderEditor();
  const soloRemove = [...elements(tree)].find((n) => n.type === "button" && n.props["aria-label"]?.startsWith(texts.es.editorRemove));
  soloRemove.props.onClick();
  todos = [];
  tree = renderEditor();
  assert.equal(focusedEl?.label, texts.es.todoAdd, "focus moved to add input when list becomes empty");

  // Reaching 20 tasks announces the limit.
  todos = Array.from({ length: MAX_TODOS - 1 }, (_, i) => ({ text: `T${i}`, done: false }));
  tree = renderEditor();
  const addInput = [...elements(tree)].find((n) => n.props["aria-label"] === texts.es.todoAdd);
  addInput.props.onChange({ target: { value: "Veinte" } });
  tree = renderEditor();
  const addBtn = [...elements(tree)].find((n) => n.type === "button" && n.props.children === texts.es.editorAdd);
  addBtn.props.onClick();
  todos = [...todos, { text: "Veinte", done: false }];
  tree = renderEditor();
  const liveLimit = [...elements(tree)].find((n) => n.props["aria-live"] === "polite");
  assert.ok(liveLimit.props.children.includes("20"), "aria-live announced reaching 20 tasks");
});

test("hidden inputs stay inside their row, so a click never scrolls the whole window away", () => {
  const css = readFileSync(path.join(source, "styles.css"), "utf8");
  const positioned = (selector) => [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)].some(([, selectors, body]) =>
    selectors.replace(/\/\*[\s\S]*?\*\//g, "").split(",").some((one) => one.trim() === selector)
      && /position:\s*relative/.test(body));
  // An absolute `.sr-only` input with no positioned ancestor hangs from the page
  // itself: focusing it scrolls the page and the title bar leaves the window.
  for (const selector of [".content-body", ".segment", ".swatch", ".visual-choice"]) {
    assert.ok(positioned(selector), `${selector} must be position: relative`);
  }
});
