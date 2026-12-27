# Desktop App

The desktop app is a [Tauri](https://v2.tauri.app) window around the React frontend in `apps/web`. One process holds everything: the window, the web backend and the workflow scheduler. There is nothing else to start.

## Using It

- **Settings** come from `~/.knik/.env`. Copy `.env.example` there and edit it. In development, the `.env` of the project folder is read first.
- **PostgreSQL** is still a separate install. Point the `KNIK_DB_*` values at it. The app creates and updates its tables at startup; restart it if the database was not running then. Without a database the app opens, but settings cannot be saved.
- **Schedules** run while the app is open. If a `knik --mode worker` runs against the same database too, each due run still happens once.
- **The backend** listens on a random port of `127.0.0.1`, so other machines cannot reach it and it does not clash with a backend you start yourself.
- **Windows** needs the WebView2 runtime, which Windows 11 has and the installer adds where it is missing.

## Development

```bash
npm run setup            # once
npm run start:desktop    # starts the Vite dev server and opens the window
```

The frontend reloads as you edit it. A change in Rust code rebuilds and restarts the app. On Linux and macOS, install the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) first; Linux also needs `libasound2-dev`.

The page learns the address of its backend from `window.__KNIK_API_URL__`, which the app sets before the page loads.

## Building Installers

```bash
npm run build:desktop
```

The installers go to `target/release/bundle/`:

| Platform | Files                              |
| -------- | ---------------------------------- |
| Windows  | `nsis/*.exe`                       |
| macOS    | `dmg/*.dmg`, `macos/Knik.app`      |
| Linux    | `deb/*.deb`, `appimage/*.AppImage` |

You can only build for the platform you are on. CI builds all three and keeps the installers as artifacts of the run.

The installers are not signed. Windows SmartScreen and macOS Gatekeeper warn about that; see Tauri's [signing guides](https://v2.tauri.app/distribute/) before you publish them.

## Files

| File                           | What it holds                                                       |
| ------------------------------ | ------------------------------------------------------------------- |
| `apps/desktop/src/main.rs`     | Startup and shutdown                                                |
| `apps/desktop/tauri.conf.json` | Window size, content security policy, bundle targets                |
| `apps/desktop/capabilities/`   | What the page may ask of the shell: only to open links in a browser |
| `apps/desktop/icons/`          | App icons, generated from `icon.svg`                                |

To change the icon, edit `icon.svg` and run `npx tauri icon apps/desktop/icons/icon.svg -o target/icons`, then copy the files listed in `tauri.conf.json`.
