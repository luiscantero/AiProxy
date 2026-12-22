# Gearbox UI

A tiny desktop companion for AiProxy with two tabs:

* **Gears** — the same H-pattern shifter the proxy serves at `/gearbox` for its
  [gearbox middleware](../Pipeline/Middlewares/GearboxMiddleware.cs), as a native window instead of
  a browser tab.
* **Models** — choose which models the proxy offers, and what to use when a provider
  [retires one](../README.md#retired-models).

It talks to the endpoints the proxy exposes:

| Endpoint                                              | Purpose                                              |
| ----------------------------------------------------- | ---------------------------------------------------- |
| `GET  {proxy}/gearbox/state`                          | configured gears plus the engaged one                |
| `POST {proxy}/gearbox/shift`                          | `{ "position": "3" }` engages a gear (`N` = Neutral) |
| `GET  {proxy}/models/state`                           | models, selection, and replacements                  |
| `POST {proxy}/models/{refresh,select,replace,forget}` | change them                                          |

All HTTP happens in Rust, not in the webview, so the page runs under a strict `default-src 'self'`
CSP and the app needs no remote-origin or CORS permissions. The only non-core permission granted is
`core:window:allow-set-always-on-top`, for the **PIN** button.

## Using it

* Click a gear to route every request through that model; **N** returns to Neutral (the client's own
  model choice is honored).
* Number keys shift; `N` returns to Neutral.
* **PIN** keeps the window on top of the editor.
* **URL** sets the proxy address (default `http://localhost:11434`, matching `ListenUrl` in
  [appsettings.json](../appsettings.json)). It is saved to `settings.json` in the app config dir.
* The window re-polls every 5 seconds, so gears shifted from the browser UI show up here too.

The gearbox must be enabled in the proxy (`Gearbox.Enabled: true`); if it is not, the Gears tab says
so and the window opens on Models.

### Models

* Tick a model to offer it to your editor; untick it to remove it. Changes apply immediately and are
  saved.
* When a selected model is gone and has no newer version, the window opens on this tab and asks what
  to do. Any other model of that connection can answer under the old name, which also covers a
  vendor whose models were all dropped (say, no more Gemini in Copilot). **Remove** drops the model
  without a stand-in. The number on the tab shows how many models are waiting for a decision.
* **Replaced** lists the old names that still work and the model answering for each. Pick another
  model there, or use **×** to stop accepting the old name.
* **Refresh** reads the providers' model lists again. The proxy also does this by itself every
  12 hours.

## Prerequisites

| Requirement                   | Notes                                                                                                                                                                                                    |
| ----------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Rust (stable, MSVC toolchain) | `winget install Rustlang.Rustup`                                                                                                                                                                         |
| MSVC C++ build tools          | in the Visual Studio installer's *Individual components*: **"MSVC Build Tools for x64/x86 (Latest)"** (id `Microsoft.VisualStudio.Component.VC.Tools.x86.x64`) — the standalone Build Tools installer works too |
| Windows SDK                   | comes with the component above                                                                                                                                                                           |
| WebView2 runtime              | preinstalled on Windows 11                                                                                                                                                                               |
| Tauri CLI                     | `cargo install tauri-cli --version "^2.0" --locked`                                                                                                                                                      |

Node is only needed to regenerate the icon, and only from the standard library — there are no npm
dependencies.

> `LNK1104: cannot open file 'msvcrt.lib'` means the C++ component above is missing: `rustc` found a
> `link.exe` (Visual Studio ships one for .NET native AOT) but no desktop CRT libraries. Check for
> `VC\Tools\MSVC\<version>\lib\x64` — if only `lib\onecore` is there, add the component. No developer
> prompt or `vcvars` script is needed once it is installed; `rustc` locates the toolchain itself.
>
> It can come back after a Visual Studio update if you installed a fixed version such as "v14.51":
> `rustc` uses the newest version folder, even an incomplete one. The **Latest** component avoids that.

## Build

```powershell
# 1. Icons (once, or after editing tools/make-icon.mjs).
#    tauri.conf.json expects src-tauri/icons/*, which this generates.
node tools/make-icon.mjs
cargo tauri icon icon-source.png

# 2. Run against a proxy started with `AiProxy proxy`.
cargo tauri dev

# 3. Installer + standalone exe in src-tauri/target/release/.
cargo tauri build
```

## Where the executable lands

The binary is named after the **crate** (`gearbox-ui`), not after `productName` in
tauri.conf.json — so don't go looking for `AiProxy Gearbox.exe`. Only the installer uses the
product name. Paths are relative to this folder:

| Command                                                      | Output                                                                                                    |
| ------------------------------------------------------------ | --------------------------------------------------------------------------------------------------------- |
| `cargo build --release --manifest-path src-tauri/Cargo.toml` | `src-tauri/target/release/gearbox-ui.exe` (~3 MB)                                                         |
| `cargo build --manifest-path src-tauri/Cargo.toml`           | `src-tauri/target/debug/gearbox-ui.exe`                                                                   |
| `cargo tauri build`                                          | the same release exe, plus `src-tauri/target/release/bundle/nsis/AiProxy Gearbox_<version>_x64-setup.exe` |

Or just ask for it:

```powershell
Get-ChildItem src-tauri/target -Recurse -Filter gearbox-ui.exe | Select-Object FullName, Length
```

The release exe is self-contained — copy it anywhere, no install needed; it only requires the
WebView2 runtime (already on Windows 11). Handy for a Start-menu or taskbar shortcut:

```powershell
Start-Process src-tauri/target/release/gearbox-ui.exe
```

## Layout

| Path                                  | What                                               |
| ------------------------------------- | -------------------------------------------------- |
| `ui/`                                 | the whole frontend: static HTML/CSS/JS, no bundler |
| `src-tauri/src/main.rs`               | gearbox, model, and settings commands              |
| `src-tauri/tauri.conf.json`           | window, CSP, bundle                                |
| `src-tauri/capabilities/default.json` | granted permissions                                |
| `tools/make-icon.mjs`                 | draws `icon-source.png` (raw PNG, no image deps)   |
