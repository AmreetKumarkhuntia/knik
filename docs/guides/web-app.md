# Knik Web App

A React frontend and a Rust backend, run as two processes. The [desktop app](desktop.md) holds both in one.

## Architecture

```mermaid
flowchart TD
    A[Desktop window, optional] --> B[React + TypeScript + Tailwind UI, Vite dev server on port 8020]
    B -->|settings| C[Backend on port 8010] --> D[AI client, tools, speech, workflows, Postgres]
    E[API clients: curl, scripts] -->|HTTP /api| C

    style A fill:#e1f5ff
    style B fill:#f3e5f5
    style C fill:#fff3e0
    style D fill:#e8f5e9
```

The frontend runs on an in-memory demo session (`src/lib/stores/demo/`); only its Settings page calls the
backend, through `src/lib/transport/settings.ts` (`VITE_KNIK_API_URL`, default `http://localhost:8010`; the desktop app
hands the page its own address). The
backend serves the HTTP API described below.

## Frontend (React)

### Tech Stack

- **React 19** - UI framework
- **TypeScript** - Type safety
- **Vite** (rolldown-vite) - Build tool and dev server
- **Tailwind CSS** - Utility-first styling
- **Zustand** - Domain stores

### Project Structure

```
apps/web/src/
  App.tsx                  # Routes and layout
  main.tsx                 # Entry point
  types/                   # TypeScript type definitions
  lib/
    pages/                 # Route-level pages (Settings, WorkflowBuilder, ExecutionDetail) and the lazy route table
    widgets/               # Bind store state and actions to components
    stores/                # Provider-scoped Zustand domain stores, including the demo session
    components/            # Presentational UI, grouped by family
      buttons, chat, display, forms, graph, navigation, surfaces, ...
    hooks/                 # useKeyboardShortcuts, useViewport
    constants/
    data-structures/
    utils/
```

See [Web Architecture](../components/web-architecture.md) for the stores and widgets.

## Backend

**Base URL:** `http://localhost:8010`. `/` and `/health` answer without an API key; every route under `/api`
checks `X-API-Key` when `KNIK_WEB_REQUIRE_API_KEY=true`.

| Route module    | Prefix               | Endpoints                                                                                                                                |
| --------------- | -------------------- | ---------------------------------------------------------------------------------------------------------------------------------------- |
| `chat`          | `/api/chat`          | POST `/` (reply text and its speech)                                                                                                     |
| `chat_stream`   | `/api/chat/stream`   | POST `/` (Server-Sent Events, see [Streaming](../development/streaming.md))                                                              |
| `admin`         | `/api/admin`         | GET/POST `/settings`, DELETE `/settings/{key}`, GET `/mcp-tools`, PUT `/mcp-tools/{name}`, GET/POST `/api-keys`, DELETE `/api-keys/{id}` |
| `conversations` | `/api/conversations` | GET `/`, POST `/`, GET/PATCH/DELETE `/{conversation_id}`, GET `/{conversation_id}/messages`                                              |
| `workflows`     | `/api/workflows`     | GET `/`, POST `/`, GET/PATCH/DELETE `/{id}`, POST `/{id}/execute`, GET `/{id}/history`, GET `/{id}/executions/{eid}/nodes`               |
| `cron`          | `/api/cron`          | GET `/`, POST `/`, DELETE `/{id}`, PATCH `/{id}/toggle`                                                                                  |
| `analytics`     | `/api/analytics`     | GET `/dashboard`, `/metrics`, `/top-workflows`, `/executions`, `/workflows/list`, `/activity`                                            |

See [API Reference](../reference/api.md), [Tools](mcp.md) (tool consent and the tool-group switches) and [Workflow Scheduler](scheduler.md).

The code is in `crates/knik-backend/src`: `routes/` holds one module per prefix, `state.rs` the AI client of each
conversation, `settings.rs` the env and stored settings, and `input.rs` the request validation.

When Postgres is down the backend still starts; routes that need the database answer `503` until it is back.

### Configuration

The backend reads the shared settings (provider, model, voice, database) plus its own:

```bash
KNIK_WEB_HOST=0.0.0.0           # Server host
KNIK_WEB_PORT=8010              # Server port
KNIK_WEB_CORS_ORIGINS=http://localhost:8020,http://127.0.0.1:8020
KNIK_WEB_TOOL_CONSENT=deny      # deny or allow tools that need consent in web chats
KNIK_WEB_REQUIRE_API_KEY=false  # require X-API-Key on /api routes
```

Every setting saved through `POST /api/admin/settings` overrides the
environment from each chat's next message on, and `DELETE /api/admin/settings/{key}` brings the env value back.
See [Environment Variables](../reference/environment-variables.md#web-backend) for all options and how to create
the first API key.

## Development

### Starting the App

```bash
# Start backend and frontend separately (two terminals)
npm run start:web:backend    # Backend on :8010
npm run start:web:frontend   # Frontend on :8020

# Or everything in one window
npm run start:desktop
```

The backend does not run workflow schedules; start the worker
for that (`npm run start:worker`).

### Hot Reload

- **Backend:** restart it after a code change
- **Frontend:** Vite HMR updates on file save

## Troubleshooting

See [Setup](../development/setup.md#troubleshooting).

### CORS Errors

The backend allows `http://localhost:8020` and `http://127.0.0.1:8020` by default. For another origin, set `KNIK_WEB_CORS_ORIGINS` (comma-separated), e.g. `export KNIK_WEB_CORS_ORIGINS=http://localhost:YOUR_PORT`.

## Related Documentation

- [Tools](mcp.md) - AI-callable tools, consent and tool-group switches
- [Console App](console.md) - Terminal-based interface
- [Scheduler](scheduler.md) - Workflow scheduling system
- [API Reference](../reference/api.md) - Detailed API docs
- [Environment Variables](../reference/environment-variables.md) - Configuration guide
