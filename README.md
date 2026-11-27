<p align="center">
  <img src="resources/hoshiplay.svg" width="96" height="96" alt="HoshiPlay icon">
</p>

<h1 align="center">HoshiPlay</h1>

<p align="center">
  Lightweight native <strong>GTK4 / Libadwaita</strong> game launcher written in Rust, designed for minimal CPU/GPU/RAM footprint and seamless Linux desktop theming.
</p>

## Features

- **Native GTK4 + Libadwaita UI**: Minimalist GNOME HIG layout with automatic support for custom GTK4 theme palettes (including Noctalia / dynamic Material/Adwaita tokens) instead of heavy WebView/Chromium processes.
- **Full Twintail Data & Manifest Compatibility**: Reuses existing `storage.db` databases, repositories, game/runner manifests (`TwintailTeam/game-manifests`, `TwintailTeam/runner-manifests`), Wine/Proton prefixes, DXVK, SteamRT containers, XXMI, FPS unlocker, MangoHud, GameMode, Gamescope, Discord RPC, and Steam shortcuts.
- **Clean Default Folder Layout**: Installs new games cleanly into `~/Games/<Game Name>/game` alongside their prefix at `~/Games/<Game Name>/prefix`, while supporting existing custom install/prefix locations.
- **Built-in Download Queue & System Tray**: Multi-engine downloads via `fischl-rs` (Sophon, Kuro, Yostar, Zipped), live bandwidth/disk chart, pause/resume queue, and StatusNotifierItem system tray integration.
- **Live Localization**: Full multi-language UI including `ru_RU` and `en_US` with instant switching in Settings.

## Building & Running

### System Dependencies (Linux)

- Rust toolchain (edition 2024)
- `gtk4` (>= 4.16), `libadwaita-1` (>= 1.6), `glib-compile-resources`
- `sqlite`, `openssl`, `git` / C build tools for vendored crates

### Build

```bash
cargo build --release
```

The release binary is produced at `target/release/hoshiplay`.

### CLI Options

```text
hoshiplay [--data-dir <PATH>] [--install <INSTALL_ID>] [--help]
```

## Credits & Upstream Attribution

**HoshiPlay** is an independent Rust/GTK4 frontend & launcher rewrite inspired by and compatible with **[TwintailLauncher](https://github.com/TwintailTeam/TwintailLauncher)**:

- **[TwintailTeam/TwintailLauncher](https://github.com/TwintailTeam/TwintailLauncher)** — original launcher architecture, database schema, localization base, and bundled runtime helper binaries (`reaper`, `winetricks`, `suspend_start.exe`, `hkrpg_patch.dll`).
- **[TwintailTeam/fischl-rs](https://github.com/TwintailTeam/fischl-rs)** — download and compatibility management library.
- **[TwintailTeam/game-manifests](https://github.com/TwintailTeam/game-manifests)** & **[TwintailTeam/runner-manifests](https://github.com/TwintailTeam/runner-manifests)** — game and runner manifest repositories.

## License

Licensed under the **GNU General Public License v3.0 (GPL-3.0)** — see [LICENSE](LICENSE).
