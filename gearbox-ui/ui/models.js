const { invoke } = window.__TAURI__.core;

/** The "Models" tab: choose models and decide what stands in for retired ones. */
const Models = (() => {
  const panel = document.getElementById("models");
  const attention = document.getElementById("attention");
  const list = document.getElementById("model-list");
  const filter = document.getElementById("filter");
  const refreshButton = document.getElementById("refresh");
  const badge = document.getElementById("badge");

  let state = null;
  /** The connection being set up: { provider, code } or { provider } while entering a key. */
  let connecting = null;
  let rendered = "";
  let busy = false;

  // The proxy lists selected models first. Rows keep the place they first had, so ticking one
  // does not move the others under the pointer.
  const places = new Map();
  function place(provider, model) {
    const key = `${provider.name}/${model.id}`;
    if (!places.has(key)) places.set(key, places.size);
    return places.get(key);
  }

  function element(tag, className, ...children) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    node.append(...children);
    return node;
  }

  const tokens = n => n >= 1e6 ? `${+(n / 1e6).toFixed(1)}M` : `${Math.round(n / 1000)}K`;
  const retired = provider => provider.models.filter(m => m.selected && m.retired);
  const usable = provider => provider.models.filter(m => !m.retired);
  const needsAttention = () => (state?.providers ?? []).some(p => retired(p).length > 0);

  const wordsOf = id => id.toLowerCase().split(/[-_:/ ]/);
  const familyOf = id => wordsOf(id)[0];

  // Any model can stand in, since a provider may drop a whole family. Relatives come first, then
  // the models already in use.
  function candidates(provider, id) {
    const family = familyOf(id);
    const words = new Set(wordsOf(id));
    const score = m => wordsOf(m.id).filter(w => words.has(w)).length;
    const models = usable(provider)
      .filter(m => m.id !== id)
      .sort((a, b) => score(b) - score(a) || a.id.localeCompare(b.id));

    const related = models.filter(m => familyOf(m.id) === family);
    const others = models.filter(m => familyOf(m.id) !== family);
    return [
      [`Other ${family} models`, related],
      ["Models you use", others.filter(m => m.selected)],
      ["More models", others.filter(m => !m.selected)]
    ].filter(([, group]) => group.length > 0);
  }

  function modelPicker(provider, from, chosen) {
    const select = element("select", "input");
    select.setAttribute("aria-label", `Model to use instead of ${from}`);
    if (!chosen) {
      const placeholder = new Option("Choose a model…", "", true, true);
      placeholder.disabled = true;
      select.add(placeholder);
    }
    for (const [label, models] of candidates(provider, from)) {
      const group = element("optgroup", "",
        ...models.map(m => new Option(m.id, m.id, false, m.id === chosen)));
      group.label = label;
      select.append(group);
    }
    select.disabled = busy;
    select.addEventListener("change", () => change(
      "replace_model",
      { provider: provider.name, from, to: select.value },
      `${select.value} now answers for ${from}.`));
    return select;
  }

  function removeModel(provider, model) {
    const dropped = provider.replacements.filter(r => r.to === model.id).map(r => r.from);
    change(
      "select_model",
      { provider: provider.name, model: model.id, selected: false },
      dropped.length > 0
        ? `Removed ${model.id}, and ${dropped.join(", ")} with it.`
        : `Removed ${model.id}.`);
  }

  function alertCard(provider, model) {
    const family = familyOf(model.id);
    const familyIsGone = !usable(provider).some(m => familyOf(m.id) === family);
    const reason = familyIsGone
      ? `${provider.name} no longer offers any ${family} models.`
      : "It has no newer version.";

    const remove = element("button", "save", "Remove");
    remove.type = "button";
    remove.title = `Stop offering ${model.id}`;
    remove.disabled = busy;
    remove.addEventListener("click", () => removeModel(provider, model));

    return element("div", "alert",
      element("div", "alert-title", element("b", "", model.id), " is no longer available"),
      element("div", "alert-text",
        `${reason} Choose any other model to answer under the old name, or remove it.`),
      element("div", "alert-row", modelPicker(provider, model.id, null), remove));
  }

  function renderAttention() {
    attention.replaceChildren(...state.providers.flatMap(provider =>
      retired(provider).map(model => alertCard(provider, model))));
  }

  function replacementRow(provider, { from, to }) {
    const remove = element("button", "remove", "×");
    remove.type = "button";
    remove.title = `Stop accepting ${from}`;
    remove.setAttribute("aria-label", remove.title);
    remove.disabled = busy;
    remove.addEventListener("click", () => change(
      "forget_model", { provider: provider.name, from }, `${from} is no longer accepted.`));

    const name = element("div", "old", from);
    name.title = from;
    return element("div", "replacement", name, element("div", "replacement-row",
      element("span", "arrow", "→"), modelPicker(provider, from, to), remove));
  }

  function modelRow(provider, model) {
    const box = element("input");
    box.type = "checkbox";
    box.checked = model.selected;
    box.disabled = busy;
    box.addEventListener("change", () => box.checked
      ? change(
        "select_model",
        { provider: provider.name, model: model.id, selected: true },
        `Added ${model.id}.`)
      : removeModel(provider, model));

    const name = element("span", "model-id", model.id);
    const row = element("label", "model-row", box, name);
    row.title = model.name ? `${model.name} (${model.id})` : model.id;
    if (model.contextWindow) {
      row.append(element("span", "context", tokens(model.contextWindow)));
    }
    return row;
  }

  async function connect(provider) {
    connecting = { provider: provider.name };
    renderList();
    if (provider.signIn !== "deviceCode") {
      list.querySelector("input[type=password]")?.focus();
      return;
    }
    try {
      connecting.code = await invoke("begin_sign_in");
      renderList();
      await invoke("finish_sign_in");
      await connected(provider);
    } catch (e) {
      failed(e);
    }
  }

  async function connected(provider) {
    connecting = null;
    await change("refresh_models", {}, `Connected to ${provider.name}. Now check the models you want to use.`);
  }

  function failed(error) {
    connecting = null;
    renderList();
    say(String(error), true);
  }

  function connectRow(provider) {
    const active = connecting?.provider === provider.name;
    const row = element("div", "connect");

    if (active && provider.signIn === "apiKey") {
      const key = element("input", "input");
      key.type = "password";
      key.placeholder = `API key for ${provider.name}`;
      key.setAttribute("aria-label", key.placeholder);
      const save = element("button", "save", "Connect");
      save.type = "submit";
      const form = element("form", "connect-row", key, save);
      form.addEventListener("submit", async event => {
        event.preventDefault();
        save.disabled = true;
        try {
          await invoke("connect_with_key", { provider: provider.name, key: key.value });
          await connected(provider);
        } catch (e) {
          failed(e);
        }
      });
      row.append(form);
      return row;
    }

    const button = element("button", "save", active ? "Waiting…" : "Connect");
    button.type = "button";
    button.disabled = connecting !== null;
    button.addEventListener("click", () => connect(provider));
    row.append(element("div", "connect-row", element("span", "", provider.name), button));
    if (active && connecting.code) {
      const { userCode, verificationUri } = connecting.code;
      row.append(element("p", "code", `Enter this code at ${verificationUri}, which has opened in your browser: `,
        element("b", "", userCode)));
    }
    return row;
  }

  function renderList() {
    const text = filter.value.trim().toLowerCase();
    const matches = m => `${m.id} ${m.name ?? ""}`.toLowerCase().includes(text);

    const sections = state.providers.filter(p => p.connected || p.models.length > 0).map(provider => {
      const section = element("section", "provider", element("h2", "", provider.name));
      if (provider.error) {
        section.append(element("div", "provider-error", `Could not read the model list: ${provider.error}`));
      }
      if (provider.replacements.length > 0) {
        section.append(element("h3", "", "Replaced"),
          ...provider.replacements.map(r => replacementRow(provider, r)),
          element("h3", "", "Models"));
      }
      const models = usable(provider)
        .sort((a, b) => place(provider, a) - place(provider, b))
        .filter(matches);
      section.append(...models.map(m => modelRow(provider, m)));
      if (models.length === 0 && !provider.error) section.append(element("div", "empty", "No matching models."));
      return section;
    });

    // The login is stored on this machine, so it only helps a proxy that runs here.
    const others = proxy?.local ? state.providers.filter(p => !p.connected) : [];
    if (others.length > 0) {
      sections.push(element("section", "provider", element("h2", "", "Not connected"), ...others.map(connectRow)));
    }
    list.replaceChildren(...sections);
  }

  function render(next, force = false) {
    // Polls mostly bring nothing new, and rebuilding would close an open picker.
    const signature = JSON.stringify(next);
    if (!force && signature === rendered) return;
    state = next;
    rendered = signature;
    state.providers.forEach(p => p.models.forEach(m => place(p, m)));

    const count = state.providers.reduce((sum, p) => sum + retired(p).length, 0);
    badge.hidden = count === 0;
    badge.textContent = String(count);
    badge.title = `${count} model(s) need a decision`;

    renderAttention();
    renderList();
  }

  async function load() {
    if (busy) return;
    const next = await invoke("fetch_models");
    // A change started while this poll was in flight has the newer answer.
    if (!busy) render(next);
  }

  async function change(command, args, message) {
    if (busy) return;
    busy = true;
    refreshButton.disabled = true;
    render(state, true);
    try {
      state = await invoke(command, args);
      say(message);
    } catch (e) {
      say(String(e), true);
    } finally {
      busy = false;
      refreshButton.disabled = false;
      render(state, true); // also puts a control back when its change was refused
    }
  }

  filter.addEventListener("input", () => { if (state) renderList(); });
  refreshButton.addEventListener("click", () => {
    if (!state) return;
    say("Reading the model lists…");
    change("refresh_models", {}, "Model lists are up to date.");
  });

  return { panel, load, needsAttention };
})();
