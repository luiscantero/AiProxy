# Gearbox UI

AiProxy as a desktop app. It runs the proxy, or controls one that is already running, and has two
tabs:

* **Gears** — the same H-pattern shifter the proxy serves at `/gearbox` for its
  [gearbox middleware](../core/src/pipeline/middlewares/gearbox.rs), as a native window instead of
  a browser tab.
* **Models** — choose which models the proxy offers, and what to use when a provider
  [retires one](../README.md#retired-models).

## Who runs the proxy

At startup the app tries to listen at the proxy's address.

* **The address is free:** the app runs the proxy itself, with the same engine as the command line
  ([core/](../core)). Closing the window stops the proxy.
* **AiProxy is already running there**, for example in a console: the app connects to it. When that
  proxy stops, the app offers to run it instead.
* **Another program is there**, such as Ollama: the app says so. Stop that program or change the
  address.

The line below the title shows which case applies. If the address in the settings is on another
machine, the app only connects.

Either way, the app talks to the proxy over HTTP:

| Endpoint                                                     | Purpose                                              |
| ------------------------------------------------------------ | ---------------------------------------------------- |
| `GET  {proxy}/gearbox/state`                                 | configured gears plus the engaged one                |
| `POST {proxy}/gearbox/shift`                                 | `{ "position": "3" }` engages a gear (`N` = Neutral) |
| `GET  {proxy}/models/state`                                  | models, selection, and replacements                  |
| `POST {proxy}/models/{refresh,select,replace,accept,forget}` | change them                                          |

All HTTP happens in Rust, not in the webview, so the page runs under a strict `default-src 'self'`
CSP and the app needs no remote-origin or CORS permissions. Signing in is the one thing that does not
go through the proxy: the login is stored on this machine, where every AiProxy process reads it. The only non-core permission granted is
`core:window:allow-set-always-on-top`, for the **PIN** button.

## Using it

* Click a gear to route every request through that model; **N** returns to Neutral (the client's own
  model choice is honored).
* Number keys shift; `N` returns to Neutral.
* **PIN** keeps the window on top of the editor.
* The **gear icon** opens the settings, which are saved to `settings.json` in the app config dir:
  * **Language:** English, German, or Spanish. *Automatic* follows Windows and uses English when
    Windows is in another language.
  * **Proxy address:** leave it empty to use `ListenUrl` from [appsettings.json](../appsettings.json).
* The window re-polls every 5 seconds, so gears shifted from the browser UI show up here too.

When the app runs the proxy, the gearbox is always on. When it connects to one whose configuration
says `Gearbox.Enabled: false`, the Gears tab says so and the window opens on Models.

### Models

* **Connect** under *Not connected* signs you in: GitHub Copilot with a code you enter in the browser,
  other providers with an API key. Then tick the models you want. Providers come from
  `OpenAiProviders` in `appsettings.json`.
* Tick a model to offer it to your editor; untick it to remove it. Changes apply immediately and are
  saved.
* When a selected model is gone and has no newer version, the window opens on this tab and asks what
  to do. Any other model of that connection can answer under the old name, which also covers a
  vendor whose models were all dropped (say, no more Gemini in Copilot). **Remove** drops the model
  without a stand-in. The number on the tab shows how many models are waiting for a decision.
* **Replaced** lists the old names that still work and the model answering for each. Pick another
  model there, use **✓** to accept the change, or **×** to stop accepting the old name. An accepted
  entry leaves the list while the old name keeps working. It returns if you give that name another
  stand-in.
* **Refresh** reads the providers' model lists again. The proxy also does this by itself every
  12 hours.

## Prerequisites

| Requirement                   | Notes                                                                                                                                                                                                    |
| ----------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Rust (stable, MSVC toolchain) | `winget install Rustlang.Rustup`                                                                                                                                                                         |
| MSVC C++ build tools          | in the Visual Studio installer's *Individual components*: **"MSVC Build Tools for x64/x86 (Latest)"** (id `Microsoft.VisualStudio.Component.VC.Tools.x86.x64`) — the standalone Build Tools installer works too |
| Windows SDK                   | comes with the component above                                                                                                                                                                           |
| WebView2 runtime              | preinstalled on Windows 11                                                                                                                                                                               |
| Tauri CLI                     | only for the installer and icons: `cargo install tauri-cli --version "^2.0" --locked`                                                                                                                                                      |

Node is only needed for the language tests and to regenerate the icon, and only its standard library — there are no npm
dependencies.

> `LNK1104: cannot open file 'msvcrt.lib'` means the C++ component above is missing: `rustc` found a
> `link.exe` (Visual Studio ships one without them) but no desktop C++ libraries. Check for
> `VC\Tools\MSVC\<version>\lib\x64` — if only `lib\onecore` is there, add the component. No developer
> prompt or `vcvars` script is needed once it is installed; `rustc` locates the toolchain itself.
>
> It can come back after a Visual Studio update if you installed a fixed version such as "v14.51":
> `rustc` uses the newest version folder, even an incomplete one. The **Latest** component avoids that.

## Build

[publish.ps1](../publish.ps1) in the repository root builds the app together with the command line and
puts it into `publish\` as `AiProxy Gearbox.exe`. To work on the app itself, run this from the
repository root:

```powershell
cargo run -p gearbox-ui        # debug build
cargo build --release -p gearbox-ui
```

The result is `target\release\gearbox-ui.exe`, named after the crate. It needs no installation and no
other files: copy it anywhere. An `appsettings.json` next to it is used if there is one.

For an installer, run `cargo tauri build` in this folder. It ends up in
`target\release\bundle\nsis\`.

The icons are checked in. After editing `tools/make-icon.mjs`, regenerate them in this folder:

```powershell
node tools/make-icon.mjs
cargo tauri icon icon-source.png
```

## Languages

Every language is one JSON file in [ui/locales/](ui/locales). To add one, translate a copy of
[en.json](ui/locales/en.json) and add its code to `LANGUAGES` in [i18n.js](ui/i18n.js). Texts may
contain `{placeholders}` and plural forms (`one`, `other`, ...). Technical details inside an error,
such as an answer from a provider, stay in English.

The tests need Node, but no packages. They check that every language has the same texts and
placeholders as English, that the code uses exactly the texts that exist, and that the right
language is detected. Run them from the repository root:

```powershell
node --test gearbox-ui/tests/i18n.test.mjs
```

## Layout

| Path                                  | What                                               |
| ------------------------------------- | -------------------------------------------------- |
| `ui/`                                 | the whole frontend: static HTML/CSS/JS, no bundler |
| `ui/locales/`                         | the texts, one file per language                   |
| `src-tauri/src/main.rs`               | hosting the proxy, and the page's commands         |
| `src-tauri/tauri.conf.json`           | window, CSP, bundle                                |
| `src-tauri/capabilities/default.json` | granted permissions                                |
| `tools/make-icon.mjs`                 | draws `icon-source.png` (raw PNG, no image deps)   |
