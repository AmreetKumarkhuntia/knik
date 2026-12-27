# Knik Documentation

Multi-interface AI assistant with text-to-speech, workflow scheduling, a Telegram bot and 30 AI-callable tools.

## Quick Start

```bash
npm run start:desktop          # Desktop app: everything in one window
npm run start:web:backend      # Web backend (port 8010)
npm run start:web:frontend     # Web frontend (port 8020)
npm run start:bot              # Telegram bot (needs KNIK_TELEGRAM_BOT_TOKEN)
npm run start:worker           # Workflow scheduler
npm run start:console          # Terminal chat
```

## Documentation Index

### Guides

- [Console Application](guides/console.md) - Interactive AI chat with voice
- [Web Application](guides/web-app.md) - React frontend and web API
- [Desktop App](guides/desktop.md) - The Tauri app: running, building and installers
- [Tools](guides/mcp.md) - The AI-callable tools, consent gates and tool-group switches
- [Workflow Scheduler](guides/scheduler.md) - DAG workflows with natural language scheduling
- [Frontend Polish](guides/frontend-polish.md) - UI/UX implementation details

### Development

- [Setup](development/setup.md) - Installation and configuration
- [Roadmap](development/roadmap.md) - What exists and what is planned
- [Deployment](development/deployment.md) - Deployment guide
- [Streaming](development/streaming.md) - Stream events, Server-Sent Events and bot streaming
- [Web Migration](development/web-migration.md) - Historical plan of the move from CustomTkinter to React

### Technical Reference

- [API Reference](reference/api.md) - Web endpoints
- [Environment Variables](reference/environment-variables.md) - All configuration options
- [Conversation History](reference/conversation-history.md) - Context and compaction
- [Path Aliases](reference/path-aliases.md) - Frontend import aliases

### Architecture Plans

Old proposals, kept as written. They describe the Python backend; paths such as `src/apps/web/backend`, `src/backend` and
`src/frontend` no longer exist (now `crates/knik-backend` and `apps/web`).

- [Frontend Component Consolidation](plan/07-frontend-component-consolidation.md) - Centralized domain stores, canonical controls and visual migration plan
- [Web Backend Refactor](plan/04-web-backend-refactor.md) - Backend state management refactor (superseded)
- [Fix Workflow Create Page](plan/02-fix-workflow-create-page.md) - Backend workflow create endpoint
- [Settings Page](plan/03-settings-page-browser.md) - Browser and app settings UI
- [Conversation Compaction Frontend](plan/05-conversation-compaction-frontend.md) - Summarization UI in chat
- [Tool Calls Frontend UI](plan/06-tool-calls-frontend-ui.md) - Tool call/result display in chat

### Components

- [Web Architecture](components/web-architecture.md) - Frontend domain stores, widgets and component ownership
- [React Frontend](components/react-frontend.md) - React + Vite + TypeScript setup
- [React Common Components](components/react-common-components.md) - Reusable UI components

### Design

- [Design](design.md) - The KNIK design system in `docs/design/`

## Source Layout

See [Architecture](../contribution-guidelines/architecture.md).

## Quick Links

**User Documentation:**

- [Setup Instructions](development/setup.md)
- [Web App Guide](guides/web-app.md)

**Developer Documentation:**

- [API Reference](reference/api.md)
- [Tools](guides/mcp.md)
- [Environment Variables](reference/environment-variables.md)
