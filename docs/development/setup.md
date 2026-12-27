# Setup Guide

## What You Need

| Install                                    | For                                                                                       |
| ------------------------------------------ | ----------------------------------------------------------------------------------------- |
| [Rust](https://rustup.rs) (stable)         | Everything but the frontend                                                               |
| Node.js 24 or later                        | The frontend, the desktop app and the npm scripts                                         |
| PostgreSQL 16 or later (optional)          | Conversations, saved settings, API keys, workflows and schedules. The apps start without it |
| Chrome, Edge or Chromium (optional)        | The browser tools                                                                         |
| Python 3 (optional)                        | Workflow `code` nodes, which hold Python code                                             |
| `espeak-ng` (optional)                     | Better pronunciation of words the speech dictionary does not know                         |

On Linux, building also needs the ALSA headers (`sudo apt-get install libasound2-dev`). The desktop app needs the [Tauri system packages](https://v2.tauri.app/start/prerequisites/) on Linux and macOS, and the WebView2 runtime on Windows (part of Windows 11).

## Install

```bash
git clone <repo-url>
cd knik

npm run setup            # frontend packages, the Tauri CLI and the git hooks
cp .env.example .env     # then edit it, see below

createdb knik            # once, if you use PostgreSQL
npm run migrate          # creates the tables; run it again after each upgrade
```

The first Rust build takes a few minutes. It downloads the ONNX Runtime library, which runs the speech model. The model itself (about 330 MB) is downloaded to `~/.knik/models` the first time something is spoken.

## Configure

Set the provider and its key in `.env`. See [Environment Variables](../reference/environment-variables.md) for every option.

```bash
# Vertex AI (Google Cloud), with `gcloud auth application-default login`
export GOOGLE_CLOUD_PROJECT="your-project-id"

# Or Gemini AI Studio
export KNIK_AI_PROVIDER=gemini
export GEMINI_API_KEY=your-key

# Or a local model through Ollama
export KNIK_AI_PROVIDER=custom
export KNIK_CUSTOM_API_BASE=http://localhost:11434/v1
export KNIK_AI_MODEL=llama3.1
```

Without a working provider, Knik answers with the mock provider and logs a warning.

`.env` is read from the current folder or a folder above it, then `~/.knik/.env`. A value already set in the environment wins.

## Run

```bash
npm run start:desktop         # desktop app: frontend, backend and scheduler in one

npm run start:web:backend     # web API on :8010
npm run start:web:frontend    # frontend on :8020
npm run start:worker          # workflow scheduler
npm run start:bot             # Telegram bot (needs KNIK_TELEGRAM_BOT_TOKEN from @BotFather)
npm run start:console         # terminal chat
```

For the checks, tests and builds, see [Development](../../contribution-guidelines/development.md).

## Troubleshooting

- **Canned answers:** the provider is not configured. Look for `Using mock provider` in the log.
- **`Database unavailable`:** check the `KNIK_DB_*` values and that PostgreSQL is running. The apps reconnect on their own.
- **`relation ... does not exist`:** run `npm run migrate`.
- **No speech:** the log says why. The first use needs an internet connection to download the model.
- **`Access is denied` while building on Windows:** a `knik` process is still running and locks the program file.
