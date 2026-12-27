# Architecture Rules

## Layout

```
apps/
  desktop/        # Tauri desktop app: a window around apps/web, with the backend and the scheduler in-process
  web/            # React + TypeScript + Vite frontend (dev server 8020)
crates/           # the Rust workspace, one crate per layer or app
  knik/             launcher binary: --mode backend | bot | worker | console, and `migrate`
  knik-backend/     web API (axum, port 8010)
  knik-bot/         Telegram bot
  knik-worker/      workflow scheduler process
  knik-console/     interactive terminal chat
  knik-tools/       the tools the AI can call, their registry and the consent gate
  knik-workflows/   workflow engine, scheduler, workflow and schedule services
  knik-ai/          AI client, providers, conversations, shared slash commands
  knik-services/    adapters to the outside: shell, Telegram, browser, speech
  knik-core/        settings, logging, database, expression evaluator, helpers
db/
  migrations/     # numbered SQL files, compiled into the binary
  setup/          # optional manual database steps
docs/             # user and developer documentation
```

Put shared or reusable code in the lowest crate that fits. Put app-specific code in the app that uses it.

## Dependency Rules

```
knik, apps/desktop
  knik-backend  knik-bot  knik-worker  knik-console
    knik-tools
      knik-workflows
        knik-ai  knik-services
          knik-core
```

1. **A crate depends only on crates below it.** Cargo refuses cycles, and a dependency that points upwards has to be added to a `Cargo.toml` first: do not add one.
2. **Apps never depend on each other.** Only the launcher and the desktop app combine them.
3. **`knik-ai` and `knik-services` do not depend on each other**, and the modules of `knik-services` do not use each other.
4. **Lower crates reach upwards only through traits or functions they are handed.** The AI client knows tools as the `ToolProvider` trait. A workflow's AI node gets its client from the `AiClientFactory` the app gives to `Scheduler::new`.
5. **SQL lives only in `knik-core/src/db/`.** Repositories return `DbError`; they never log and return a default. A caller that can carry on without Postgres handles the error itself, and the backend answers any that reaches a route with HTTP 503.

## Apps

| App            | Entry point                                        | What it does                                                                                               |
| -------------- | -------------------------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| `knik-backend` | `run(shutdown)`, or `serve(listener, origins, shutdown)` | Serves the web API. `serve` takes a listener, so the desktop app can use a loopback port of its own         |
| `knik-bot`     | `run(shutdown)`                                    | Answers Telegram messages, one client per user                                                             |
| `knik-worker`  | `run(shutdown)`                                    | Runs scheduled workflows                                                                                   |
| `knik-console` | `run()`                                            | Terminal chat                                                                                              |
| `knik`         | `main`                                             | Loads `.env`, starts logging, turns Ctrl+C into the shutdown token and runs one of the above                |
| `apps/desktop` | `main`                                             | Applies migrations, runs backend and worker in-process and opens the window                                |

An app function stops when its `CancellationToken` is cancelled and cleans up before it returns. It installs no signal handlers of its own, because it may share the process with another app, and it leaves the database pool open for the caller to close.

To add an app: create `crates/knik-<app>` with a `run` function and add a mode to `crates/knik/src/main.rs`.

## Frontend

`apps/web` is layered on its own terms; see [Web Architecture](../docs/components/web-architecture.md). ESLint enforces the boundaries.
