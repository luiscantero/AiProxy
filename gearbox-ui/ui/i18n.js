/**
 * The texts of the app in the user's language. Each language is one file in locales/.
 *
 * To add a language, translate a copy of locales/en.json and add its code to LANGUAGES. The tests
 * check that nothing is missing.
 */
const I18n = (() => {
  const LANGUAGES = ["en", "de", "es"];
  const FALLBACK = "en";

  let language = FALLBACK;
  let texts = {};

  /** The chosen language, or else the first supported one the platform prefers, or else English. */
  function resolve(chosen, preferred) {
    if (LANGUAGES.includes(chosen)) return chosen;
    const codes = preferred.map(tag => tag.toLowerCase().split("-")[0]);
    return codes.find(code => LANGUAGES.includes(code)) ?? FALLBACK;
  }

  function set(code, content) {
    language = code;
    texts = content;
  }

  /** Loads a language. An empty choice follows the platform. */
  async function use(chosen) {
    const code = resolve(chosen, navigator.languages);
    const response = await fetch(`locales/${code}.json`);
    set(code, await response.json());
  }

  const find = key => key.split(".").reduce((node, name) => node?.[name], texts);

  /**
   * The text for a key such as "model.gone" as a list of pieces, with {placeholders} replaced.
   * Values may be DOM nodes. A text with plural forms picks one by the value of `count`.
   */
  function pieces(key, values = {}) {
    let text = find(key);
    if (typeof text === "object") {
      text = text[new Intl.PluralRules(language).select(values.count)] ?? text.other;
    }
    if (typeof text !== "string") return [key];
    return text.split(/\{(\w+)\}/)
      .map((piece, i) => i % 2 === 0 ? piece : values[piece] ?? `{${piece}}`)
      .filter(piece => piece !== "");
  }

  const t = (key, values) => pieces(key, values).join("");

  /** The text of a message: { key, values }, or a string that is shown as it is. */
  const describe = message => message?.key ? t(message.key, message.values) : String(message);

  const number = value => new Intl.NumberFormat(language, { maximumFractionDigits: 1 }).format(value);

  /** The name of a language in that language, such as "Deutsch". */
  function nameOf(code) {
    const name = new Intl.DisplayNames(code, { type: "language" }).of(code);
    return name.charAt(0).toLocaleUpperCase(code) + name.slice(1);
  }

  return { LANGUAGES, resolve, set, use, pieces, t, describe, number, nameOf, current: () => language };
})();

if (typeof module !== "undefined") module.exports = I18n;
