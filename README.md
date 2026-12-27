# Knik - AI Assistant with a Voice

An AI assistant you can use from the web, a desktop app, Telegram or the terminal. It has 7 AI providers, tools the AI can call, scheduled workflows, stored conversations and speech by Kokoro-82M. Written in Rust, with a React frontend.

## Quick Start

You need [Rust](https://rustup.rs) and Node.js 24 or later. PostgreSQL is optional: without it, conversations, workflows, schedules and saved settings are not available.

```bash
npm run setup                   # frontend packages, Tauri CLI, git hooks
cp .env.example .env            # choose an AI provider and set its key
npm run migrate                 # create the database schema

npm run start:desktop           # desktop app
npm run start:web:backend       # web API (port 8010)
npm run start:web:frontend      # web frontend (port 8020)
npm run start:bot               # Telegram bot (needs KNIK_TELEGRAM_BOT_TOKEN)
npm run start:worker            # workflow scheduler
npm run start:console           # terminal chat
```

Without npm: `cargo run -- --mode backend|bot|worker|console` and `cargo run -- migrate`.

Build a release with `npm run build` (one `knik` binary) or `npm run build:desktop` (installers for your platform).

## Layout

| Folder       | What it holds                                                                              |
| ------------ | ------------------------------------------------------------------------------------------ |
| `apps/`      | What users open: `desktop` (Tauri) and `web` (React)                                       |
| `crates/`    | The Rust workspace: the `knik` launcher, one crate per app and one per library layer       |
| `db/`        | SQL migrations                                                                             |
| `docs/`      | [Documentation](docs/README.md)                                                            |

See [Architecture](contribution-guidelines/architecture.md) for the crates and their dependency rules.

## Features

- **AI providers**: Vertex AI, Gemini, ZhipuAI, Z.AI, Z.AI Coding, any OpenAI-compatible API, and a mock for trying things out
- **Tools**: 7 groups (utils, text, shell, file, browser, cron, workflow), with a consent question before a tool acts on your machine
- **Workflows**: graphs of nodes, run on demand or on schedules written in plain English
- **History**: stored conversations that are summarised when they outgrow the model's context
- **Speech**: Kokoro-82M, running locally. The model (about 330 MB) is downloaded the first time something is spoken

## Optional Extras

| Install              | For                                                                      |
| -------------------- | ------------------------------------------------------------------------ |
| Chrome or Edge       | The browser tools                                                        |
| Python 3             | Workflow `code` nodes, which hold Python code                            |
| `espeak-ng`          | Better pronunciation of words Kokoro's dictionary does not know          |

## License

Apache 2.0 (via Kokoro-82M)

## Credits

Speech by [Kokoro-82M](https://huggingface.co/hexgrad/Kokoro-82M), by hexgrad
