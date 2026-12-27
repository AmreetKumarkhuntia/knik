# Conventions & Pitfalls

## Conventions

1. **Comments explain why.** A comment that says what the code does is removed.
2. **Shortcuts are marked** as `// shortcut: <the limit>, <when to upgrade>`.
3. **Provider names** are lowercase: `vertex`, `gemini`, `zhipuai`, `zai`, `zai_coding`, `custom`, `mock`.
4. **Voice names:** female `af_*`, male `am_*`; the list is `VOICES` in `crates/knik-core/src/config.rs`.
5. **Environment variables** start with `KNIK_`, except the keys providers define themselves (`GEMINI_API_KEY`, ...).
6. **Dynamic switching:** `/provider` and `/model` swap the provider inside the caller's own `AiClient`, which keeps its tools and system instruction.
7. **New dependencies** go into the crate that needs them, and into `[workspace.dependencies]` once a second crate does. None may need cmake, clang or a system library beyond what the README lists.

## Pitfalls

- **Mock provider confusion:** `AiClient` switches to the mock provider when the real one is not configured. Check the log for `Using mock provider`.
- **Schedules need a scheduler:** they fire only while the worker or the desktop app is running. Both may run at once: each due run is claimed in the database first.
- **Schedules use natural language**, not cron expressions: the model has `schedule_description` and `recurrence_seconds`.
- **Schedule target:** the field is `target_workflow_id`. It is not a foreign key: `workflow_service::delete` deletes a workflow's schedules itself.
- **Workflow `code` nodes are Python** and run with the `python` found on `PATH`. Conditions and the `calculate` tool are not: they use the evaluator in `crates/knik-core/src/expression.rs`.
- **Web chats deny tools that need consent** unless `KNIK_WEB_TOOL_CONSENT=allow`.
- **The desktop app has its own backend** on a random loopback port. It never talks to one started with `npm run start:web:backend`.
- **Ports:** the backend runs on 8010 (`KNIK_WEB_PORT`), the frontend dev server on 8020 (not Vite's default 5173).
