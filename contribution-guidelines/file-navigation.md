# File Navigation

## Where to Put New Code

| If you're adding...                                | Put it in...                                                                                   |
| -------------------------------------------------- | ---------------------------------------------------------------------------------------------- |
| A setting                                          | `crates/knik-core/src/config.rs`                                                               |
| A query                                            | The repository of its table in `crates/knik-core/src/db/`                                      |
| A schema change                                    | `db/migrations/`, listed in `crates/knik-core/src/db/migrations.rs`                            |
| A new AI provider                                  | `crates/knik-ai/src/providers/`                                                                |
| A slash command for the bot and the console        | `crates/knik-ai/src/commands/`                                                                 |
| A slash command of one app                         | The `commands` module of `crates/knik-bot` or `crates/knik-console`                            |
| An integration (external system, device)           | `crates/knik-services/src/`                                                                    |
| A workflow function, node type or schedule phrase  | `crates/knik-workflows/src/`                                                                   |
| A tool the AI can call                             | `crates/knik-tools/src/`                                                                       |
| A web API route                                    | `crates/knik-backend/src/routes/`                                                              |
| A bot feature                                      | `crates/knik-bot/src/`                                                                         |
| A React page, widget or component                  | `apps/web/src/lib/`: `pages/`, `widgets/` or `components/`                                     |
| Something only the desktop app does                | `apps/desktop/src/`; window and bundle settings are in `apps/desktop/tauri.conf.json`          |
| Unit tests                                         | A `tests` module in the file they test                                                         |
| Tests that need Postgres or a running server       | The crate's `tests/` directory                                                                 |

## Entry Points

- `crates/knik/src/main.rs` - launcher for every process, and `migrate`
- `crates/knik-backend/src/lib.rs` - web API
- `crates/knik-bot/src/lib.rs` - Telegram bot
- `crates/knik-worker/src/lib.rs` - workflow scheduler process
- `crates/knik-console/src/lib.rs` - terminal chat
- `apps/desktop/src/main.rs` - desktop app
- `apps/web/src/main.tsx` - React frontend
- `crates/knik-tools/src/lib.rs` - tool catalog
- `crates/knik-workflows/src/scheduler.rs` - runs workflows on demand and from schedules
