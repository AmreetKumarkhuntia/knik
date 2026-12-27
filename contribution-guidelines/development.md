# Development

## Setup

You need [Rust](https://rustup.rs), Node.js 24 or later, and optionally PostgreSQL 16 or later.

```bash
npm run setup            # frontend packages, the Tauri CLI and the git hooks
cp .env.example .env     # then edit it
npm run migrate          # create or update the database schema
```

Building the desktop app also needs the [Tauri system packages](https://v2.tauri.app/start/prerequisites/) of your platform. On Linux, every build needs the ALSA headers (`libasound2-dev`).

## Running

```bash
npm run start:web:backend    # web API on http://localhost:8010
npm run start:web:frontend   # Vite dev server on http://localhost:8020
npm run start:desktop        # desktop app, with its own backend and scheduler
npm run start:bot            # Telegram bot (needs KNIK_TELEGRAM_BOT_TOKEN)
npm run start:worker         # workflow scheduler
npm run start:console        # terminal chat
```

Without npm: `cargo run -- --mode backend|bot|worker|console` (`cron` is an alias for `worker`, `backend` is the default) and `cargo run -- migrate`.

## Checks

```bash
npm run lint      # clippy, ESLint and tsc
npm run format    # rustfmt and prettier
npm test          # cargo test and vitest
```

`cargo` commands in the repository root cover `crates/`. The desktop app is left out because it needs the system webview: add `-p knik-desktop` to check it.

Tests that need Postgres do nothing unless `KNIK_TEST_DATABASE_URL` points at a disposable database. They **drop its whole public schema**, so never point it at a database you care about:

```bash
createdb knik_test
KNIK_TEST_DATABASE_URL=postgres://localhost/knik_test cargo test
```

Tests that need the network or an installed browser are marked `#[ignore]`; run them with `cargo test -- --ignored`.

## Building

```bash
npm run build           # target/release/knik
npm run build:desktop   # installers in target/release/bundle/
```

CI builds the desktop installers for Windows, macOS and Linux on every push and keeps them as artifacts.

## Database

The schema lives in `db/migrations/*.sql`. The files are compiled into the binary; `knik migrate` applies the ones not yet recorded in the `schema_migrations` table, in name order, each in its own transaction. Running it again applies nothing. The desktop app does the same at startup.

To change the schema, add the next numbered file (`<NNN>_<what>.sql`), add it to the list in `crates/knik-core/src/db/migrations.rs` (a test fails if you forget) and write it so it can run twice without error (`IF NOT EXISTS`, guarded `DO` blocks). Never edit a migration that has already shipped. `db/setup/permissions.sql` is an optional, manual step that grants a separate application role access to the tables.

Apps start without Postgres: they log a warning and reconnect on their own. The backend answers database routes with HTTP 503 until Postgres is back.
