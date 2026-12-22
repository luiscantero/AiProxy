const { getCurrentWindow } = window.__TAURI__.window;
const { t, pieces } = I18n;

const NEUTRAL = "N";
const POLL_MS = 5000;

const app = document.getElementById("app");
const tabs = {
  gears: document.getElementById("tab-gears"),
  models: document.getElementById("tab-models")
};
const host = document.getElementById("host");
const takeOver = document.getElementById("take-over");
const foot = document.getElementById("foot");
const dot = document.getElementById("dot");
const pinButton = document.getElementById("pin");
const settingsToggle = document.getElementById("settings-toggle");
const settingsForm = document.getElementById("settings");
const baseUrlInput = document.getElementById("base-url");
const languageSelect = document.getElementById("language");

let current = null;
let busy = false;
let pinned = false;
/** What the footer shows: { message, isError }. */
let said = null;
let reachable = false;
let view = null;
/** Where the proxy is and whether this app runs it: { url, hosting, local }. */
let proxy = null;

const READY_MESSAGES = {
  gears: { key: "gears.ready" },
  models: { key: "model.ready" }
};

// ----------------------------------------------------------------------
// Rendering
// ----------------------------------------------------------------------

/** Shows a message: { key, values }, or a string that is shown as it is. */
function say(message, isError = false) {
  said = { message, isError };
  foot.textContent = I18n.describe(message);
  foot.className = isError ? "foot err" : "foot";
}

/** Shows every text in the current language. */
function localize() {
  document.documentElement.lang = I18n.current();
  for (const node of document.querySelectorAll("[data-i18n]")) node.textContent = t(node.dataset.i18n);
  for (const name of ["title", "placeholder", "aria-label"]) {
    for (const node of document.querySelectorAll(`[data-i18n-${name}]`)) {
      node.setAttribute(name, t(node.getAttribute(`data-i18n-${name}`)));
    }
  }

  const chosen = languageSelect.value;
  const platform = I18n.nameOf(I18n.resolve("", navigator.languages));
  languageSelect.replaceChildren(
    new Option(t("settings.automatic", { language: platform }), ""),
    ...I18n.LANGUAGES.map(code => new Option(I18n.nameOf(code), code)));
  languageSelect.value = chosen;

  showHost();
  if (current) render(current);
  Models.localize();
  if (said) say(said.message, said.isError);
}

function show(name) {
  view = name;
  app.hidden = name !== "gears";
  Models.panel.hidden = name !== "models";
  for (const [key, tab] of Object.entries(tabs)) {
    tab.classList.toggle("on", key === name);
    tab.setAttribute("aria-selected", String(key === name));
  }
  say(READY_MESSAGES[name]);
}

function online(isOnline) {
  reachable = isOnline;
  dot.className = isOnline ? "dot online" : "dot offline";
  showHost();
  // When a proxy on this machine is gone, for example because its console was closed, this app
  // can run it instead.
  takeOver.hidden = isOnline || (proxy !== null && !proxy.local);
}

function notice(html) {
  const div = document.createElement("div");
  div.className = "notice";
  div.append(...html);
  app.replaceChildren(div);
}

function cellButton(position, label, { active, neutral }) {
  const button = document.createElement("button");
  button.type = "button";
  button.className = "cell";
  if (neutral) button.classList.add("neutral-cell");
  if (active) button.classList.add("active");
  button.disabled = busy;

  const pos = document.createElement("span");
  pos.className = "pos";
  pos.textContent = position;

  const lbl = document.createElement("span");
  lbl.className = "lbl";
  lbl.textContent = label ?? "";

  button.append(pos, lbl);
  button.addEventListener("click", () => shift(position));
  return button;
}

function render(state) {
  current = state;

  if (!state.enabled) {
    const code = document.createElement("code");
    code.textContent = "Gearbox.Enabled";
    notice([
      t("gears.disabled"),
      document.createElement("br"),
      ...pieces("gears.enableHint", { setting: code })
    ]);
    return;
  }

  const gears = state.gears ?? [];
  if (gears.length === 0) {
    notice([t("gears.empty"), document.createElement("br"), t("gears.emptyHint")]);
    return;
  }
  const selected = state.selected ?? NEUTRAL;
  const isNeutral = selected.toUpperCase() === (state.neutral ?? NEUTRAL).toUpperCase();
  const active = gears.find(g => g.position.toLowerCase() === selected.toLowerCase());

  // Status readout.
  const status = document.createElement("div");
  status.className = "status";

  const gearLine = document.createElement("div");
  gearLine.className = "gear";
  gearLine.append(`${t("gears.current")} · `);
  const bold = document.createElement("b");
  bold.textContent = isNeutral ? NEUTRAL : selected;
  gearLine.append(bold);

  const modelLine = document.createElement("div");
  modelLine.className = isNeutral ? "model neutral" : "model";
  modelLine.textContent = isNeutral
    ? t("gears.passThrough")
    : (active ? (active.model || active.label || active.position) : "—");

  status.append(gearLine, modelLine);

  // H-pattern: odd gears on the top row, even on the bottom, Neutral spanning the middle.
  const top = [];
  const bottom = [];
  gears.forEach((g, i) => (i % 2 === 0 ? top : bottom).push(g));
  const columns = Math.max(top.length, bottom.length, 1);

  const makeRow = list => {
    const row = document.createElement("div");
    row.className = "row";
    row.style.gridTemplateColumns = `repeat(${columns}, 1fr)`;
    list.forEach(g => {
      const button = cellButton(g.position, g.label || g.model || "", {
        active: active && g.position.toLowerCase() === active.position.toLowerCase(),
        neutral: false
      });
      button.title = g.model || "";
      row.append(button);
    });
    for (let i = list.length; i < columns; i++) {
      row.append(document.createElement("span"));
    }
    return row;
  };

  const shifter = document.createElement("div");
  shifter.className = "shifter";
  shifter.append(
    makeRow(top),
    cellButton(NEUTRAL, t("gears.neutral"), { active: isNeutral, neutral: true }),
    makeRow(bottom)
  );

  app.replaceChildren(status, shifter);
}

// ----------------------------------------------------------------------
// Proxy calls
// ----------------------------------------------------------------------

/** Runs the proxy in this app, unless one is already running at the address. */
async function ensureProxy() {
  try {
    proxy = await invoke("ensure_proxy");
    online(true);
  } catch (e) {
    proxy = null;
    online(false);
    say(e, true);
  }
}

function showHost() {
  const key = !reachable ? "host.stopped" : proxy?.hosting ? "host.running" : "host.connected";
  host.textContent = proxy ? t(key, { url: proxy.url }) : "";
}

async function refresh(quiet = false) {
  if (busy) return;
  try {
    render(await invoke("fetch_state"));
    await Models.load();
    // Open on whatever needs the user: a retired model, or models when there are no gears.
    const noGears = !current.enabled || current.gears.length === 0;
    if (!view) show(Models.needsAttention() || noGears ? "models" : "gears");
    online(true);
    // A quiet poll leaves the footer alone, except when it is still showing a stale
    // error from a previous failure — the proxy is clearly back now.
    if (!quiet || said?.isError) say(READY_MESSAGES[view]);
  } catch (e) {
    online(false);
    say(e, true);
  }
}

async function shift(position) {
  if (busy) return;
  busy = true;
  if (current) render(current); // disable the pad while the shift is in flight
  try {
    render(await invoke("shift", { position }));
    online(true);
    say({ key: "gears.engaged", values: { position } });
  } catch (e) {
    online(false);
    say(e, true);
  } finally {
    busy = false;
    if (current) render(current);
  }
}

// ----------------------------------------------------------------------
// Chrome
// ----------------------------------------------------------------------

takeOver.addEventListener("click", async () => {
  await ensureProxy();
  if (proxy) await refresh();
});

tabs.gears.addEventListener("click", () => show("gears"));
tabs.models.addEventListener("click", () => show("models"));

pinButton.addEventListener("click", async () => {
  pinned = !pinned;
  pinButton.classList.toggle("on", pinned);
  await getCurrentWindow().setAlwaysOnTop(pinned);
});

function showSettings(visible) {
  settingsForm.hidden = !visible;
  settingsToggle.classList.toggle("on", visible);
  settingsToggle.setAttribute("aria-expanded", String(visible));
}

settingsToggle.addEventListener("click", () => {
  showSettings(settingsForm.hidden);
  if (!settingsForm.hidden) languageSelect.focus();
});

languageSelect.addEventListener("change", async () => {
  try {
    await I18n.use(languageSelect.value);
    localize();
    await invoke("save_language", { language: languageSelect.value });
    say({ key: "settings.saved" });
  } catch (e) {
    say(e, true);
  }
});

settingsForm.addEventListener("submit", async event => {
  event.preventDefault();
  try {
    const saved = await invoke("save_address", { baseUrl: baseUrlInput.value });
    baseUrlInput.value = saved.baseUrl;
    showSettings(false);
    await ensureProxy();
    if (proxy) await refresh();
  } catch (e) {
    say(e, true);
  }
});

// Number keys engage a gear, N returns to Neutral. Unknown positions are ignored rather than
// sent to the proxy just to come back as a 404.
document.addEventListener("keydown", event => {
  if (view !== "gears" || event.target.closest("input, select") || !current?.enabled) return;
  const key = event.key.toUpperCase();
  const known = key === NEUTRAL
    || (current.gears ?? []).some(g => g.position.toUpperCase() === key);
  if (known) shift(key);
});

async function start() {
  const settings = await invoke("load_settings");
  baseUrlInput.value = settings.baseUrl;
  await I18n.use(settings.language);
  localize();
  languageSelect.value = I18n.LANGUAGES.includes(settings.language) ? settings.language : "";
  say({ key: "app.connecting" });
  await ensureProxy();
  if (proxy) await refresh();
  setInterval(() => refresh(true), POLL_MS);
}

start();
