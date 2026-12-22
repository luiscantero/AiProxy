// Run with: node --test gearbox-ui/tests/i18n.test.mjs
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { test } from "node:test";

const I18n = createRequire(import.meta.url)("../ui/i18n.js");
const read = path => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");

const PLURAL_FORMS = ["zero", "one", "two", "few", "many", "other"];
const isPlural = node => Object.keys(node).every(name => PLURAL_FORMS.includes(name));

/** All texts of a language by key. The forms of a plural count as one text, joined together. */
function flatten(node, prefix = "") {
  return Object.entries(node).flatMap(([name, value]) => {
    const key = prefix + name;
    if (typeof value === "string") return [[key, value]];
    return isPlural(value) ? [[key, Object.values(value).join("\n")]] : flatten(value, `${key}.`);
  });
}

const files = Object.fromEntries(I18n.LANGUAGES.map(code => [code, JSON.parse(read(`ui/locales/${code}.json`))]));
const texts = Object.fromEntries(Object.entries(files).map(([code, file]) => [code, new Map(flatten(file))]));
const translations = I18n.LANGUAGES.filter(code => code !== "en");
const placeholders = text => [...new Set(text.match(/\{\w+\}/g))].sort();

test("every language file is offered in the settings", () => {
  const found = readdirSync(new URL("../ui/locales/", import.meta.url)).map(name => name.replace(".json", ""));
  assert.deepEqual(found.sort(), [...I18n.LANGUAGES].sort());
});

for (const code of translations) {
  test(`${code} has the same keys as English`, () => {
    assert.deepEqual([...texts[code].keys()].sort(), [...texts.en.keys()].sort());
  });

  test(`${code} uses the same placeholders as English`, () => {
    for (const [key, text] of texts.en) {
      assert.deepEqual(placeholders(texts[code].get(key)), placeholders(text), key);
    }
  });

  test(`${code} is translated`, () => {
    const same = [...texts.en].filter(([key, text]) => texts[code].get(key) === text).map(([key]) => key);
    // "PIN" is understood in German as well.
    assert.deepEqual(same, code === "de" ? ["app.pin"] : []);
  });
}

test("no text is empty or has stray spaces", () => {
  for (const code of I18n.LANGUAGES) {
    for (const [key, text] of texts[code]) assert.ok(text && text === text.trim(), `${code}: ${key}`);
  }
});

test("plural texts have the form that is used when no other fits", () => {
  for (const code of I18n.LANGUAGES) assert.ok(files[code].model.pending.other, code);
});

test("the code uses exactly the texts that exist", () => {
  const code = ["ui/index.html", "ui/main.js", "ui/models.js", "src-tauri/src/main.rs"].map(read).join("\n");
  const areas = Object.keys(files.en).join("|");
  const used = [...code.matchAll(new RegExp(`"((?:${areas})\\.[\\w.]+)"`, "g"))]
    .map(match => match[1])
    .filter(key => !key.endsWith(".json"));
  assert.deepEqual([...new Set(used)].sort(), [...texts.en.keys()].sort());
});

test("the page contains no fixed texts besides its name", () => {
  const body = read("ui/index.html").split("<body>")[1].replace(/<!--.*?-->/gs, "");
  const fixed = body.replace(/<[^>]*>/g, "\n").split("\n").map(line => line.trim()).filter(Boolean);
  assert.deepEqual(fixed, ["Model Shift"]);
  assert.doesNotMatch(body, /\s(title|placeholder|aria-label)="/);
});

test("follows the platform and falls back to English", () => {
  for (const [preferred, expected] of [
    [["de-DE", "en-US"], "de"],
    [["DE"], "de"],
    [["es-419"], "es"],
    [["fr-FR", "es-ES", "de"], "es"],
    [["en-GB", "de"], "en"],
    [["fr-FR", "ja"], "en"],
    [["des"], "en"],
    [[], "en"]
  ]) {
    assert.equal(I18n.resolve("", preferred), expected, preferred.join());
  }
});

test("a chosen language wins over the platform, unless it is unknown", () => {
  assert.equal(I18n.resolve("es", ["de-DE"]), "es");
  assert.equal(I18n.resolve("xx", ["de-DE"]), "de");
  assert.equal(I18n.resolve(undefined, ["de-DE"]), "de");
});

test("fills in placeholders, plurals and numbers in each language", () => {
  const seen = {};
  for (const code of I18n.LANGUAGES) {
    I18n.set(code, files[code]);
    seen[code] = [
      I18n.t("model.removed", { model: "gpt-6" }),
      I18n.t("model.pending", { count: 1 }),
      I18n.t("model.pending", { count: 2 }),
      I18n.number(1.05),
      I18n.nameOf(code)
    ];
  }
  assert.deepEqual(seen, {
    en: ["Removed gpt-6.", "1 model needs a decision", "2 models need a decision", "1.1", "English"],
    de: ["gpt-6 entfernt.", "Für 1 Modell ist eine Entscheidung nötig", "Für 2 Modelle ist eine Entscheidung nötig", "1,1", "Deutsch"],
    es: ["Se quitó gpt-6.", "1 modelo necesita una decisión", "2 modelos necesitan una decisión", "1,1", "Español"]
  });
});

test("keeps page elements intact and leaves unknown messages readable", () => {
  I18n.set("en", files.en);
  const bold = { tag: "b" };
  assert.deepEqual(I18n.pieces("model.gone", { model: bold }), [bold, " is no longer available"]);
  assert.equal(I18n.t("model.removed"), "Removed {model}.");
  assert.equal(I18n.t("no.such.text"), "no.such.text");
  assert.equal(I18n.describe({ key: "errors.keyMissing" }), "Enter an API key.");
  assert.equal(I18n.describe("The proxy's own words."), "The proxy's own words.");
});
