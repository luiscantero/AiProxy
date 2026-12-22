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

  // Closest relatives first: "gemini-3.6-flash" should offer the other Gemini models on top.
  function candidates(provider, id) {
    const words = new Set(id.toLowerCase().split(/[-_:/ ]/));
    const score = m => m.id.toLowerCase().split(/[-_:/ ]/).filter(w => words.has(w)).length;
    return usable(provider)
      .filter(m => m.id !== id)
      .sort((a, b) => score(b) - score(a) || a.id.localeCompare(b.id));
  }

  function modelPicker(provider, from, chosen) {
    const select = element("select", "input");
    select.setAttribute("aria-label", `Model to use instead of ${from}`);
    if (!chosen) {
      const placeholder = new Option("Choose a model…", "", true, true);
      placeholder.disabled = true;
      select.add(placeholder);
    }
    for (const model of candidates(provider, from)) {
      select.add(new Option(model.id, model.id, false, model.id === chosen));
    }
    select.disabled = busy;
    select.addEventListener("change", () => change(
      "replace_model",
      { provider: provider.name, from, to: select.value },
      `${select.value} now answers for ${from}.`));
    return select;
  }

  function renderAttention() {
    attention.replaceChildren(...state.providers.flatMap(provider =>
      retired(provider).map(model => element("div", "alert",
        element("div", "alert-title", element("b", "", model.id), " is no longer available"),
        element("div", "alert-text", "Choose what to use instead. Your editor can keep the old name."),
        modelPicker(provider, model.id, null)))));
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
    box.addEventListener("change", () => {
      const dropped = provider.replacements.filter(r => r.to === model.id).map(r => r.from);
      const removed = dropped.length > 0
        ? `Removed ${model.id}, and ${dropped.join(", ")} with it.`
        : `Removed ${model.id}.`;
      change(
        "select_model",
        { provider: provider.name, model: model.id, selected: box.checked },
        box.checked ? `Added ${model.id}.` : removed);
    });

    const name = element("span", "model-id", model.id);
    const row = element("label", "model-row", box, name);
    row.title = model.name ? `${model.name} (${model.id})` : model.id;
    if (model.contextWindow) {
      row.append(element("span", "context", tokens(model.contextWindow)));
    }
    return row;
  }

  function renderList() {
    const text = filter.value.trim().toLowerCase();
    const matches = m => `${m.id} ${m.name ?? ""}`.toLowerCase().includes(text);

    if (state.providers.length === 0) {
      list.replaceChildren(element("div", "notice", "No provider is connected.", element("br"),
        "Run ", element("code", "", "AiProxy connect"), " first."));
      return;
    }

    list.replaceChildren(...state.providers.map(provider => {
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
      if (models.length === 0) section.append(element("div", "empty", "No matching models."));
      return section;
    }));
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
    badge.title = `${count} model(s) need a replacement`;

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
