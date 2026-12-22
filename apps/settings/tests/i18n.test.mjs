import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { createRequire } from "node:module";
import test from "node:test";
import { transformWithEsbuild } from "vite";

const filename = fileURLToPath(new URL("../src/i18n.ts", import.meta.url));
const { code } = await transformWithEsbuild(readFileSync(filename, "utf8"), filename, { format: "cjs" });
const module = { exports: {} };
new Function("require", "module", "exports", code)(createRequire(filename), module, module.exports);
const { resolveLanguage, textsFor } = module.exports;

test("automatic language resolves supported Windows regional locales and falls back safely", () => {
  for (const [tag, expected] of [
    ["es-PE", "es"], ["en-GB", "en"], ["fr-CA", "fr"], ["zh-Hans-CN", "zh"],
    ["hi-IN", "hi"], ["ar-SA", "ar"], ["ar-EG", "ar"], ["bn-BD", "bn"],
    ["bn-IN", "bn"], ["pt-BR", "pt"], ["pt-PT", "pt"], ["PT_br", "pt"],
    ["de-DE", "en"], ["constructor", "en"], ["", "en"],
  ]) assert.equal(resolveLanguage("auto", tag), expected, tag);
});

test("an explicit language always wins over Windows without losing the choice", () => {
  for (const language of ["en", "es", "fr", "zh", "hi", "ar", "bn", "pt"]) {
    assert.equal(resolveLanguage(language, "de-DE"), language);
    assert.ok(textsFor(language).language);
  }
});

// es.json is the reference: every other language must carry exactly its keys.
const dictionaries = Object.fromEntries(
  ["en", "es", "fr", "zh", "hi", "ar", "bn", "pt"].map((language) => [
    language, JSON.parse(readFileSync(new URL(`../src/i18n/${language}.json`, import.meta.url), "utf8")),
  ]),
);
const TRANSLATED_LANGUAGES = ["fr", "zh", "hi", "ar", "bn", "pt"];
const placeholders = (text) => (String(text).match(/\{[a-zA-Z]+\}/g) || []).sort().join(" ");

test("every language has exactly the keys of es.json, so none falls back to English", () => {
  const keys = Object.keys(dictionaries.es).sort();
  for (const language of Object.keys(dictionaries)) {
    assert.deepEqual(Object.keys(dictionaries[language]).sort(), keys, `keys of ${language}.json`);
  }
});

test("translations keep the placeholders and the | separated parts of es.json", () => {
  for (const language of Object.keys(dictionaries)) {
    for (const [key, spanish] of Object.entries(dictionaries.es)) {
      const text = dictionaries[language][key];
      assert.equal(placeholders(text), placeholders(spanish), `${language}.${key} placeholders`);
      if (spanish.includes("|")) {
        assert.equal(text.split("|").length, spanish.split("|").length, `${language}.${key} parts`);
      }
    }
  }
});

// English text left as it is in another language is only allowed for brands, product
// names and words that are the same in that language.
const ENGLISH_WORDS_KEPT = new Set([
  "Claude Code", "Codex", "Antigravity", "Hermes", "Pixel Isla Start", "Alt+Tab", "Flip 3D",
  "Chroma", "Rosé", "Sakura", "HUD", "PC Deck", "OBS Studio", "GIF", "Web", "Widgets",
  "Normal", "Simple", "Pixels", "Original", "Saturation", "Fahrenheit", "Ticker", "Monitor",
  "Volume", "Port", "Style", "Transparent", "Date", "Position", "Notifications", "Agents",
  "Surface", "Graphite", "Accent", "Violet", "Orange", "Extensions", "Pause", "Zoom",
  "Downloads", "Minimal", "https://example.com",
]);

test("no text is left in English in a translated language unless it is a name or a shared word", () => {
  for (const language of TRANSLATED_LANGUAGES) {
    for (const [key, english] of Object.entries(dictionaries.en)) {
      if (dictionaries[language][key] === english) {
        assert.ok(ENGLISH_WORDS_KEPT.has(english), `${language}.${key} is still English: "${english}"`);
      }
    }
  }
});

test("no key is empty in any language and refined slim/hide hints carry the updated meaning", () => {
  for (const [language, dict] of Object.entries(dictionaries)) {
    for (const [key, value] of Object.entries(dict)) {
      assert.ok(String(value).trim().length > 0, `${language}.${key} must not be empty`);
    }
  }
  const slimEdgeToken = {
    es: "borde",
    en: "edge",
    fr: "bord",
    pt: "borda",
    zh: "边缘",
    hi: "किनारे",
    ar: "حافة",
    bn: "কিনারায়",
  };
  const hidePerScreenToken = {
    es: "cada pantalla",
    en: "each screen",
    fr: "chaque écran",
    pt: "cada tela",
    zh: "每块屏幕",
    hi: "हर स्क्रीन",
    ar: "كل شاشة",
    bn: "প্রতিটি স্ক্রিনের",
  };
  for (const [language, token] of Object.entries(slimEdgeToken)) {
    assert.ok(
      dictionaries[language].islandSlimHint.includes(token),
      `${language}.islandSlimHint should mention the screen edge (${token})`,
    );
  }
  for (const [language, token] of Object.entries(hidePerScreenToken)) {
    assert.ok(
      dictionaries[language].barHideOverMaximizedHint.includes(token),
      `${language}.barHideOverMaximizedHint should mention per-screen behavior (${token})`,
    );
  }
});
