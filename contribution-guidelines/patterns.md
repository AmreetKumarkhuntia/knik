# Patterns

## Adding a Setting

Settings are the fields of `Config` in `crates/knik-core/src/config.rs`, described by one line each in the `SETTINGS` table. Adding one means a field and a line; the unit tests fail if the two do not match.

- A line without a label is an env-only value (infrastructure: hosts, ports, tokens). A line with one is a user setting: the backend serves it on `GET /api/admin/settings`, accepts it on `POST`, the dashboard renders it from the schema, and the console reads it from `~/.knik/settings.json`. Storing, serving and editing it needs no other change.
- Read it with `Config::current()`. A setting the AI client needs also wants a field in `ClientSettings` (`crates/knik-ai/src/settings.rs`). A runtime side effect, like the voice, goes where the backend applies settings.
- `.env.example` and `docs/reference/environment-variables.md` are kept by hand.
- The bot and the worker see a new stored value on their next restart.

## Adding a Tool

Tools live in `crates/knik-tools/src/`, one module per group.

1. Add the definition (name, description, JSON Schema of the parameters) to the group. The model reads it, so say when to use the tool.
2. Add the tool to the group's `execute`. Results are JSON objects; a failure is `{"error": "..."}`.
3. A group whose tools change something, or run code on the user's machine, must return `true` from `needs_consent`.
4. A new group implements `ToolGroup` (`registry.rs`) and goes into the catalog in `lib.rs`.

Arguments are checked against the schema before the tool runs.

## Adding an AI Provider

Providers live in `crates/knik-ai/src/providers/`. Implement the `Provider` trait, add the name to `PROVIDERS` and the constructor to `build`. An OpenAI-compatible API needs only its base URL, key and defaults on top of the shared implementation.

## Adding a Slash Command

- Shared by the bot and the console: `crates/knik-ai/src/commands/`.
- Only one app: the `commands` module of that app. The bot answers `/new` itself, so a change to the shared one also needs `crates/knik-bot`.

## Adding a Workflow Function

Add it to `crates/knik-workflows/src/functions.rs`, both to `NAMES` and to the dispatcher.

## Errors

- `anyhow::Result` where a caller only reports the error; an enum (`DbError`, `WorkflowError`) where callers branch on it. Never branch on a message.
- No `unwrap` or `expect` on anything that can fail at run time.
- A failure the user can act on says what to do.

## Async

- Blocking work (files, speech, large regexes) goes through `tokio::task::spawn_blocking`.
- Never hold a `std::sync::Mutex` across an `await`.
- Anything that waits for the network or a user has a timeout.

## Coding Style

- Write self-explanatory code. Comments say **why** something is done, or name a constraint the code cannot show, in one line.
- Doc comments on public items only where the name is not enough.
- Prefer small modules and functions over abstractions with one user.
- Log with `tracing` (`info!`, `warn!`, `error!`, `debug!`). `println!` is only for what the user should read.
