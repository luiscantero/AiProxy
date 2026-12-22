const { getCurrentWindow } = window.__TAURI__.window;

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

let current = null;
let busy = false;
let pinned = false;
let errored = false;
let view = null;
/** Where the proxy is and whether this app runs it: { url, hosting, local }. */
let proxy = null;

const READY_MESSAGES = {
  gears: "Shift a gear to re-route every request to that model.",
  models: "Checked models are offered to your editor."
};

// ----------------------------------------------------------------------
// Rendering
// ----------------------------------------------------------------------

function say(message, isError = false) {
  foot.textContent = message;
  foot.className = isError ? "foot err" : "foot";
  errored = isError;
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
  dot.className = isOnline === null ? "dot" : isOnline ? "dot online" : "dot offline";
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
      "Gearbox is disabled.",
      document.createElement("br"),
      "Set ", code, " to true in appsettings.json."
    ]);
    return;
  }

  const gears = state.gears ?? [];
  if (gears.length === 0) {
    notice(["No models yet.", document.createElement("br"), "Choose some on the Models tab."]);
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
  gearLine.append("GEAR · ");
  const bold = document.createElement("b");
  bold.textContent = isNeutral ? NEUTRAL : selected;
  gearLine.append(bold);

  const modelLine = document.createElement("div");
  modelLine.className = isNeutral ? "model neutral" : "model";
  modelLine.textContent = isNeutral
    ? "Neutral · client picks the model"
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
    cellButton(NEUTRAL, "Neutral", { active: isNeutral, neutral: true }),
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
  } catch (e) {
    proxy = null;
    online(false);
    say(String(e), true);
  }
  showHost(proxy !== null);
}

function showHost(reachable) {
  host.textContent = !proxy ? ""
    : !reachable ? `The proxy at ${proxy.url} is not running.`
    : proxy.hosting ? `This app runs the proxy at ${proxy.url}. Closing it stops the proxy.`
    : `Connected to the proxy at ${proxy.url}.`;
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
    showHost(true);
    takeOver.hidden = true;
    // A quiet poll leaves the footer alone, except when it is still showing a stale
    // error from a previous failure — the proxy is clearly back now.
    if (!quiet || errored) say(READY_MESSAGES[view]);
  } catch (e) {
    online(false);
    say(String(e), true);
    // The proxy this app was connected to is gone, for example because its console was closed.
    showHost(false);
    takeOver.hidden = proxy !== null && !proxy.local;
  }
}

async function shift(position) {
  if (busy) return;
  busy = true;
  if (current) render(current); // disable the pad while the shift is in flight
  try {
    render(await invoke("shift", { position }));
    online(true);
    say(`Engaged ${position}.`);
  } catch (e) {
    online(false);
    say(String(e), true);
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

settingsToggle.addEventListener("click", () => {
  settingsForm.hidden = !settingsForm.hidden;
  settingsToggle.classList.toggle("on", !settingsForm.hidden);
  if (!settingsForm.hidden) baseUrlInput.focus();
});

settingsForm.addEventListener("submit", async event => {
  event.preventDefault();
  try {
    const saved = await invoke("save_settings", { baseUrl: baseUrlInput.value });
    baseUrlInput.value = saved.baseUrl;
    settingsForm.hidden = true;
    settingsToggle.classList.remove("on");
    await ensureProxy();
    if (proxy) await refresh();
  } catch (e) {
    say(String(e), true);
  }
});

// Number keys engage a gear, N returns to Neutral. Unknown positions are ignored rather than
// sent to the proxy just to come back as a 404.
document.addEventListener("keydown", event => {
  if (view !== "gears" || event.target === baseUrlInput || !current?.enabled) return;
  const key = event.key.toUpperCase();
  const known = key === NEUTRAL
    || (current.gears ?? []).some(g => g.position.toUpperCase() === key);
  if (known) shift(key);
});

async function start() {
  const settings = await invoke("load_settings");
  baseUrlInput.value = settings.baseUrl;
  await ensureProxy();
  if (proxy) await refresh();
  else takeOver.hidden = false;
  setInterval(() => refresh(true), POLL_MS);
}

start();
